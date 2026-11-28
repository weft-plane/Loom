//! Telemetry: Prometheus metrics at `/metrics` and optional OpenTelemetry trace export.
//!
//! Both are hand-written against the wire formats (Prometheus text, OTLP/HTTP JSON) so Loom
//! stays small. Nothing here can affect a request: counters are atomics, spans go through a
//! bounded channel that drops when full, and export errors are only logged.

use std::{
    io::Read,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{extract::State as AxState, http::header, response::IntoResponse, routing::get, Router};
use serde_json::{json, Value};

use crate::gateway::State;

// ---------------------------------------------------------------- metrics

const TOKEN_BUCKETS: &[f64] = &[100., 500., 1e3, 2e3, 5e3, 1e4, 2e4, 5e4, 1e5, 2e5, 5e5];
const MS_BUCKETS: &[f64] = &[0.5, 1., 2., 5., 10., 25., 50., 100., 250., 500., 1000.];

struct HistInner {
    counts: Vec<u64>,
    sum: f64,
    count: u64,
}

pub struct Histogram {
    bounds: &'static [f64],
    inner: Mutex<HistInner>,
}

impl Histogram {
    fn new(bounds: &'static [f64]) -> Self {
        Self { bounds, inner: Mutex::new(HistInner { counts: vec![0; bounds.len()], sum: 0.0, count: 0 }) }
    }

    pub fn observe(&self, v: f64) {
        let Ok(mut h) = self.inner.lock() else { return };
        if let Some(i) = self.bounds.iter().position(|b| v <= *b) {
            h.counts[i] += 1;
        }
        h.sum += v;
        h.count += 1;
    }

    /// (count, sum), mostly for tests.
    pub fn totals(&self) -> (u64, f64) {
        self.inner.lock().map(|h| (h.count, h.sum)).unwrap_or((0, 0.0))
    }

    fn render(&self, name: &str, help: &str, out: &mut String) {
        use std::fmt::Write;
        let Ok(h) = self.inner.lock() else { return };
        let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} histogram");
        let mut cumulative = 0;
        for (b, c) in self.bounds.iter().zip(&h.counts) {
            cumulative += c;
            let _ = writeln!(out, "{name}_bucket{{le=\"{b}\"}} {cumulative}");
        }
        let _ = writeln!(out, "{name}_bucket{{le=\"+Inf\"}} {}", h.count);
        let _ = writeln!(out, "{name}_sum {}\n{name}_count {}", h.sum, h.count);
    }
}

pub struct Metrics {
    pub requests: AtomicU64,
    pub enforced: AtomicU64,
    pub tokens_saved: AtomicU64,
    pub fail_open: AtomicU64,
    pub cache_read_tokens: AtomicU64,
    pub tokens_original: Histogram,
    pub tokens_sent: Histogram,
    pub overhead_ms: Histogram,
}

impl Metrics {
    fn new() -> Self {
        Self {
            requests: AtomicU64::new(0),
            enforced: AtomicU64::new(0),
            tokens_saved: AtomicU64::new(0),
            fail_open: AtomicU64::new(0),
            cache_read_tokens: AtomicU64::new(0),
            tokens_original: Histogram::new(TOKEN_BUCKETS),
            tokens_sent: Histogram::new(TOKEN_BUCKETS),
            overhead_ms: Histogram::new(MS_BUCKETS),
        }
    }

    fn render(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        let counters = [
            ("loom_requests_total", "Requests proxied.", &self.requests),
            ("loom_enforced_requests_total", "Requests Loom rewrote before forwarding.", &self.enforced),
            ("loom_tokens_saved_total", "Estimated input tokens removed by Enforce mode.", &self.tokens_saved),
            (
                "loom_fail_open_total",
                "Times Loom could not do its job and forwarded the original request.",
                &self.fail_open,
            ),
            (
                "loom_cache_read_tokens_total",
                "Input tokens the provider reported as served from its prompt cache.",
                &self.cache_read_tokens,
            ),
        ];
        for (name, help, v) in counters {
            let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} counter\n{name} {}", v.load(Relaxed));
        }
        self.tokens_original.render(
            "loom_request_tokens_original",
            "Estimated tokens of the request as the agent sent it.",
            &mut out,
        );
        self.tokens_sent.render(
            "loom_request_tokens_sent",
            "Estimated tokens of the request Loom forwarded.",
            &mut out,
        );
        self.overhead_ms.render(
            "loom_proxy_overhead_ms",
            "Time Loom spent on a request before forwarding it.",
            &mut out,
        );
        out
    }
}

