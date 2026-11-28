//! Gateway: streaming passthrough to the upstream API.
//! Bytes are forwarded unchanged in both directions (only hop-by-hop headers and
//! Loom's own session header are removed), except for sessions in Enforce mode,
//! whose requests are rewritten first. Any failure in Loom falls back to the
//! original request.

use std::{
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Instant,
};

use axum::{
    body::Body,
    extract::{Request, State as AxState},
    http::{header, HeaderMap, HeaderName, StatusCode},
    response::Response,
    Router,
};
use futures_util::{Stream, TryStreamExt};
use loom_core::{
    agents::{clean_name, AGENT_HEADER, PARENT_HEADER},
    model::Provider,
    normalize::normalize,
    session::{resolve_session, SESSION_HEADER},
};
use loom_store::Store;

use crate::{
    auth::{Auth, TOKEN_HEADER},
    embeddings::{EmbedConfig, Embedder},
    summarizer::{Creds, Summarizer, SummarizerConfig},
    telemetry::{self, Capture, OtlpConfig, RequestRecord, Telemetry},
};

const MAX_BODY: usize = 256 * 1024 * 1024;

pub struct State {
    client: reqwest::Client,
    anthropic: String,
    openai: String,
    pub store: Option<Arc<Store>>,
    pub summarizer: Option<Arc<Summarizer>>,
    pub embedder: Option<Arc<Embedder>>,
    pub telemetry: Arc<Telemetry>,
    /// Who may use the control API (nobody is asked by default).
    pub auth: Auth,
    /// Live events for WebSocket subscribers.
    pub events: tokio::sync::broadcast::Sender<Event>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Event {
    #[serde(skip)]
    pub session: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub turn: u32,
    pub new: usize,
    pub missing: usize,
    pub tokens: u32,
}

impl State {
    pub fn new(anthropic: String, openai: String) -> Self {
        // No automatic decompression or redirects: forward exactly what upstream sends.
        let client =
            reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().expect("http client");
        Self {
            client,
            anthropic: anthropic.trim_end_matches('/').to_string(),
            openai: openai.trim_end_matches('/').to_string(),
            store: None,
            summarizer: None,
            embedder: None,
            telemetry: Arc::new(Telemetry::default()),
            auth: Auth::default(),
            events: tokio::sync::broadcast::channel(256).0,
        }
    }

    pub fn with_store(mut self, store: Arc<Store>) -> Self {
        self.store = Some(store);
        self
    }

    /// Enable summarizing (needs a store for the summary cache).
    pub fn with_summarizer(mut self, cfg: SummarizerConfig) -> Self {
        let store = self.store.clone().expect("with_store must be called before with_summarizer");
        self.summarizer = Some(Arc::new(Summarizer::new(cfg, store)));
        self
    }

    /// Score relevance by meaning and link similar nodes (needs a store for the vector cache).
    pub fn with_embeddings(mut self, cfg: EmbedConfig) -> Self {
        let store = self.store.clone().expect("with_store must be called before with_embeddings");
        self.embedder = Some(Arc::new(Embedder::new(cfg, store, self.events.clone())));
        self
    }

    /// Require a token for the control API, live events and metrics (and the proxy, if asked).
    pub fn with_auth(mut self, auth: Auth) -> Self {
        self.auth = auth;
        self
    }

    /// Export one OpenTelemetry span per chat request (needs a running Tokio runtime).
    pub fn with_otlp(mut self, cfg: OtlpConfig) -> Self {
        self.telemetry = Arc::new(Telemetry::default().with_otlp(cfg));
        self
    }

