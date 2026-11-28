//! Embedding-based relevance and similarity edges.
//!
//! With an embeddings model configured, Loom embeds the text of every node (in the background,
//! cached by content hash), scores each node against the latest user message by meaning as well as
//! by shared words, and links nodes that say nearly the same thing with `Similar` edges. All of it
//! is best-effort: no model, a slow model or a broken answer means scores fall back to word overlap.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{bail, Context, Result};
use loom_core::{
    embed::{cosine, similar_pairs},
    model::NodeKind,
    policy::PolicyInput,
};
use loom_store::Store;
use serde_json::{json, Value};
use tokio::sync::{broadcast::Sender, Semaphore};

use crate::gateway::Event;

/// How many nodes are compared with each other for similarity edges (the newest ones).
const EDGE_NODES: usize = 400;
/// Cosine at or above which two nodes count as saying the same thing.
const SIMILAR_AT: f32 = 0.88;
/// Similar neighbours kept per node.
const SIMILAR_PER_NODE: usize = 3;
/// Texts embedded per request, and per background run.
const BATCH: usize = 16;
const PER_RUN: usize = 160;

#[derive(Debug, Clone)]
pub struct EmbedConfig {
    /// Base URL of an OpenAI-style server (`/v1/embeddings` is appended): OpenAI, Ollama, vLLM, llama.cpp.
    pub url: String,
    pub model: String,
    pub api_key: Option<String>,
    /// Background batches.
    pub timeout: Duration,
    /// Embedding the latest user message while a request waits; kept short so Enforce stays fast.
    pub query_timeout: Duration,
}

impl EmbedConfig {
    /// `LOOM_EMBEDDINGS_MODEL` turns it on. `LOOM_EMBEDDINGS_URL` defaults to the OpenAI upstream.
    pub fn from_env(openai_upstream: &str) -> Option<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let ms = |k: &str, default: u64| Duration::from_millis(var(k).and_then(|v| v.parse().ok()).unwrap_or(default));
        Some(Self {
            model: var("LOOM_EMBEDDINGS_MODEL")?,
            url: var("LOOM_EMBEDDINGS_URL")
                .unwrap_or_else(|| openai_upstream.to_string())
                .trim_end_matches('/')
                .to_string(),
            api_key: var("LOOM_EMBEDDINGS_API_KEY"),
            timeout: ms("LOOM_EMBEDDINGS_TIMEOUT_MS", 10_000),
            query_timeout: ms("LOOM_EMBEDDINGS_QUERY_TIMEOUT_MS", 400),
        })
    }
}

pub struct Embedder {
    pub cfg: EmbedConfig,
    store: Arc<Store>,
    client: reqwest::Client,
    events: Sender<Event>,
    /// Sessions being refreshed; `true` means another refresh was asked for meanwhile.
    running: Mutex<HashMap<String, bool>>,
    /// One embedding request at a time, so a long conversation does not flood the model.
    gate: Semaphore,
}

impl Embedder {
    pub fn new(cfg: EmbedConfig, store: Arc<Store>, events: Sender<Event>) -> Self {
        let client = reqwest::Client::builder().build().expect("http client");
        Self { cfg, store, client, events, running: Mutex::new(HashMap::new()), gate: Semaphore::new(1) }
    }