// ---------------------------------------------------------------- usage from responses

/// Token counts a provider reports in its response.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_creation_tokens: Option<u64>,
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    hay.get(from..)?.windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

/// Index of the `}` closing the object that opens at `start`.
fn object_end(b: &[u8], start: usize) -> Option<usize> {
    let (mut depth, mut in_str, mut esc) = (0usize, false, false);
    for (i, &c) in b.iter().enumerate().skip(start) {
        if in_str {
            match (esc, c) {
                (true, _) => esc = false,
                (false, b'\\') => esc = true,
                (false, b'"') => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn raise(slot: &mut Option<u64>, v: Option<u64>) {
    if let Some(v) = v {
        *slot = Some(slot.map_or(v, |s| s.max(v)));
    }
}

/// Collect every `"usage": {...}` object in a response, whether it is one JSON document or a
/// server-sent-event stream, and keep the largest value of each field (streams report running
/// totals). Works on any slice; objects cut off at the edges are ignored.
pub fn parse_usage(text: &[u8]) -> Usage {
    let mut u = Usage::default();
    let needle = b"\"usage\"";
    let mut at = 0;
    while let Some(pos) = find(text, needle, at) {
        at = pos + needle.len();
        let mut j = at;
        while text.get(j).is_some_and(|c| matches!(c, b' ' | b'\t' | b'\r' | b'\n' | b':')) {
            j += 1;
        }
        if text.get(j) != Some(&b'{') {
            continue;
        }
        let Some(end) = object_end(text, j) else { continue };
        let Ok(v) = serde_json::from_slice::<Value>(&text[j..=end]) else { continue };
        let n = |k: &str| v.get(k).and_then(Value::as_u64);
        raise(&mut u.input_tokens, n("input_tokens").or_else(|| n("prompt_tokens")));
        raise(&mut u.output_tokens, n("output_tokens").or_else(|| n("completion_tokens")));
        raise(
            &mut u.cache_read_tokens,
            n("cache_read_input_tokens")
                .or_else(|| v.pointer("/prompt_tokens_details/cached_tokens").and_then(Value::as_u64)),
        );
        raise(&mut u.cache_creation_tokens, n("cache_creation_input_tokens"));
    }
    u
}

const HEAD: usize = 32 * 1024;
const TAIL: usize = 32 * 1024;
const GZIP_MAX: usize = 4 * 1024 * 1024;

/// A bounded copy of a response: the start and the end of a stream, where usage is reported,
/// or the whole body (up to a cap) when it is gzip-compressed.
pub struct Capture {
    gzip: bool,
    head: Vec<u8>,
    tail: Vec<u8>,
    truncated: bool,
}

impl Capture {
    pub fn new(gzip: bool) -> Self {
        Self { gzip, head: Vec::new(), tail: Vec::new(), truncated: false }
    }

    pub fn push(&mut self, mut b: &[u8]) {
        let cap = if self.gzip { GZIP_MAX } else { HEAD };
        if self.head.len() < cap {
            let take = (cap - self.head.len()).min(b.len());
            self.head.extend_from_slice(&b[..take]);
            b = &b[take..];
        }
        if b.is_empty() || self.gzip {
            self.truncated |= !b.is_empty();
            return;
        }
        self.tail.extend_from_slice(b);
        if self.tail.len() > 2 * TAIL {
            let cut = self.tail.len() - TAIL;
            self.tail.drain(..cut);
        }
    }

    pub fn usage(&self) -> Usage {
        if self.gzip {
            if self.truncated {
                return Usage::default();
            }
            let mut out = Vec::new();
            return match flate2::read::GzDecoder::new(&self.head[..]).take(16 * 1024 * 1024).read_to_end(&mut out) {
                Ok(_) => parse_usage(&out),
                Err(_) => Usage::default(),
            };
        }
        let mut all = self.head.clone();
        all.push(b'\n');
        all.extend_from_slice(&self.tail);
        parse_usage(&all)
    }
}

// ---------------------------------------------------------------- OpenTelemetry

#[derive(Debug, Clone)]
pub struct OtlpConfig {
    /// Full URL of the traces endpoint, e.g. `http://localhost:4318/v1/traces`.
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub service_name: String,
}

impl OtlpConfig {
    /// `LOOM_OTLP_ENDPOINT`, or the standard `OTEL_EXPORTER_OTLP_*` variables. A base URL gets
    /// `/v1/traces` appended. Nothing is exported unless one of them is set.
    pub fn from_env() -> Option<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let url = if let Some(u) = var("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT") {
            u
        } else {
            let base = var("LOOM_OTLP_ENDPOINT").or_else(|| var("OTEL_EXPORTER_OTLP_ENDPOINT"))?;
            format!("{}/v1/traces", base.trim_end_matches('/'))
        };
        let headers = var("OTEL_EXPORTER_OTLP_HEADERS").map(|h| parse_headers(&h)).unwrap_or_default();
        let service_name = var("OTEL_SERVICE_NAME").unwrap_or_else(|| "loom".into());
        Some(Self { url, headers, service_name })
    }
}

/// `key=value,key2=value2`, as in the OpenTelemetry environment variables.
pub fn parse_headers(s: &str) -> Vec<(String, String)> {
    s.split(',')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .filter(|(k, _)| !k.is_empty())
        .collect()
}

pub struct Span {
    pub name: String,
    pub start_ns: u64,
    pub end_ns: u64,
    pub error: bool,
    pub attrs: Vec<(&'static str, AttrValue)>,
}

pub enum AttrValue {
    Str(String),
    Int(u64),
    Bool(bool),
}

fn attr(k: &str, v: &AttrValue) -> Value {
    let value = match v {
        AttrValue::Str(s) => json!({ "stringValue": s }),
        // OTLP/JSON writes 64-bit integers as strings.
        AttrValue::Int(i) => json!({ "intValue": i.to_string() }),
        AttrValue::Bool(b) => json!({ "boolValue": b }),
    };
    json!({ "key": k, "value": value })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The OTLP/JSON request body for a batch of spans.
pub fn otlp_body(service: &str, spans: &[Span]) -> Value {
    let spans: Vec<Value> = spans
        .iter()
        .map(|s| {
            let id = ulid::Ulid::new().to_bytes();
            json!({
                "traceId": hex(&id),
                "spanId": hex(&ulid::Ulid::new().to_bytes()[8..]),
                "name": s.name,
                "kind": 3,
                "startTimeUnixNano": s.start_ns.to_string(),
                "endTimeUnixNano": s.end_ns.to_string(),
                "attributes": s.attrs.iter().map(|(k, v)| attr(k, v)).collect::<Vec<_>>(),
                "status": { "code": if s.error { 2 } else { 1 } },
            })
        })
        .collect();
    json!({ "resourceSpans": [{
        "resource": { "attributes": [attr("service.name", &AttrValue::Str(service.to_string()))] },
        "scopeSpans": [{ "scope": { "name": "loom", "version": env!("CARGO_PKG_VERSION") }, "spans": spans }],
    }]})
}

struct Exporter {
    tx: tokio::sync::mpsc::Sender<Span>,
}

impl Exporter {
    fn start(cfg: OtlpConfig) -> Self {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Span>(1024);
        tokio::spawn(async move {
            let client = reqwest::Client::builder().timeout(Duration::from_secs(5)).build().expect("http client");
            let mut batch: Vec<Span> = Vec::new();
            let mut tick = tokio::time::interval(Duration::from_secs(2));
            loop {
                tokio::select! {
                    s = rx.recv() => match s {
                        Some(s) => {
                            batch.push(s);
                            if batch.len() < 64 { continue }
                        }
                        None => {
                            send(&client, &cfg, &mut batch).await;
                            return;
                        }
                    },
                    _ = tick.tick() => {}
                }
                send(&client, &cfg, &mut batch).await;
            }
        });
        Self { tx }
    }
}

async fn send(client: &reqwest::Client, cfg: &OtlpConfig, batch: &mut Vec<Span>) {
    if batch.is_empty() {
        return;
    }
    let body = otlp_body(&cfg.service_name, batch);
    batch.clear();
    let mut req = client.post(&cfg.url).json(&body);
    for (k, v) in &cfg.headers {
        req = req.header(k, v);
    }
    match req.send().await {
        Ok(r) if r.status().is_success() => {}
        Ok(r) => tracing::debug!(status = %r.status(), url = %cfg.url, "trace export rejected"),
        Err(e) => tracing::debug!(error = %e, url = %cfg.url, "trace export failed"),
    }
}

// ---------------------------------------------------------------- the facade

/// What one finished chat request looked like, for the span.
pub struct RequestRecord {
    pub system: &'static str,
    pub model: Option<String>,
    pub session: String,
    pub mode: String,
    pub status: u16,
    pub original_tokens: Option<u32>,
    pub sent_tokens: Option<u32>,
    pub start_ns: u64,
    pub end_ns: u64,
    pub usage: Usage,
}

pub fn now_ns() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0)
}

pub struct Telemetry {
    pub metrics: Metrics,
    exporter: Option<Exporter>,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self { metrics: Metrics::new(), exporter: None }
    }
}

impl Telemetry {
    /// Start exporting spans. Needs a running Tokio runtime.
    pub fn with_otlp(mut self, cfg: OtlpConfig) -> Self {
        self.exporter = Some(Exporter::start(cfg));
        self
    }

    pub fn exporting(&self) -> bool {
        self.exporter.is_some()
    }

    pub fn render(&self) -> String {
        self.metrics.render()
    }

    /// A request went through unchanged (Observe and Suggest) or was rewritten (Enforce).
    pub fn tokens(&self, original: u32, sent: u32, rewritten: bool) {
        let m = &self.metrics;
        m.tokens_original.observe(original as f64);
        m.tokens_sent.observe(sent as f64);
        m.tokens_saved.fetch_add(original.saturating_sub(sent) as u64, Relaxed);
        if rewritten {
            m.enforced.fetch_add(1, Relaxed);
        }
    }

    pub fn fail_open(&self) {
        self.metrics.fail_open.fetch_add(1, Relaxed);
    }

    pub fn finish(&self, r: RequestRecord) {
        if let Some(c) = r.usage.cache_read_tokens {
            self.metrics.cache_read_tokens.fetch_add(c, Relaxed);
        }
        let Some(ex) = &self.exporter else { return };
        let mut attrs: Vec<(&'static str, AttrValue)> = vec![
            ("gen_ai.operation.name", AttrValue::Str("chat".into())),
            ("gen_ai.system", AttrValue::Str(r.system.into())),
            ("http.response.status_code", AttrValue::Int(r.status as u64)),
            ("loom.session", AttrValue::Str(r.session)),
            ("loom.mode", AttrValue::Str(r.mode)),
        ];
        if let Some(m) = &r.model {
            attrs.push(("gen_ai.request.model", AttrValue::Str(m.clone())));
        }
        let mut int = |k: &'static str, v: Option<u64>| {
            if let Some(v) = v {
                attrs.push((k, AttrValue::Int(v)));
            }
        };
        int("gen_ai.usage.input_tokens", r.usage.input_tokens);
        int("gen_ai.usage.output_tokens", r.usage.output_tokens);
        int("gen_ai.usage.cache_read.input_tokens", r.usage.cache_read_tokens);
        int("gen_ai.usage.cache_creation.input_tokens", r.usage.cache_creation_tokens);
        int("loom.tokens.original", r.original_tokens.map(u64::from));
        int("loom.tokens.sent", r.sent_tokens.map(u64::from));
        if let (Some(o), Some(s)) = (r.original_tokens, r.sent_tokens) {
            int("loom.tokens.saved", Some(o.saturating_sub(s) as u64));
        }
        let span = Span {
            name: format!("chat {}", r.model.as_deref().unwrap_or(r.system)),
            start_ns: r.start_ns,
            end_ns: r.end_ns.max(r.start_ns),
            error: r.status >= 400,
            attrs,
        };
        // Full channel means the collector is slow or gone: drop the span rather than wait.
        let _ = ex.tx.try_send(span);
    }
}

pub fn routes() -> Router<Arc<State>> {
    Router::new().route("/metrics", get(metrics))
}

async fn metrics(AxState(st): AxState<Arc<State>>) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")], st.telemetry.render())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_buckets_are_cumulative() {
        let h = Histogram::new(&[1., 10.]);
        for v in [0.5, 5., 5., 50.] {
            h.observe(v);
        }
        let mut s = String::new();
        h.render("x", "help", &mut s);
        assert!(s.contains("x_bucket{le=\"1\"} 1"), "{s}");
        assert!(s.contains("x_bucket{le=\"10\"} 3"), "{s}");
        assert!(s.contains("x_bucket{le=\"+Inf\"} 4"), "{s}");
        assert!(s.contains("x_sum 60.5") && s.contains("x_count 4"), "{s}");
    }

    #[test]
    fn usage_from_an_anthropic_stream() {
        let sse = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":25,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":1900,\"output_tokens\":1}}}\n\n\
                   event: content_block_delta\ndata: {\"delta\":{\"text\":\"hi\"}}\n\n\
                   event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":212}}\n\n";
        let u = parse_usage(sse.as_bytes());
        assert_eq!(u.input_tokens, Some(25));
        assert_eq!(u.cache_read_tokens, Some(1900));
        assert_eq!(u.output_tokens, Some(212), "the final running total wins");
    }

    #[test]
    fn usage_from_an_openai_response() {
        let j = r#"{"id":"x","choices":[],"usage":{"prompt_tokens":120,"completion_tokens":30,"prompt_tokens_details":{"cached_tokens":64}}}"#;
        let u = parse_usage(j.as_bytes());
        assert_eq!((u.input_tokens, u.output_tokens, u.cache_read_tokens), (Some(120), Some(30), Some(64)));
    }

    #[test]
    fn text_that_mentions_usage_is_not_mistaken_for_it() {
        // Inside a JSON string the quotes are escaped, so this is model text, not a usage object.
        let j = r#"{"content":[{"text":"print \"usage\": {\"input_tokens\": 999999}"}],"usage":{"input_tokens":7,"output_tokens":3}}"#;
        let u = parse_usage(j.as_bytes());
        assert_eq!((u.input_tokens, u.output_tokens), (Some(7), Some(3)));
    }

    #[test]
    fn garbage_and_cut_off_objects_are_ignored() {
        assert_eq!(parse_usage(b""), Usage::default());
        assert_eq!(parse_usage(&[0xff, 0xfe, 0x00, b'"']), Usage::default());
        assert_eq!(parse_usage(br#"{"usage":{"input_tokens":5"#), Usage::default());
        assert_eq!(parse_usage(br#"{"usage": null}"#), Usage::default());
    }

    #[test]
    fn a_capture_keeps_both_ends_of_a_long_stream() {
        let mut c = Capture::new(false);
        c.push(b"data: {\"message\":{\"usage\":{\"input_tokens\":11,\"cache_read_input_tokens\":4}}}\n\n");
        for _ in 0..2000 {
            c.push(&[b'x'; 200]);
        }
        c.push(b"\ndata: {\"usage\":{\"output_tokens\":99}}\n\n");
        assert!(c.head.len() <= HEAD && c.tail.len() <= 2 * TAIL, "memory stays bounded");
        let u = c.usage();
        assert_eq!((u.input_tokens, u.cache_read_tokens, u.output_tokens), (Some(11), Some(4), Some(99)));
    }

    #[test]
    fn gzip_responses_are_decoded_when_small_and_skipped_when_huge() {
        use std::io::Write;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(br#"{"usage":{"input_tokens":40,"output_tokens":8,"cache_read_input_tokens":30}}"#).unwrap();
        let z = enc.finish().unwrap();
        let mut c = Capture::new(true);
        // Arrives in odd little pieces.
        for piece in z.chunks(7) {
            c.push(piece);
        }
        let u = c.usage();
        assert_eq!((u.input_tokens, u.output_tokens, u.cache_read_tokens), (Some(40), Some(8), Some(30)));

        let mut big = Capture::new(true);
        big.push(&vec![0u8; GZIP_MAX + 1]);
        assert_eq!(big.usage(), Usage::default());
    }

    #[test]
    fn headers_parse_like_the_otel_variables() {
        assert_eq!(
            parse_headers("authorization=Basic abc==, x-team = a"),
            vec![("authorization".into(), "Basic abc==".into()), ("x-team".into(), "a".into())]
        );
        assert!(parse_headers("novalue,=x").is_empty());
    }

    #[test]
    fn spans_follow_the_otlp_json_shape() {
        let spans = [Span {
            name: "chat m".into(),
            start_ns: 5,
            end_ns: 9,
            error: true,
            attrs: vec![
                ("gen_ai.usage.input_tokens", AttrValue::Int(12)),
                ("loom.session", AttrValue::Str("s".into())),
            ],
        }];
        let b = otlp_body("loom", &spans);
        let s = &b["resourceSpans"][0]["scopeSpans"][0]["spans"][0];
        assert_eq!(s["traceId"].as_str().unwrap().len(), 32);
        assert_eq!(s["spanId"].as_str().unwrap().len(), 16);
        assert_eq!(s["startTimeUnixNano"], "5");
        assert_eq!(s["status"]["code"], 2);
        assert_eq!(s["attributes"][0]["value"]["intValue"], "12");
        assert_eq!(b["resourceSpans"][0]["resource"]["attributes"][0]["value"]["stringValue"], "loom");
    }
}