    pub fn upstreams(&self) -> (&str, &str) {
        (&self.anthropic, &self.openai)
    }
}

/// OpenAI-style endpoints go to the OpenAI upstream; everything else to Anthropic.
fn is_openai(path: &str) -> bool {
    ["/v1/chat/", "/v1/completions", "/v1/responses", "/v1/embeddings"].iter().any(|p| path.starts_with(p))
}

pub fn router(state: Arc<State>) -> Router {
    // Every path is forwarded, so /v1/messages, /v1/messages/count_tokens, etc. all work.
    Router::new()
        .merge(crate::api::routes())
        .merge(telemetry::routes())
        .fallback(proxy)
        .with_state(state.clone())
        .layer(axum::middleware::from_fn_with_state(state, crate::auth::middleware))
}

/// What Loom learned about one request while it was being handled; read when the response ends.
#[derive(Default)]
struct ReqInfo {
    original_tokens: Option<u32>,
    sent_tokens: Option<u32>,
}

type SharedInfo = Arc<Mutex<ReqInfo>>;

/// Everything needed to describe a chat request once its response has finished.
struct Observation {
    telemetry: Arc<Telemetry>,
    provider: Provider,
    session: String,
    mode: String,
    request: bytes::Bytes,
    info: SharedInfo,
    status: u16,
    start_ns: u64,
}

impl Observation {
    fn finish(self, usage: telemetry::Usage) {
        let end_ns = telemetry::now_ns();
        let (original_tokens, sent_tokens) =
            self.info.lock().map(|i| (i.original_tokens, i.sent_tokens)).unwrap_or_default();
        // Parsing the request again to find the model name is not worth doing on the hot path.
        let work = move || {
            #[derive(serde::Deserialize)]
            struct Model {
                model: Option<String>,
            }
            let model = serde_json::from_slice::<Model>(&self.request).ok().and_then(|m| m.model);
            self.telemetry.finish(RequestRecord {
                system: match self.provider {
                    Provider::Anthropic => "anthropic",
                    Provider::OpenAi => "openai",
                },
                model,
                session: self.session,
                mode: self.mode,
                status: self.status,
                original_tokens,
                sent_tokens,
                start_ns: self.start_ns,
                end_ns,
                usage,
            });
        };
        match tokio::runtime::Handle::try_current() {
            Ok(h) => {
                h.spawn_blocking(work);
            }
            Err(_) => work(),
        }
    }
}

/// Passes the response through untouched while keeping a bounded copy to read token usage from.
/// The callback runs when the stream is dropped, which covers normal ends and client disconnects.
struct Tee<S> {
    inner: S,
    capture: Capture,
    done: Option<Box<dyn FnOnce(Capture) + Send>>,
}

impl<S: Stream<Item = Result<bytes::Bytes, std::io::Error>> + Unpin> Stream for Tee<S> {
    type Item = Result<bytes::Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let next = Pin::new(&mut self.inner).poll_next(cx);
        if let Poll::Ready(Some(Ok(chunk))) = &next {
            self.capture.push(chunk);
        }
        next
    }
}

impl<S> Drop for Tee<S> {
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            done(std::mem::replace(&mut self.capture, Capture::new(false)));
        }
    }
}

const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "host",
    "content-length",
];

fn copy_headers(src: &HeaderMap, dst: &mut HeaderMap, strip_loom: bool) {
    // Loom's own headers are for Loom: the upstream never sees them.
    let loom = [SESSION_HEADER, PARENT_HEADER, AGENT_HEADER, TOKEN_HEADER].map(HeaderName::from_static);
    for (k, v) in src {
        if HOP_BY_HOP.contains(&k.as_str()) || (strip_loom && loom.contains(k)) {
            continue;
        }
        dst.append(k.clone(), v.clone());
    }
}

