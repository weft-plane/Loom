//! Creating a session before its first request, so settings can be chosen up front.

use std::sync::Arc;

use axum::{body::Bytes, routing::post, Router};
use loom_server::gateway;
use serde_json::{json, Value};

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

async fn proxy() -> String {
    async fn ok(_b: Bytes) -> &'static str {
        "{}"
    }
    let up = serve(Router::new().fallback(post(ok))).await;
    let store = Arc::new(loom_store::Store::open(":memory:").await.unwrap());
    serve(gateway::router(Arc::new(gateway::State::new(up.clone(), up).with_store(store)))).await
}

#[tokio::test]
async fn a_session_can_be_created_and_configured_before_any_request() {
    let p = proxy().await;
    let c = reqwest::Client::new();

    let r = c
        .post(format!("{p}/api/sessions"))
        .json(&json!({"id": "pre", "mode": "Suggest", "budget_tokens": 60000}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    assert_eq!(r.json::<Value>().await.unwrap(), json!({"id": "pre", "created": true}));

    let list: Value = c.get(format!("{p}/api/sessions")).send().await.unwrap().json().await.unwrap();
    let s = &list[0];
    assert_eq!(
        (s["id"].as_str(), s["mode"].as_str(), s["budget_tokens"].as_i64()),
        (Some("pre"), Some("Suggest"), Some(60000))
    );
    assert_eq!(s["turns"], 0);

    // Doing it again is harmless and only changes what is named.
    let r =
        c.post(format!("{p}/api/sessions")).json(&json!({"id": "pre", "budget_tokens": 1234})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.json::<Value>().await.unwrap()["created"], false);
    let list: Value = c.get(format!("{p}/api/sessions")).send().await.unwrap().json().await.unwrap();
    assert_eq!((list[0]["mode"].as_str(), list[0]["budget_tokens"].as_i64()), (Some("Suggest"), Some(1234)));

    // The first real request fills in the provider and keeps the settings.
    let body = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]});
    c.post(format!("{p}/v1/messages")).header("x-loom-session", "pre").body(body.to_string()).send().await.unwrap();
    let mut s = Value::Null;
    for _ in 0..100 {
        let list: Value = c.get(format!("{p}/api/sessions")).send().await.unwrap().json().await.unwrap();
        s = list[0].clone();
        if s["turns"] == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        (s["turns"].as_i64(), s["provider"].as_str(), s["mode"].as_str(), s["budget_tokens"].as_i64()),
        (Some(1), Some("Anthropic"), Some("Suggest"), Some(1234))
    );
}

#[tokio::test]
async fn bad_session_requests_are_rejected() {
    let p = proxy().await;
    let c = reqwest::Client::new();
    for body in [
        json!({"id": ""}),
        json!({"id": "   "}),
        json!({"id": "x".repeat(201)}),
        json!({"id": "a\nb"}),
        json!({"id": "ok", "mode": "Nope"}),
        json!({"id": "ok", "budget_tokens": -1}),
    ] {
        let r = c.post(format!("{p}/api/sessions")).json(&body).send().await.unwrap();
        assert_eq!(r.status(), 400, "{body}");
    }
    let r = c.post(format!("{p}/api/sessions")).json(&json!({"mode": "Observe"})).send().await.unwrap();
    assert!(r.status().is_client_error(), "id is required");
    let list: Value = c.get(format!("{p}/api/sessions")).send().await.unwrap().json().await.unwrap();
    assert_eq!(list, json!([]), "nothing was created by the rejected requests");
}
