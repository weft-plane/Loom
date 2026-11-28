//! Metrics and trace export, through the real proxy.

use std::{
    io::Write,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    body::Bytes,
    extract::State,
    http::{header, HeaderMap},
    response::Response,
    routing::post,
    Router,
};
use loom_server::{gateway, telemetry::OtlpConfig};
use serde_json::{json, Value};

/// Requests a fake collector has received: headers and JSON body.
type Seen = Arc<Mutex<Vec<(HeaderMap, Value)>>>;

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

const STREAM: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-x\",\"usage\":{\"input_tokens\":30,\"cache_read_input_tokens\":1900,\"output_tokens\":1}}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"hi\"}}\n\n\
event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":77}}\n\n";

/// Upstream that answers every request with a server-sent-event stream, or the same body gzipped
/// when the request has an `x-gzip` header.
async fn upstream() -> String {
    async fn h(headers: HeaderMap, _b: Bytes) -> Response {
        if headers.contains_key("x-gzip") {
            let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            enc.write_all(STREAM.as_bytes()).unwrap();
            return Response::builder()
                .header(header::CONTENT_TYPE, "text/event-stream")
                .header(header::CONTENT_ENCODING, "gzip")
                .body(axum::body::Body::from(enc.finish().unwrap()))
                .unwrap();
        }
        Response::builder()
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(axum::body::Body::from(STREAM))
            .unwrap()
    }
    serve(Router::new().fallback(post(h))).await
}

fn chat() -> Value {
    let mut m = vec![json!({"role": "user", "content": "fix the parser bug"})];
    m.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"cmd": "cat build.log"}}]}));
    m.push(json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "noise line\n".repeat(3000)}]}));
    for i in 0..6 {
        m.push(json!({"role": if i % 2 == 0 {"assistant"} else {"user"}, "content": format!("step {i}")}));
    }
    json!({"model": "claude-x", "system": "be brief", "messages": m})
}