async fn proxy(AxState(st): AxState<Arc<State>>, req: Request) -> Response {
    let start = Instant::now();
    let (parts, body) = req.into_parts();

    // Browser requests for the web UI (anything GET outside /v1).
    if parts.method == axum::http::Method::GET && !parts.uri.path().starts_with("/v1/") {
        return crate::ui::serve(&parts.uri).unwrap_or_else(crate::ui::not_built);
    }

    let body = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(b) => b,
        Err(e) => return error(StatusCode::BAD_REQUEST, &format!("read body: {e}")),
    };

    // Session resolution is best-effort and never affects forwarding.
    let hdr = parts.headers.get(SESSION_HEADER).and_then(|v| v.to_str().ok());
    let session = resolve_session(hdr, &body);

    // Conversations are recorded for every chat request. Sessions in Enforce mode are
    // also rewritten before forwarding; every error path forwards the original body.
    let mut body = body;
    let chat = ingest_provider(&parts.method, parts.uri.path());
    let original_body = body.clone();
    let info: SharedInfo = Default::default();
    let mut mode = String::new();
    let start_ns = telemetry::now_ns();
    if let (Some(store), Some(sid), Some(provider)) = (st.store.clone(), session.clone(), chat) {
        let creds = Creds::from_headers(provider, &parts.headers);
        // A session Loom has not seen yet starts in Observe.
        // A sub-agent names its parent (and itself) so Loom can show the agents as one tree.
        let header = |name: &str| parts.headers.get(name).and_then(|v| v.to_str().ok());
        let (parent, agent) = (clean_name(header(PARENT_HEADER), 200), clean_name(header(AGENT_HEADER), 80));
        if parent.is_some() || agent.is_some() {
            match store.link_session(&sid, parent.as_deref(), agent.as_deref()).await {
                Ok(true) => {}
                Ok(false) => {
                    tracing::warn!(session = %sid, ?parent, "refused to link: it would make a loop or a tree that is too deep")
                }
                Err(e) => tracing::warn!(session = %sid, error = %e, "could not link the session to its parent"),
            }
        }
        mode = store.session_mode(&sid).await.ok().flatten().unwrap_or_else(|| "Observe".into());
        let enforcing = mode == "Enforce";
        if enforcing {
            match crate::enforce::enforce(
                &store,
                st.summarizer.as_ref(),
                st.embedder.as_ref(),
                &st.events,
                provider,
                &sid,
                &body,
                &creds,
            )
            .await
            {
                Ok(done) => {
                    tracing::info!(
                        session = %sid,
                        original_tokens = done.original_tokens,
                        sent_tokens = done.sent_tokens,
                        summarized = done.summarized,
                        dropped = done.dropped,
                        edited = done.edited,
                        notes_tokens = done.memory_tokens,
                        rewritten = done.body.is_some(),
                        "enforced"
                    );
                    st.telemetry.tokens(done.original_tokens, done.sent_tokens, done.body.is_some());
                    if let Ok(mut i) = info.lock() {
                        i.original_tokens = Some(done.original_tokens);
                        i.sent_tokens = Some(done.sent_tokens);
                    }
                    if let Some(b) = done.body {
                        body = b;
                    }
                }
                Err(e) => {
                    st.telemetry.fail_open();
                    tracing::warn!(session = %sid, error = %e, "enforce failed; forwarding the original request")
                }
            }
            if let Some(emb) = &st.embedder {
                emb.refresh(sid.clone());
            }
        } else {
            let (body, events, summarizer) = (body.clone(), st.events.clone(), st.summarizer.clone());
            let (telemetry, info, embedder) = (st.telemetry.clone(), info.clone(), st.embedder.clone());
            tokio::spawn(async move {
                record(store, summarizer, embedder, events, telemetry, info, provider, sid, body, creds).await
            });
        }
    }

    let path = parts.uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
    let base = if is_openai(parts.uri.path()) { &st.openai } else { &st.anthropic };
    let url = format!("{base}{path}");

    let mut headers = HeaderMap::new();
    copy_headers(&parts.headers, &mut headers, true);

    let sent = Instant::now();
    let overhead = sent.duration_since(start);
    st.telemetry.metrics.requests.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    st.telemetry.metrics.overhead_ms.observe(overhead.as_secs_f64() * 1000.0);
    let observation = |status: u16| {
        let (provider, session) = (chat?, session.clone()?);
        Some(Observation {
            telemetry: st.telemetry.clone(),
            provider,
            session,
            mode: mode.clone(),
            request: original_body.clone(),
            info: info.clone(),
            status,
            start_ns,
        })
    };
    let resp = match st.client.request(parts.method.clone(), &url).headers(headers).body(body).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!(error = %e, %url, "upstream request failed");
            if let Some(o) = observation(502) {
                o.finish(Default::default());
            }
            return error(StatusCode::BAD_GATEWAY, &format!("loom: upstream error: {e}"));
        }
    };

    tracing::info!(
        method = %parts.method,
        path,
        session = session.as_deref().unwrap_or("-"),
        status = resp.status().as_u16(),
        overhead_us = overhead.as_micros() as u64,
        ttfb_ms = sent.elapsed().as_millis() as u64,
        "proxied"
    );

    let mut out = Response::builder().status(resp.status());
    copy_headers(resp.headers(), out.headers_mut().unwrap(), false);
    let gzip = resp
        .headers()
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("gzip"));
    let status = resp.status().as_u16();
    let stream = resp.bytes_stream().map_err(std::io::Error::other);
    let body = match observation(status) {
        Some(o) => Body::from_stream(Tee {
            inner: Box::pin(stream),
            capture: Capture::new(gzip),
            done: Some(Box::new(move |cap| o.finish(cap.usage()))),
        }),
        None => Body::from_stream(stream),
    };
    out.body(body).unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "loom: response build failed"))
}

