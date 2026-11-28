//! Relevance by meaning and similarity edges, with a fake embeddings server that knows synonyms.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{body::Bytes, extract::State, routing::post, Json, Router};
use loom_server::{embeddings::EmbedConfig, gateway};
use serde_json::{json, Value};

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Works,
    ServerError,
    /// Answers with one vector too few.
    Short,
    SlowMs(u64),
}

struct Fake {
    mode: Mode,
    /// Every text it was asked to embed.
    texts: Vec<String>,
}

/// Words in the same group mean the same thing; any other word lands in a bucket of its own.
fn embed(text: &str) -> Vec<f32> {
    const GROUPS: [&[&str]; 6] = [
        &["car", "automobile", "vehicle", "sedan"],
        &["engine", "motor"],
        &["overheated", "hot", "overheating"],
        &["weather", "rain", "storm"],
        &["banana", "fruit", "apple"],
        &["lunch", "dinner"],
    ];
    let mut v = vec![0.0f32; 16];
    for w in text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 3) {
        match GROUPS.iter().position(|g| g.contains(&w)) {
            Some(i) => v[i] += 1.0,
            None => v[6 + w.bytes().map(usize::from).sum::<usize>() % 10] += 0.2,
        }
    }
    v
}

async fn fake_embedder() -> (String, Arc<Mutex<Fake>>) {
    let state = Arc::new(Mutex::new(Fake { mode: Mode::Works, texts: vec![] }));
    async fn h(
        State(st): State<Arc<Mutex<Fake>>>,
        Json(body): Json<Value>,
    ) -> Result<Json<Value>, axum::http::StatusCode> {
        let inputs: Vec<String> =
            body["input"].as_array().unwrap().iter().map(|t| t.as_str().unwrap().to_string()).collect();
        let mode = {
            let mut s = st.lock().unwrap();
            s.texts.extend(inputs.iter().cloned());
            s.mode
        };
        match mode {
            Mode::ServerError => return Err(axum::http::StatusCode::INTERNAL_SERVER_ERROR),
            Mode::SlowMs(ms) => tokio::time::sleep(Duration::from_millis(ms)).await,
            _ => {}
        }
        let n = if mode == Mode::Short { inputs.len().saturating_sub(1) } else { inputs.len() };
        let data: Vec<Value> =
            inputs.iter().take(n).enumerate().map(|(i, t)| json!({"index": i, "embedding": embed(t)})).collect();
        Ok(Json(json!({"data": data})))
    }
    let url = serve(Router::new().route("/v1/embeddings", post(h)).with_state(state.clone())).await;
    (url, state)
}

struct Env {
    p: String,
    c: reqwest::Client,
}

async fn env(embedder: Option<&str>, query_timeout_ms: u64) -> Env {
    async fn ok(_b: Bytes) -> &'static str {
        "{}"
    }
    let up = serve(Router::new().fallback(post(ok))).await;
    let store = Arc::new(loom_store::Store::open(":memory:").await.unwrap());
    let mut state = gateway::State::new(up.clone(), up).with_store(store);
    if let Some(url) = embedder {
        state = state.with_embeddings(EmbedConfig {
            url: url.to_string(),
            model: "fake-embed".into(),
            api_key: None,
            timeout: Duration::from_secs(5),
            query_timeout: Duration::from_millis(query_timeout_ms),
        });
    }
    Env { p: serve(gateway::router(Arc::new(state))).await, c: reqwest::Client::new() }
}

fn conversation(extra: Option<&str>) -> Value {
    let mut m = vec![
        json!({"role": "user", "content": "help me with my vehicle"}),
        json!({"role": "assistant", "content": "the automobile engine overheated"}),
        json!({"role": "user", "content": "weather lunch banana storm"}),
        json!({"role": "assistant", "content": "the car motor is hot"}),
        json!({"role": "user", "content": "fix my car problem"}),
    ];
    if let Some(t) = extra {
        m.push(json!({"role": "assistant", "content": "ok"}));
        m.push(json!({"role": "user", "content": t}));
    }
    json!({"model": "m", "messages": m})
}