async fn metrics(c: &reqwest::Client, proxy: &str) -> String {
    let r = c.get(format!("{proxy}/metrics")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/plain; version=0.0.4"));
    r.text().await.unwrap()
}

/// The value of a plain metric line, e.g. `loom_requests_total 3`.
fn value(text: &str, name: &str) -> f64 {
    text.lines()
        .find_map(|l| l.strip_prefix(name).and_then(|r| r.strip_prefix(' ')))
        .unwrap_or_else(|| panic!("no metric {name} in:\n{text}"))
        .parse()
        .unwrap()
}

async fn eventually<F: Fn() -> bool>(what: &str, f: F) {
    for _ in 0..300 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn metrics_count_requests_tokens_overhead_and_cache_reads() {
    let up = upstream().await;
    let store = Arc::new(loom_store::Store::open(":memory:").await.unwrap());
    let proxy = serve(gateway::router(Arc::new(gateway::State::new(up.clone(), up).with_store(store.clone())))).await;
    let c = reqwest::Client::new();

    let zero = metrics(&c, &proxy).await;
    assert_eq!(value(&zero, "loom_requests_total"), 0.0);
    assert!(zero.contains("# TYPE loom_request_tokens_original histogram"));
    assert!(zero.contains("# TYPE loom_proxy_overhead_ms histogram"));

    let body = chat().to_string();
    let r =
        c.post(format!("{proxy}/v1/messages")).header("x-loom-session", "m").body(body.clone()).send().await.unwrap();
    // The response is exactly what the upstream sent.
    assert_eq!(r.text().await.unwrap(), STREAM);

    // A gzip-compressed response is passed through as is, and its usage is still read.
    let r = c
        .post(format!("{proxy}/v1/messages"))
        .header("x-gzip", "1")
        .header("x-loom-session", "m")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.headers()[header::CONTENT_ENCODING], "gzip");

    let mut text = String::new();
    for _ in 0..200 {
        text = metrics(&c, &proxy).await;
        if value(&text, "loom_cache_read_tokens_total") >= 3800.0
            && value(&text, "loom_request_tokens_original_count") >= 1.0
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(value(&text, "loom_requests_total"), 2.0);
    assert_eq!(
        value(&text, "loom_cache_read_tokens_total"),
        3800.0,
        "1900 from the stream and 1900 from the gzip body\n{text}"
    );
    assert_eq!(value(&text, "loom_proxy_overhead_ms_count"), 2.0);
    assert!(value(&text, "loom_request_tokens_original_sum") > 1000.0);
    // Observe mode forwards unchanged: nothing saved, nothing rewritten, nothing failed.
    assert_eq!(value(&text, "loom_tokens_saved_total"), 0.0);
    assert_eq!(value(&text, "loom_enforced_requests_total"), 0.0);
    assert_eq!(value(&text, "loom_fail_open_total"), 0.0);
}

#[tokio::test]
async fn enforce_counts_saved_tokens_and_fail_open() {
    let up = upstream().await;
    let store = Arc::new(loom_store::Store::open(":memory:").await.unwrap());
    let proxy = serve(gateway::router(Arc::new(gateway::State::new(up.clone(), up).with_store(store.clone())))).await;
    let c = reqwest::Client::new();
    let post = |body: String| {
        let (c, proxy) = (c.clone(), proxy.clone());
        async move {
            c.post(format!("{proxy}/v1/messages"))
                .header("x-loom-session", "e")
                .body(body)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap()
        }
    };

    post(chat().to_string()).await; // Observe: recorded
    let r = c
        .put(format!("{proxy}/api/sessions/e"))
        .json(&json!({"mode": "Enforce", "budget_tokens": 400}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    post(chat().to_string()).await; // Enforce: the big tool result is dropped
    post("not json at all".to_string()).await; // Enforce cannot parse this: forwarded as is

    let mut text = String::new();
    for _ in 0..200 {
        text = metrics(&c, &proxy).await;
        if value(&text, "loom_fail_open_total") >= 1.0 && value(&text, "loom_enforced_requests_total") >= 1.0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(value(&text, "loom_enforced_requests_total"), 1.0, "{text}");
    assert_eq!(value(&text, "loom_fail_open_total"), 1.0, "{text}");
    assert!(value(&text, "loom_tokens_saved_total") > 1000.0, "{text}");
    // The first request went through whole; the second was cut to almost nothing, so well under
    // 60% of the requested tokens were sent overall.
    let (sent, asked) =
        (value(&text, "loom_request_tokens_sent_sum"), value(&text, "loom_request_tokens_original_sum"));
    assert!(sent < asked * 0.6, "sent {sent} of {asked}");
}

#[tokio::test]
async fn spans_are_exported_with_genai_attributes() {
    // A collector that keeps what it is sent.
    let got: Seen = Default::default();
    async fn collect(State(got): State<Seen>, h: HeaderMap, b: Bytes) -> &'static str {
        got.lock().unwrap().push((h, serde_json::from_slice(&b).unwrap()));
        "{}"
    }
    let collector = serve(Router::new().route("/v1/traces", post(collect)).with_state(got.clone())).await;

    let up = upstream().await;
    let store = Arc::new(loom_store::Store::open(":memory:").await.unwrap());
    let cfg = OtlpConfig {
        url: format!("{collector}/v1/traces"),
        headers: vec![("authorization".into(), "Bearer k".into())],
        service_name: "loom-test".into(),
    };
    let state = gateway::State::new(up.clone(), up).with_store(store).with_otlp(cfg);
    let proxy = serve(gateway::router(Arc::new(state))).await;
    let c = reqwest::Client::new();
    c.post(format!("{proxy}/v1/messages"))
        .header("x-loom-session", "t")
        .body(chat().to_string())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    eventually("a span to arrive", || !got.lock().unwrap().is_empty()).await;
    let (headers, body) = got.lock().unwrap()[0].clone();
    assert_eq!(headers["authorization"], "Bearer k");
    let rs = &body["resourceSpans"][0];
    assert_eq!(rs["resource"]["attributes"][0]["value"]["stringValue"], "loom-test");
    let span = &rs["scopeSpans"][0]["spans"][0];
    assert_eq!(span["name"], "chat claude-x");
    assert_eq!(span["status"]["code"], 1);
    let attr = |k: &str| -> Value {
        span["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["key"] == k)
            .unwrap_or_else(|| panic!("no attribute {k}"))["value"]
            .clone()
    };
    assert_eq!(attr("gen_ai.system")["stringValue"], "anthropic");
    assert_eq!(attr("gen_ai.operation.name")["stringValue"], "chat");
    assert_eq!(attr("gen_ai.request.model")["stringValue"], "claude-x");
    assert_eq!(attr("gen_ai.usage.input_tokens")["intValue"], "30");
    assert_eq!(attr("gen_ai.usage.output_tokens")["intValue"], "77");
    assert_eq!(attr("gen_ai.usage.cache_read.input_tokens")["intValue"], "1900");
    assert_eq!(attr("loom.session")["stringValue"], "t");
    assert_eq!(attr("loom.mode")["stringValue"], "Observe");
    let (start, end): (u64, u64) = (
        span["startTimeUnixNano"].as_str().unwrap().parse().unwrap(),
        span["endTimeUnixNano"].as_str().unwrap().parse().unwrap(),
    );
    assert!(start > 1_600_000_000_000_000_000 && end >= start);
}

#[tokio::test]
async fn an_unreachable_collector_never_affects_requests() {
    let up = upstream().await;
    let cfg = OtlpConfig { url: "http://127.0.0.1:9/v1/traces".into(), headers: vec![], service_name: "loom".into() };
    let state = gateway::State::new(up.clone(), up).with_otlp(cfg);
    let proxy = serve(gateway::router(Arc::new(state))).await;
    let c = reqwest::Client::new();
    for _ in 0..5 {
        let r = c
            .post(format!("{proxy}/v1/messages"))
            .header("x-loom-session", "t")
            .body(chat().to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(r.text().await.unwrap(), STREAM);
    }
}
