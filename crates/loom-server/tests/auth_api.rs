//! Access control through the real router.

use std::sync::{Arc, Mutex};

use axum::{body::Bytes, extract::State, http::HeaderMap, routing::post, Router};
use loom_server::{auth::Auth, gateway};
use reqwest::StatusCode;
use serde_json::json;

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

type Seen = Arc<Mutex<Vec<HeaderMap>>>;

async fn env(auth: Option<Auth>) -> (String, Seen) {
    let seen: Seen = Default::default();
    async fn model(State(seen): State<Seen>, h: HeaderMap, _b: Bytes) -> &'static str {
        seen.lock().unwrap().push(h);
        "{}"
    }
    let up = serve(Router::new().fallback(post(model)).with_state(seen.clone())).await;
    let store = Arc::new(loom_store::Store::open(":memory:").await.unwrap());
    let mut state = gateway::State::new(up.clone(), up).with_store(store);
    if let Some(a) = auth {
        state = state.with_auth(a);
    }
    (serve(gateway::router(Arc::new(state))).await, seen)
}

fn team(protect_proxy: bool) -> Auth {
    Auth::parse("alice:alice-secret-1,bob:bob-secret-222", protect_proxy).unwrap()
}

#[tokio::test]
async fn with_no_tokens_configured_nothing_changes() {
    let (p, _) = env(None).await;
    let c = reqwest::Client::new();
    for path in ["/api/sessions", "/metrics"] {
        assert_eq!(c.get(format!("{p}{path}")).send().await.unwrap().status(), 200, "{path}");
    }
}

#[tokio::test]
async fn the_control_api_events_and_metrics_need_a_token() {
    let (p, _) = env(Some(team(false))).await;
    let c = reqwest::Client::new();

    for path in ["/api/sessions", "/api/rules", "/metrics", "/api/sessions/x/plan", "/ws/sessions/x"] {
        let r = c.get(format!("{p}{path}")).send().await.unwrap();
        assert_eq!(r.status(), 401, "{path} without a token");
        assert!(r.headers()["www-authenticate"].to_str().unwrap().starts_with("Bearer"));
        assert!(!r.text().await.unwrap().contains("alice-secret"), "the reply does not leak secrets");
    }
    // Writes are protected too.
    let r = c.post(format!("{p}/api/sessions")).json(&json!({"id": "x"})).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let r = c.delete(format!("{p}/api/learning")).send().await.unwrap();
    assert_eq!(r.status(), 401);

    // Wrong tokens, near misses and the wrong scheme.
    for bad in ["nope", "alice-secret-", "ALICE-SECRET-1", ""] {
        let r = c.get(format!("{p}/api/sessions")).bearer_auth(bad).send().await.unwrap();
        assert_eq!(r.status(), 401, "{bad:?}");
    }
    let r = c
        .get(format!("{p}/api/sessions"))
        .header("authorization", "Basic YWxpY2U6YWxpY2Utc2VjcmV0LTE=")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);

    // Either of the two headers works, for either person.
    assert_eq!(c.get(format!("{p}/api/sessions")).bearer_auth("alice-secret-1").send().await.unwrap().status(), 200);
    assert_eq!(
        c.get(format!("{p}/api/sessions")).header("x-loom-token", "bob-secret-222").send().await.unwrap().status(),
        200
    );
    assert_eq!(c.get(format!("{p}/metrics")).bearer_auth("bob-secret-222").send().await.unwrap().status(), 200);
    let r = c
        .post(format!("{p}/api/sessions"))
        .bearer_auth("alice-secret-1")
        .json(&json!({"id": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
}

#[tokio::test]
async fn a_token_in_the_url_is_accepted_only_for_live_events() {
    let (p, _) = env(Some(team(false))).await;
    let c = reqwest::Client::new();
    // Not an upgrade request, so the socket handler itself complains: but the token check passed.
    let r = c.get(format!("{p}/ws/sessions/x?token=alice-secret-1")).send().await.unwrap();
    assert_ne!(r.status(), StatusCode::UNAUTHORIZED, "a token in the URL is fine for the WebSocket");
    let r = c.get(format!("{p}/ws/sessions/x?token=wrong-token-123")).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    // URLs end up in logs, so the REST API does not take tokens from them.
    let r = c.get(format!("{p}/api/sessions?token=alice-secret-1")).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_web_ui_itself_stays_public_so_it_can_ask_for_the_token() {
    let (p, _) = env(Some(team(false))).await;
    let c = reqwest::Client::new();
    for path in ["/", "/index.html", "/assets/missing.js", "/s/some-route"] {
        assert_ne!(c.get(format!("{p}{path}")).send().await.unwrap().status(), StatusCode::UNAUTHORIZED, "{path}");
    }
}

#[tokio::test]
async fn the_model_proxy_is_open_by_default_and_protected_on_request() {
    let chat = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]}).to_string();

    // Open: agents need no changes, and a Loom token is not required (or forwarded) there.
    let (p, seen) = env(Some(team(false))).await;
    let c = reqwest::Client::new();
    let r = c.post(format!("{p}/v1/messages")).header("x-loom-session", "s").body(chat.clone()).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(seen.lock().unwrap().len(), 1);

    // Protected: the Loom token goes in x-loom-token, because Authorization is the provider's key.
    let (p, seen) = env(Some(team(true))).await;
    let r = c.post(format!("{p}/v1/messages")).body(chat.clone()).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let r = c
        .post(format!("{p}/v1/messages"))
        .header("authorization", "Bearer alice-secret-1")
        .body(chat.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401, "a provider key that happens to look like a Loom token is not one");
    assert!(seen.lock().unwrap().is_empty(), "nothing reached the model");

    let r = c
        .post(format!("{p}/v1/messages"))
        .header("x-loom-token", "bob-secret-222")
        .header("x-loom-session", "s")
        .header("authorization", "Bearer sk-the-providers-key")
        .body(chat)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(!seen[0].contains_key("x-loom-token"), "the Loom token is not forwarded to the provider");
    assert!(!seen[0].contains_key("x-loom-session"));
    assert_eq!(seen[0]["authorization"], "Bearer sk-the-providers-key", "the provider's key passes through untouched");
}
