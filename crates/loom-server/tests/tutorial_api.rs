//! The in-app tutorial's demo data: seeding, the Enforce replay, clean-up, and staying out of learning.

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

struct Env {
    p: String,
    c: reqwest::Client,
}

async fn env() -> Env {
    async fn ok(_b: Bytes) -> &'static str {
        "{}"
    }
    let up = serve(Router::new().fallback(post(ok))).await;
    let store = Arc::new(loom_store::Store::open(":memory:").await.unwrap());
    Env {
        p: serve(gateway::router(Arc::new(gateway::State::new(up.clone(), up).with_store(store)))).await,
        c: reqwest::Client::new(),
    }
}

impl Env {
    async fn get(&self, path: &str) -> Value {
        self.c.get(format!("{}{path}", self.p)).send().await.unwrap().json().await.unwrap()
    }
    async fn post(&self, path: &str, body: Value) -> Value {
        self.c.post(format!("{}{path}", self.p)).json(&body).send().await.unwrap().json().await.unwrap()
    }
    async fn demo(&self) -> Value {
        self.post("/api/tutorial/demo", json!({})).await
    }
}

fn ids(v: &Value) -> Vec<String> {
    let mut x: Vec<String> = v.as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap().to_string()).collect();
    x.sort();
    x
}

