//! Learning the scoring weights from pins, restores and forced actions, through the real proxy.

use std::{sync::Arc, time::Duration};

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
    async fn patch(&self, node: &str, body: Value) {
        let r = self.c.patch(format!("{}/api/nodes/{node}", self.p)).json(&body).send().await.unwrap();
        assert_eq!(r.status(), 204);
    }

    /// A session whose last message is about the parser tokenizer, with alternating relevant and
    /// irrelevant messages before it. Returns (relevant node ids, irrelevant node ids).
    async fn seed(&self, session: &str) -> (Vec<String>, Vec<String>) {
        let mut m = vec![json!({"role": "user", "content": "work on the parser tokenizer bug"})];
        for i in 0..12 {
            m.push(json!({"role": "assistant", "content": format!("the parser tokenizer splits tokens wrongly, case {i}")}));
            m.push(json!({"role": "user", "content": format!("weather lunch holiday banana {i}")}));
        }
        m.push(json!({"role": "assistant", "content": "looking"}));
        m.push(json!({"role": "user", "content": "parser tokenizer fix please"}));
        let body = json!({"model": "m", "messages": m});
        self.c
            .post(format!("{}/v1/messages", self.p))
            .header("x-loom-session", session)
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let mut nodes = Value::Null;
        for _ in 0..200 {
            nodes = self.get(&format!("/api/sessions/{session}/nodes")).await;
            if nodes.as_array().map(|a| a.len()).unwrap_or(0) >= 26 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let pick = |needle: &str| -> Vec<String> {
            nodes
                .as_array()
                .unwrap()
                .iter()
                .filter(|n| n["preview"].as_str().unwrap().contains(needle))
                .map(|n| n["id"].as_str().unwrap().to_string())
                .collect()
        };
        (pick("splits tokens wrongly"), pick("weather lunch"))
    }
}

#[tokio::test]
async fn pins_and_forced_actions_are_learned_from_and_applied_on_request() {
    let e = env().await;
    let (relevant, irrelevant) = e.seed("s").await;
    assert_eq!((relevant.len(), irrelevant.len()), (12, 12));

    // Nothing recorded yet.
    let o = e.get("/api/learning").await;
    assert_eq!(o["counts"]["total"], 0);
    assert_eq!(o["learned"]["changed"], false);
    assert!(o["learned"]["reason"].as_str().unwrap().contains("not enough"));
    assert_eq!(o["current_is_learned"], false);

    // Someone who pins what is about the task and drops the rest.
    for id in &relevant[..6] {
        e.patch(id, json!({"pinned": true})).await;
    }
    for id in &irrelevant[..6] {
        e.patch(id, json!({"user_action": "Drop"})).await;
    }
    // Pinning the same node again, or unpinning one, does not add choices.
    e.patch(&relevant[0], json!({"pinned": true})).await;
    e.patch(&relevant[1], json!({"pinned": false})).await;
    // Changing a slider is not a keep-or-reduce decision.
    e.patch(&relevant[7], json!({"importance": 0.9})).await;

    let o = e.get("/api/learning").await;
    assert_eq!(
        (o["counts"]["total"].as_i64(), o["counts"]["keep"].as_i64(), o["counts"]["reduce"].as_i64()),
        (Some(12), Some(6), Some(6))
    );
    let learned = &o["learned"];
    assert_eq!(learned["changed"], true, "{}", learned["reason"]);
    let (cur, new) = (o["current"]["w_task"].as_f64().unwrap(), learned["weights"]["w_task"].as_f64().unwrap());
    assert!(new > cur + 0.05, "relevance now matters more, if only a little after 12 choices: {cur} -> {new}");
    assert!(learned["auc_after"].as_f64().unwrap() >= learned["auc_before"].as_f64().unwrap());
    assert!(learned["auc_after"].as_f64().unwrap() > 0.95);

    // Looking is free: nothing about the session changed.
    let plan = e.get("/api/sessions/s/plan").await;
    assert_eq!(plan["weights"]["w_task"].as_f64().unwrap(), cur);

    // Applying to one session changes that session only.
    let r: Value =
        e.c.post(format!("{}/api/learning/apply", e.p))
            .json(&json!({"session": "s"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_eq!(r["applied"], true);
    let plan = e.get("/api/sessions/s/plan").await;
    assert!((plan["weights"]["w_task"].as_f64().unwrap() - new).abs() < 1e-4);
    assert_eq!(e.get("/api/learning").await["current_is_learned"], false);

    // Applying without a session makes them the default for sessions that have none of their own.
    let (_, _) = e.seed("fresh").await;
    assert_eq!(e.get("/api/sessions/fresh/plan").await["weights"]["w_task"].as_f64().unwrap(), cur);
    let r: Value =
        e.c.post(format!("{}/api/learning/apply", e.p)).json(&json!({})).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["applied"], true);
    assert!((e.get("/api/sessions/fresh/plan").await["weights"]["w_task"].as_f64().unwrap() - new).abs() < 1e-4);
    assert_eq!(e.get("/api/learning").await["current_is_learned"], true);
    // ...and it can be undone.
    assert_eq!(e.c.delete(format!("{}/api/learning/default", e.p)).send().await.unwrap().status(), 204);
    assert_eq!(e.get("/api/sessions/fresh/plan").await["weights"]["w_task"].as_f64().unwrap(), cur);

    // Forgetting the choices empties the log.
    assert_eq!(e.c.delete(format!("{}/api/learning", e.p)).send().await.unwrap().status(), 204);
    assert_eq!(e.get("/api/learning").await["counts"]["total"], 0);
}

#[tokio::test]
async fn restoring_a_node_counts_as_wanting_it_kept_and_applying_with_too_little_data_does_nothing() {
    let e = env().await;
    let (relevant, _) = e.seed("s").await;
    e.c.post(format!("{}/api/nodes/{}/restore", e.p, relevant[0])).send().await.unwrap();
    let o = e.get("/api/learning").await;
    assert_eq!((o["counts"]["keep"].as_i64(), o["counts"]["reduce"].as_i64()), (Some(1), Some(0)));

    let r: Value =
        e.c.post(format!("{}/api/learning/apply", e.p))
            .json(&json!({"session": "s"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    assert_eq!(r["applied"], false);
    assert!(r["reason"].as_str().unwrap().contains("not enough"));
    let defaults = e.get("/api/sessions/s/plan").await["weights"].clone();
    assert_eq!(defaults["w_task"], 1.0, "weights are untouched");

    // Unknown sessions are reported, not silently ignored (once there is something to apply).
    let status =
        e.c.post(format!("{}/api/learning/apply", e.p))
            .json(&json!({"session": "nope"}))
            .send()
            .await
            .unwrap()
            .status();
    assert_eq!(status, 200, "nothing to apply yet, so nothing to reject");
}

#[tokio::test]
async fn a_node_that_does_not_exist_is_a_404_and_records_nothing() {
    let e = env().await;
    let r = e.c.patch(format!("{}/api/nodes/ghost", e.p)).json(&json!({"pinned": true})).send().await.unwrap();
    assert_eq!(r.status(), 404);
    assert_eq!(e.get("/api/learning").await["counts"]["total"], 0);
}