fn error(status: StatusCode, msg: &str) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(msg.to_string()))
        .unwrap()
}

/// Only chat requests carry a conversation worth recording.
fn ingest_provider(method: &axum::http::Method, path: &str) -> Option<Provider> {
    if method != axum::http::Method::POST {
        return None;
    }
    match path {
        "/v1/messages" => Some(Provider::Anthropic),
        "/v1/chat/completions" => Some(Provider::OpenAi),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn record(
    store: Arc<Store>,
    summarizer: Option<Arc<Summarizer>>,
    embedder: Option<Arc<Embedder>>,
    events: tokio::sync::broadcast::Sender<Event>,
    telemetry: Arc<Telemetry>,
    info: SharedInfo,
    provider: Provider,
    session: String,
    body: bytes::Bytes,
    creds: Creds,
) {
    let n = match normalize(provider, &body) {
        Ok(n) => n,
        Err(e) => {
            telemetry.fail_open();
            return tracing::warn!(%session, error = %e, "skip ingest: unparseable body");
        }
    };
    match store.ingest(&session, provider, n.model.as_deref(), &n.msgs).await {
        Ok(r) => {
            // Observe and Suggest forward the request unchanged, so what was sent is what was seen.
            telemetry.tokens(r.tokens, r.tokens, false);
            if let Ok(mut i) = info.lock() {
                i.original_tokens = Some(r.tokens);
                i.sent_tokens = Some(r.tokens);
            }
            tracing::info!(
                %session, turn = r.turn, messages = r.total, new = r.new, missing = r.missing, tokens = r.tokens,
                "ingested"
            );
            if let Some(emb) = &embedder {
                emb.refresh(session.clone());
            }
            // In Suggest mode, get summaries ready before they are needed.
            if let Some(sum) = summarizer {
                if matches!(store.session_mode(&session).await, Ok(Some(m)) if m == "Suggest") {
                    tokio::spawn(crate::enforce::prefetch(store.clone(), sum, session.clone(), creds));
                }
            }
            // Err just means nobody is listening.
            let _ = events.send(Event {
                session,
                kind: "turn_completed",
                turn: r.turn,
                new: r.new,
                missing: r.missing,
                tokens: r.tokens,
            });
        }
        Err(e) => {
            telemetry.fail_open();
            tracing::warn!(%session, error = %e, "ingest failed")
        }
    }
}