impl Env {
    async fn get(&self, path: &str) -> Value {
        self.c.get(format!("{}{path}", self.p)).send().await.unwrap().json().await.unwrap()
    }
    async fn chat(&self, session: &str, body: Value) -> reqwest::StatusCode {
        let r = self
            .c
            .post(format!("{}/v1/messages", self.p))
            .header("x-loom-session", session)
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        r.status()
    }
    async fn wait_nodes(&self, session: &str, n: usize) {
        for _ in 0..300 {
            if self.get(&format!("/api/sessions/{session}/nodes")).await.as_array().unwrap().len() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("nodes were not recorded");
    }
    /// Score of the node whose text contains `needle`, from the plan.
    async fn score(&self, session: &str, needle: &str) -> f64 {
        let nodes = self.get(&format!("/api/sessions/{session}/nodes")).await;
        let id = nodes.as_array().unwrap().iter().find(|n| n["preview"].as_str().unwrap().contains(needle)).unwrap()
            ["id"]
            .clone();
        let plan = self.get(&format!("/api/sessions/{session}/plan")).await;
        plan["plan"]["items"].as_array().unwrap().iter().find(|i| i["id"] == id).unwrap()["score"].as_f64().unwrap()
    }
    async fn similar_edges(&self, session: &str) -> Vec<(String, String)> {
        let g = self.get(&format!("/api/sessions/{session}/graph")).await;
        let text = |id: &Value| {
            g["nodes"].as_array().unwrap().iter().find(|n| n["id"] == *id).unwrap()["preview"]
                .as_str()
                .unwrap()
                .to_string()
        };
        g["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "Similar")
            .map(|e| (text(&e["from"]), text(&e["to"])))
            .collect()
    }
}

async fn eventually<F: std::future::Future<Output = bool>>(what: &str, mut f: impl FnMut() -> F) {
    for _ in 0..300 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn meaning_raises_relevance_and_near_duplicates_get_similar_edges() {
    // Without embeddings, "automobile" and "banana" look equally unrelated to "fix my car problem".
    let plain = env(None, 400).await;
    plain.chat("s", conversation(None)).await;
    plain.wait_nodes("s", 5).await;
    let (a, b) = (plain.score("s", "automobile engine").await, plain.score("s", "weather lunch").await);
    assert!((a - b).abs() < 1e-6, "no embeddings, no difference: {a} vs {b}");

    let (url, _) = fake_embedder().await;
    let e = env(Some(&url), 400).await;
    e.chat("s", conversation(None)).await;
    e.wait_nodes("s", 5).await;
    eventually("the automobile message to outscore the weather chatter", || async {
        e.score("s", "automobile engine").await > e.score("s", "weather lunch").await + 0.25
    })
    .await;
    // The reply that already shares a word with the question keeps (at least) its word-overlap score.
    assert!(e.score("s", "car motor").await >= plain.score("s", "car motor").await - 1e-6);

    // "automobile engine overheated" and "car motor is hot" mean the same thing.
    eventually("a similarity edge", || async { !e.similar_edges("s").await.is_empty() }).await;
    let edges = e.similar_edges("s").await;
    assert!(
        edges.iter().any(|(x, y)| [x.as_str(), y.as_str()].contains(&"the automobile engine overheated")
            && [x.as_str(), y.as_str()].contains(&"the car motor is hot")),
        "{edges:?}"
    );
    assert!(
        !edges.iter().any(|(x, y)| x.contains("weather") || y.contains("weather")),
        "the weather chatter is not similar to anything"
    );
}

#[tokio::test]
async fn the_same_text_is_only_embedded_once() {
    let (url, fake) = fake_embedder().await;
    let e = env(Some(&url), 400).await;
    e.chat("s", conversation(None)).await;
    eventually("everything embedded", || async { fake.lock().unwrap().texts.len() >= 5 }).await;
    // The agent resends the history with two more messages: only the new text is new.
    e.chat("s", conversation(Some("also the vehicle pulls left"))).await;
    eventually("the new message embedded", || async {
        fake.lock().unwrap().texts.iter().any(|t| t.contains("pulls left"))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let texts = fake.lock().unwrap().texts.clone();
    let mut distinct = texts.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(texts.len(), distinct.len(), "no text sent twice: {texts:?}");
}

#[tokio::test]
async fn a_broken_or_missing_embeddings_server_changes_nothing() {
    for mode in [Mode::ServerError, Mode::Short] {
        let (url, fake) = fake_embedder().await;
        fake.lock().unwrap().mode = mode;
        let e = env(Some(&url), 400).await;
        assert_eq!(e.chat("s", conversation(None)).await, 200, "requests still go through");
        e.wait_nodes("s", 5).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        // Scores are word overlap only, exactly as without embeddings.
        let (a, b) = (e.score("s", "automobile engine").await, e.score("s", "weather lunch").await);
        assert!((a - b).abs() < 1e-6);
        assert!(e.similar_edges("s").await.is_empty());
    }

    // Nothing listening at all.
    let e = env(Some("http://127.0.0.1:9"), 100).await;
    assert_eq!(e.chat("s", conversation(None)).await, 200);
    e.wait_nodes("s", 5).await;
    e.c.put(format!("{}/api/sessions/s", e.p)).json(&json!({"mode": "Enforce"})).send().await.unwrap();
    assert_eq!(e.chat("s", conversation(Some("one more thing"))).await, 200, "Enforce works without the embedder too");
}

#[tokio::test]
async fn enforce_does_not_wait_for_a_slow_embeddings_server() {
    let (url, fake) = fake_embedder().await;
    let e = env(Some(&url), 100).await;
    e.chat("s", conversation(None)).await;
    e.wait_nodes("s", 5).await;
    e.c.put(format!("{}/api/sessions/s", e.p)).json(&json!({"mode": "Enforce"})).send().await.unwrap();
    fake.lock().unwrap().mode = Mode::SlowMs(3000);
    let t = Instant::now();
    // A new user message that has no embedding yet: Enforce tries for 100 ms, then goes on without.
    assert_eq!(e.chat("s", conversation(Some("a brand new question about my sedan"))).await, 200);
    assert!(t.elapsed() < Duration::from_millis(1500), "took {:?}", t.elapsed());
}
