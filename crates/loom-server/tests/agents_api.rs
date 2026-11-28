//! Multi-agent view: sub-agent sessions linked to a parent, through the real proxy.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{body::Bytes, extract::State, http::HeaderMap, routing::post, Router};
use loom_server::gateway;
use serde_json::{json, Value};

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

type Headers = Arc<Mutex<Vec<HeaderMap>>>;

struct Env {
    proxy: String,
    c: reqwest::Client,
    upstream_headers: Headers,
}

async fn env() -> Env {
    let seen: Headers = Default::default();
    async fn h(State(seen): State<Headers>, headers: HeaderMap, _b: Bytes) -> &'static str {
        seen.lock().unwrap().push(headers);
        "{}"
    }
    let up = serve(Router::new().fallback(post(h)).with_state(seen.clone())).await;
    let store = Arc::new(loom_store::Store::open(":memory:").await.unwrap());
    let proxy = serve(gateway::router(Arc::new(gateway::State::new(up.clone(), up).with_store(store)))).await;
    Env { proxy, c: reqwest::Client::new(), upstream_headers: seen }
}

impl Env {
    /// One chat request from `session`, optionally as a sub-agent.
    async fn chat(&self, session: &str, parent: Option<&str>, agent: Option<&str>, text: &str) {
        let body = json!({"model": "m", "messages": [{"role": "user", "content": text}]});
        let mut r =
            self.c.post(format!("{}/v1/messages", self.proxy)).header("x-loom-session", session).body(body.to_string());
        if let Some(p) = parent {
            r = r.header("x-loom-parent-session", p);
        }
        if let Some(a) = agent {
            r = r.header("x-loom-agent", a);
        }
        assert_eq!(r.send().await.unwrap().status(), 200);
    }

    async fn get(&self, path: &str) -> Value {
        self.c.get(format!("{}{path}", self.proxy)).send().await.unwrap().json().await.unwrap()
    }

    /// Wait until `session` has recorded `turns` turns.
    async fn recorded(&self, session: &str, turns: i64) {
        for _ in 0..200 {
            let list = self.get("/api/sessions").await;
            if list.as_array().unwrap().iter().any(|s| s["id"] == session && s["turns"].as_i64().unwrap() >= turns) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{session} never recorded {turns} turns");
    }
}

fn ids(f: &Value) -> Vec<(String, u64)> {
    f["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["id"].as_str().unwrap().to_string(), m["depth"].as_u64().unwrap()))
        .collect()
}

#[tokio::test]
async fn sub_agents_are_linked_by_header_and_the_upstream_never_sees_the_headers() {
    let e = env().await;
    e.chat("lead", None, None, "plan the refactor").await;
    e.chat("research", Some("lead"), Some("researcher"), "find the callers of parse()").await;
    e.chat("tests", Some("lead"), Some("tests"), "write tests for parse()").await;
    e.chat("deep", Some("research"), Some("grep"), "grep for parse(").await;
    for s in ["lead", "research", "tests", "deep"] {
        e.recorded(s, 1).await;
    }

    let sessions = e.get("/api/sessions").await;
    let row = |id: &str| sessions.as_array().unwrap().iter().find(|s| s["id"] == id).unwrap().clone();
    assert_eq!(row("lead")["parent_id"], Value::Null);
    assert_eq!(
        (row("research")["parent_id"].as_str(), row("research")["agent"].as_str()),
        (Some("lead"), Some("researcher"))
    );
    assert_eq!(row("deep")["parent_id"], "research");

    // The same tree from any member: parents first, siblings in the order they appeared.
    let want = vec![("lead".to_string(), 0), ("research".into(), 1), ("deep".into(), 2), ("tests".into(), 1)];
    for from in ["lead", "deep", "tests"] {
        assert_eq!(ids(&e.get(&format!("/api/sessions/{from}/family")).await), want, "from {from}");
    }
    let f = e.get("/api/sessions/deep/family").await;
    assert_eq!(f["root"], "lead");
    assert_eq!(f["totals"]["sessions"], 4);
    assert_eq!(f["totals"]["turns"], 4);
    let sum: i64 = f["members"].as_array().unwrap().iter().map(|m| m["request_tokens"].as_i64().unwrap()).sum();
    assert!(sum > 0 && f["totals"]["request_tokens"] == sum, "totals add up the agents' newest requests");

    // Loom's headers are for Loom.
    for h in e.upstream_headers.lock().unwrap().iter() {
        for name in ["x-loom-session", "x-loom-parent-session", "x-loom-agent"] {
            assert!(!h.contains_key(name), "{name} leaked to the upstream");
        }
    }
}

#[tokio::test]
async fn links_that_would_make_a_loop_are_ignored_and_the_request_still_goes_through() {
    let e = env().await;
    e.chat("a", None, None, "one").await;
    e.chat("b", Some("a"), None, "two").await;
    e.recorded("b", 1).await;
    // "a" now claims to be a sub-agent of its own child.
    e.chat("a", Some("b"), Some("oops"), "three").await;
    e.recorded("a", 2).await;
    let sessions = e.get("/api/sessions").await;
    let a = sessions.as_array().unwrap().iter().find(|s| s["id"] == "a").unwrap();
    assert_eq!(a["parent_id"], Value::Null, "the loop was refused");
    assert_eq!(ids(&e.get("/api/sessions/a/family").await), vec![("a".to_string(), 0), ("b".into(), 1)]);
    // And an agent cannot be its own parent.
    e.chat("a", Some("a"), None, "four").await;
    e.recorded("a", 3).await;
}

#[tokio::test]
async fn a_parent_that_has_not_spoken_yet_still_appears() {
    let e = env().await;
    e.chat("kid", Some("lead-to-be"), Some("helper"), "hi").await;
    e.recorded("kid", 1).await;
    let f = e.get("/api/sessions/kid/family").await;
    assert_eq!(ids(&f), vec![("lead-to-be".to_string(), 0), ("kid".into(), 1)]);
    assert_eq!(f["members"][0]["turns"], 0);
}

#[tokio::test]
async fn the_api_can_create_linked_sessions_too() {
    let e = env().await;
    let post = |body: Value| {
        let (c, url) = (e.c.clone(), format!("{}/api/sessions", e.proxy));
        async move { c.post(url).json(&body).send().await.unwrap().status().as_u16() }
    };
    assert_eq!(post(json!({"id": "lead"})).await, 201);
    assert_eq!(post(json!({"id": "helper", "parent": "lead", "agent": "researcher"})).await, 201);
    assert_eq!(post(json!({"id": "lead", "parent": "helper"})).await, 409, "a loop is refused");
    assert_eq!(post(json!({"id": "x", "parent": "x"})).await, 409, "its own parent");
    assert_eq!(post(json!({"id": "y", "agent": "a\nb"})).await, 400);
    assert_eq!(post(json!({"id": "y", "parent": "p".repeat(201)})).await, 400);
    assert_eq!(post(json!({"id": "helper", "budget_tokens": 5})).await, 200, "re-posting keeps the link");
    let f = e.get("/api/sessions/lead/family").await;
    assert_eq!(ids(&f), vec![("lead".to_string(), 0), ("helper".into(), 1)]);
    assert_eq!(f["members"][1]["agent"], "researcher");
    let status = e.c.get(format!("{}/api/sessions/ghost/family", e.proxy)).send().await.unwrap().status();
    assert_eq!(status, 404);
}