    /// Embed some texts with the configured model. Fails (rather than returning partial or oddly
    /// shaped answers) if the reply is not one same-sized, finite vector per text.
    pub async fn embed(&self, texts: &[String], timeout: Duration) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        let mut req = self.client.post(format!("{}/v1/embeddings", self.cfg.url)).json(&json!({
            "model": self.cfg.model,
            "input": texts,
        }));
        if let Some(k) = &self.cfg.api_key {
            req = req.bearer_auth(k);
        }
        let resp = tokio::time::timeout(timeout, req.send()).await.context("embeddings request timed out")??;
        if !resp.status().is_success() {
            bail!("embeddings server answered {}", resp.status());
        }
        let body: Value = tokio::time::timeout(timeout, resp.json()).await.context("embeddings reply timed out")??;
        let data = body.get("data").and_then(Value::as_array).context("reply has no data array")?;
        if data.len() != texts.len() {
            bail!("asked for {} embeddings, got {}", texts.len(), data.len());
        }
        let mut out: Vec<Option<Vec<f32>>> = vec![None; texts.len()];
        for (pos, item) in data.iter().enumerate() {
            let idx = item.get("index").and_then(Value::as_u64).map(|i| i as usize).unwrap_or(pos);
            let v: Vec<f32> = item
                .get("embedding")
                .and_then(Value::as_array)
                .context("item has no embedding")?
                .iter()
                .map(|x| x.as_f64().map(|f| f as f32))
                .collect::<Option<_>>()
                .context("embedding has a non-number")?;
            if v.is_empty() || v.iter().any(|x| !x.is_finite()) {
                bail!("embedding is empty or not finite");
            }
            *out.get_mut(idx).context("embedding index out of range")? = Some(v);
        }
        let out: Vec<Vec<f32>> = out.into_iter().collect::<Option<_>>().context("an embedding is missing")?;
        if out.iter().any(|v| v.len() != out[0].len()) {
            bail!("embeddings differ in size");
        }
        Ok(out)
    }

    /// How close each node is, by meaning, to the latest user message. Nodes without an embedding yet
    /// are left out (they keep their word-overlap score). With `inline`, the latest user message is
    /// embedded now if it has not been, within the short query timeout.
    pub async fn semantic_scores(&self, session: &str, input: &PolicyInput, inline: bool) -> HashMap<String, f32> {
        match self.scores(session, input, inline).await {
            Ok(s) => s,
            Err(e) => {
                tracing::debug!(%session, error = %e, "semantic scoring unavailable; using word overlap");
                HashMap::new()
            }
        }
    }

    async fn scores(&self, session: &str, input: &PolicyInput, inline: bool) -> Result<HashMap<String, f32>> {
        let Some(q) = input.nodes.iter().rev().find(|n| n.kind == NodeKind::User) else { return Ok(HashMap::new()) };
        let model = &self.cfg.model;
        let qv = match self.store.embedding_of(&q.content_hash, model).await? {
            Some(v) => v,
            None if inline => {
                let text: String = q.content.chars().take(loom_store::EMBED_CHARS).collect();
                let v = self
                    .embed(&[text], self.cfg.query_timeout)
                    .await?
                    .into_iter()
                    .next()
                    .context("no embedding returned")?;
                self.store.put_embeddings(model, &[(q.content_hash, v.clone())]).await?;
                v
            }
            None => return Ok(HashMap::new()),
        };
        let wanted: HashSet<&str> = input.nodes.iter().map(|n| n.id.as_str()).collect();
        Ok(self
            .store
            .node_vectors(session, model)
            .await?
            .into_iter()
            .filter(|nv| nv.node_id != q.id && wanted.contains(nv.node_id.as_str()))
            .map(|nv| (nv.node_id, cosine(&qv, &nv.vector)))
            .collect())
    }

    /// Embed what is missing for this session and rebuild its similarity edges, in the background.
    /// Asking again while one is running just makes it run once more afterwards.
    pub fn refresh(self: &Arc<Self>, session: String) {
        {
            let Ok(mut running) = self.running.lock() else { return };
            if let Some(dirty) = running.get_mut(&session) {
                *dirty = true;
                return;
            }
            running.insert(session.clone(), false);
        }
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                if let Err(e) = me.refresh_once(&session).await {
                    tracing::debug!(%session, error = %e, "embedding refresh failed");
                }
                let again = me
                    .running
                    .lock()
                    .map(|mut r| std::mem::take(r.entry(session.clone()).or_default()))
                    .unwrap_or(false);
                if !again {
                    break;
                }
            }
            if let Ok(mut r) = me.running.lock() {
                r.remove(&session);
            }
        });
    }

    async fn refresh_once(&self, session: &str) -> Result<()> {
        let _permit = self.gate.acquire().await?;
        let pending = self.store.pending_embeddings(session, &self.cfg.model, PER_RUN).await?;
        let mut stored = 0;
        for batch in pending.chunks(BATCH) {
            let texts: Vec<String> = batch.iter().map(|p| p.text.clone()).collect();
            let vectors = self.embed(&texts, self.cfg.timeout).await?;
            let items: Vec<_> = batch.iter().map(|p| p.hash).zip(vectors).collect();
            self.store.put_embeddings(&self.cfg.model, &items).await?;
            stored += items.len();
        }
        // Edges are cheap to rebuild and only need the vectors that exist now.
        let all = self.store.node_vectors(session, &self.cfg.model).await?;
        let start = all.len().saturating_sub(EDGE_NODES);
        let items: Vec<(String, Vec<f32>)> =
            all[start..].iter().map(|n| (n.node_id.clone(), n.vector.clone())).collect();
        let pairs = similar_pairs(&items, SIMILAR_AT, SIMILAR_PER_NODE);
        self.store.replace_similar_edges(session, &pairs).await?;
        if stored > 0 || !pairs.is_empty() {
            let _ = self.events.send(Event {
                session: session.to_string(),
                kind: "plan_updated",
                turn: 0,
                new: 0,
                missing: 0,
                tokens: 0,
            });
        }
        Ok(())
    }
}