#[tokio::test]
async fn the_demo_is_created_with_a_team_history_and_knowledge() {
    let e = env().await;
    assert_eq!(e.get("/api/sessions").await, json!([]), "a fresh Loom has nothing");

    let r = e.demo().await;
    assert_eq!(r, json!({"session": "tutorial-demo", "created": true}));

    let sessions = e.get("/api/sessions").await;
    assert_eq!(
        ids(&sessions),
        vec!["tutorial-demo", "tutorial-demo/search", "tutorial-demo/search/grep", "tutorial-demo/tests"]
    );
    let parent = |id: &str| sessions.as_array().unwrap().iter().find(|s| s["id"] == id).unwrap()["parent_id"].clone();
    assert_eq!(parent("tutorial-demo/search"), "tutorial-demo");
    assert_eq!(parent("tutorial-demo/search/grep"), "tutorial-demo/search");
    assert_eq!(parent("tutorial-demo"), Value::Null);

    // Three turns of a growing conversation, so Turn diff has something to compare.
    let turns = e.get("/api/sessions/tutorial-demo/turns").await;
    let sizes: Vec<i64> = turns.as_array().unwrap().iter().map(|t| t["request_tokens"].as_i64().unwrap()).collect();
    assert_eq!(sizes.len(), 3);
    assert!(sizes[0] < sizes[1] && sizes[1] < sizes[2], "{sizes:?}");

    // A long output (for Show more), a file read twice (a Supersedes edge) and a tool pair.
    let g = e.get("/api/sessions/tutorial-demo/graph").await;
    let kinds: Vec<&str> = g["edges"].as_array().unwrap().iter().map(|x| x["kind"].as_str().unwrap()).collect();
    for k in ["ToolPair", "Supersedes", "Follows"] {
        assert!(kinds.contains(&k), "an edge of kind {k}: {kinds:?}");
    }
    assert!(g["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["preview"].as_str().unwrap().len() >= 200 || n["tokens"].as_i64().unwrap() > 200));

    // Knowledge: extracted automatically, plus one fact the "user" wants sent.
    let k = e.get("/api/sessions/tutorial-demo/knowledge").await;
    assert!(k["entities"].as_array().unwrap().len() >= 5);
    assert!(k["facts"].as_array().unwrap().iter().any(|f| f["source"] == "auto"));
    assert!(k["memory"]["text"].as_str().unwrap().contains("AUTH-4417"), "the sent fact is in the preview");

    // The demo starts in Observe, so touring changes nothing until the visitor says so.
    assert_eq!(sessions.as_array().unwrap().iter().find(|s| s["id"] == "tutorial-demo").unwrap()["mode"], "Observe");
}

#[tokio::test]
async fn creating_the_demo_twice_changes_nothing() {
    let e = env().await;
    e.demo().await;
    let before = e.get("/api/sessions").await;
    let r = e.demo().await;
    assert_eq!(r["created"], false);
    assert_eq!(e.get("/api/sessions").await, before);
}

#[tokio::test]
async fn the_replay_shows_enforce_cutting_a_request_without_any_model() {
    let e = env().await;
    // It creates the demo if needed, so the tour can offer it from any state.
    let r = e.post("/api/tutorial/demo/replay", json!({"budget_tokens": 600})).await;
    assert_eq!(r["mode"], "Enforce");
    assert_eq!(r["budget_tokens"], 600);
    let (asked, sent) = (r["asked_tokens"].as_u64().unwrap(), r["sent_tokens"].as_u64().unwrap());
    assert!(sent < asked, "enforce cut the request: {asked} -> {sent}");
    assert!(r["messages_after"].as_u64().unwrap() < r["messages_before"].as_u64().unwrap());
    assert!(r["dropped"].as_u64().unwrap() + r["summarized"].as_u64().unwrap() > 0);

    // It is a real turn: marked rewritten, visible to the Plan and Turn diff tabs, mode now Enforce.
    let turns = e.get("/api/sessions/tutorial-demo/turns").await;
    let last = turns.as_array().unwrap().last().unwrap();
    assert_eq!(last["rewritten"], true);
    assert_eq!(last["sent_tokens"].as_u64().unwrap(), sent);
    let plan = e.get("/api/sessions/tutorial-demo/plan").await;
    assert_eq!(plan["mode"], "Enforce");
    // The plan shows what is left for messages: the demo's "send to the model" note takes a few tokens.
    let left = plan["budget_tokens"].as_u64().unwrap();
    assert!(left < 600 && left > 500, "{left}");

    // Doing it again is fine (and a default budget that trims the demo applies when none is given).
    let again = e.post("/api/tutorial/demo/replay", json!({})).await;
    assert_eq!(again["budget_tokens"], 600);
    assert!(
        again["sent_tokens"].as_u64().unwrap() < again["asked_tokens"].as_u64().unwrap(),
        "the default budget really trims the demo"
    );
}

#[tokio::test]
async fn removing_the_demo_leaves_everything_else_alone() {
    let e = env().await;
    // A real session of the user's own.
    let body = json!({"model": "m", "messages": [{"role": "user", "content": "my own work"}]});
    e.c.post(format!("{}/v1/messages", e.p))
        .header("x-loom-session", "mine")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    e.demo().await;
    e.post("/api/rules", json!({"session_id": "tutorial-demo", "matcher": {"kind": "ToolResult"}, "action": "Drop"}))
        .await;
    e.post("/api/tutorial/demo/replay", json!({})).await;

    let del = e.c.delete(format!("{}/api/tutorial/demo", e.p)).send().await.unwrap();
    assert_eq!(del.status(), 204);
    assert_eq!(ids(&e.get("/api/sessions").await), vec!["mine"]);
    assert_eq!(e.get("/api/rules?session=tutorial-demo").await, json!([]), "its rules went with it");
    assert_eq!(e.get("/api/learning").await["counts"]["total"], 0);

    // And it can be made again from scratch.
    assert_eq!(e.demo().await["created"], true);
    assert_eq!(e.get("/api/sessions/tutorial-demo/turns").await.as_array().unwrap().len(), 3);
}

#[tokio::test]
async fn clicking_around_the_demo_does_not_teach_the_learner() {
    let e = env().await;
    e.demo().await;
    let nodes = e.get("/api/sessions/tutorial-demo/nodes").await;
    for n in nodes.as_array().unwrap().iter().take(6) {
        let id = n["id"].as_str().unwrap();
        e.c.patch(format!("{}/api/nodes/{id}", e.p)).json(&json!({"pinned": true})).send().await.unwrap();
        e.c.patch(format!("{}/api/nodes/{id}", e.p)).json(&json!({"user_action": "Drop"})).send().await.unwrap();
        e.c.post(format!("{}/api/nodes/{id}/restore", e.p)).send().await.unwrap();
    }
    assert_eq!(e.get("/api/learning").await["counts"]["total"], 0, "nothing in the demo is recorded for learning");

    // The same actions on a real session still are.
    let body = json!({"model": "m", "messages": [{"role": "user", "content": "real"}, {"role": "assistant", "content": "ok"}, {"role": "user", "content": "more"}]});
    e.c.post(format!("{}/v1/messages", e.p))
        .header("x-loom-session", "real")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let mut real = Value::Null;
    for _ in 0..100 {
        real = e.get("/api/sessions/real/nodes").await;
        if real.as_array().map(|a| a.len()).unwrap_or(0) >= 3 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let id = real[0]["id"].as_str().unwrap();
    e.c.patch(format!("{}/api/nodes/{id}", e.p)).json(&json!({"pinned": true})).send().await.unwrap();
    assert_eq!(e.get("/api/learning").await["counts"]["total"], 1);
}
