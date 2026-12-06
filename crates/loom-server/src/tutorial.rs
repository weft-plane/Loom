//! Sample data for the in-app tutorial.
//!
//! A fresh Loom has no sessions, so there would be nothing to point at. `POST /api/tutorial/demo`
//! creates a small, believable demo (an agent that fixes a parser bug, with sub-agents), without
//! calling any model. `…/replay` runs a request through the real Enforce pipeline under a tight
//! budget so the tour can show what Enforce does, and `DELETE …` removes the demo again.
//!
//! The demo's sessions all start with `tutorial-demo`, and nothing done to them is recorded for
//! learning, so touring Loom never skews the weights learned from real use.

use std::sync::Arc;

use anyhow::Result;
use axum::{
    extract::State as AxState,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use bytes::Bytes;
use loom_core::{model::EntityKind, model::Provider, normalize::normalize};
use loom_store::{SessionUpdate, Store};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{gateway::State, summarizer::Creds};

pub const DEMO: &str = "tutorial-demo";
const SEARCH: &str = "tutorial-demo/search";
const GREP: &str = "tutorial-demo/search/grep";
const TESTS: &str = "tutorial-demo/tests";
const ALL: [&str; 4] = [DEMO, SEARCH, GREP, TESTS];

/// Is this session part of the tutorial demo?
pub fn is_tutorial(session: &str) -> bool {
    session == DEMO || session.starts_with("tutorial-demo/")
}

pub fn routes() -> Router<Arc<State>> {
    Router::new()
        .route("/api/tutorial/demo", post(create).delete(remove))
        .route("/api/tutorial/demo/replay", post(replay))
}

const PARSER_V1: &str = "fn parse_token(input: &str) -> Token {\n    // BUG: off by one when the header has a trailing space\n    let end = input.len() - 1;\n    Token::new(&input[..end])\n}\n\nfn parse_claims(body: &str) -> Claims {\n    serde_json::from_str(body).unwrap()\n}\n";
const PARSER_V2: &str = "fn parse_token(input: &str) -> Token {\n    let end = input.trim_end().len();\n    Token::new(&input[..end])\n}\n\nfn parse_claims(body: &str) -> Claims {\n    serde_json::from_str(body).unwrap()\n}\n";

fn test_log() -> String {
    let mut s: String = (0..36)
        .map(|i| {
            format!(
                "2024-03-0{} 12:0{}:{} info worker-{} processed {} items in {} ms",
                1 + i % 9,
                i % 10,
                10 + i,
                i % 7,
                100 + i * 3,
                20 + i
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    s.push_str("\nFAILED: parser rejects a header with a trailing space (ticket AUTH-4417)");
    s
}

fn call(id: &str, name: &str, input: Value, say: &str) -> Value {
    json!({"role": "assistant", "content": [{"type": "text", "text": say}, {"type": "tool_use", "id": id, "name": name, "input": input}]})
}

fn result(id: &str, content: &str) -> Value {
    json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": content}]})
}

/// The demo agent's conversation after `turn` requests (1 to 3): each request carries the whole history.
fn body(turn: usize) -> Value {
    let mut m = vec![
        json!({"role": "user", "content": "Fix the auth parser: it rejects headers with a trailing space. Keep notes as you go."}),
    ];
    m.push(call("t1", "read_file", json!({"path": "src/auth/parser.rs"}), "Let me read the parser first."));
    m.push(result("t1", PARSER_V1));
    if turn >= 2 {
        m.push(call(
            "t2",
            "run_command",
            json!({"command": "cargo test auth"}),
            "Running the auth tests to see the failure.",
        ));
        m.push(result("t2", &test_log()));
        m.push(call("t3", "list_dir", json!({"path": "src/auth"}), "Checking what else lives next to it."));
        m.push(result("t3", "parser.rs\nclaims.rs\nmod.rs\nREADME.md"));
    }
    if turn >= 3 {
        m.push(call(
            "t4",
            "edit_file",
            json!({"path": "src/auth/parser.rs", "old": "input.len() - 1", "new": "input.trim_end().len()"}),
            "Found it: the length is off by one. Fixing.",
        ));
        m.push(result("t4", "edited src/auth/parser.rs"));
        m.push(call(
            "t5",
            "read_file",
            json!({"path": "src/auth/parser.rs"}),
            "Reading the file again to check the fix.",
        ));
        m.push(result("t5", PARSER_V2));
        m.push(json!({"role": "assistant", "content": "The fix is in. The trailing space no longer shifts the end of the token."}));
        m.push(json!({"role": "user", "content": "thanks, now add a regression test for the trailing space case"}));
    }
    json!({"model": "demo-model", "system": "You are a careful coding agent.", "messages": m})
}

/// Create the demo if it is not there yet. Returns whether anything was created.
pub async fn seed(store: &Store) -> Result<bool> {
    if store.session_mode(DEMO).await?.is_some() {
        return Ok(false);
    }
    for turn in 1..=3 {
        ingest(store, DEMO, &body(turn)).await?;
    }
    let sub = |text: &str| json!({"model": "demo-model", "system": "You are a research helper.", "messages": [{"role": "user", "content": text}]});
    ingest(store, SEARCH, &sub(&format!("Find every caller of parse_token and list them. {}", "context ".repeat(260))))
        .await?;
    ingest(store, GREP, &sub("grep -rn parse_token src/")).await?;
    ingest(
        store,
        TESTS,
        &sub(&format!("Write regression tests for the trailing space case. {}", "details ".repeat(110))),
    )
    .await?;
    store.link_session(SEARCH, Some(DEMO), Some("researcher")).await?;
    store.link_session(GREP, Some(SEARCH), Some("grep")).await?;
    store.link_session(TESTS, Some(DEMO), Some("tests")).await?;

    // One thing the user wants remembered, so the knowledge tab has something of its own in it.
    let e = store
        .create_entity(DEMO, EntityKind::Note, "auth ticket", Some("the open bug"))
        .await
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    store
        .create_fact(DEMO, &e.id, "note", None, "the trailing space bug is ticket AUTH-4417", true)
        .await
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    Ok(true)
}

async fn ingest(store: &Store, session: &str, b: &Value) -> Result<()> {
    let n = normalize(Provider::Anthropic, b.to_string().as_bytes()).map_err(|e| anyhow::anyhow!(e))?;
    store.ingest(session, Provider::Anthropic, n.model.as_deref(), &n.msgs).await?;
    Ok(())
}

async fn create(AxState(st): AxState<Arc<State>>) -> Response {
    let Some(store) = &st.store else {
        return (StatusCode::SERVICE_UNAVAILABLE, "loom: store unavailable").into_response();
    };
    match seed(store).await {
        Ok(created) => {
            for s in ALL {
                crate::api::plan_updated(&st, s);
            }
            Json(json!({"session": DEMO, "created": created})).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "could not create the tutorial demo");
            (StatusCode::INTERNAL_SERVER_ERROR, "loom: could not create the demo").into_response()
        }
    }
}

async fn remove(AxState(st): AxState<Arc<State>>) -> Response {
    let Some(store) = &st.store else {
        return (StatusCode::SERVICE_UNAVAILABLE, "loom: store unavailable").into_response();
    };
    for s in ALL {
        if let Err(e) = store.delete_session(s).await {
            tracing::error!(error = %e, "could not remove the tutorial demo");
            return (StatusCode::INTERNAL_SERVER_ERROR, "loom: could not remove the demo").into_response();
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize, Default)]
struct ReplayReq {
    /// Token budget for the sample request (default 600: well under the demo's ~1,000 tokens, so the
    /// demo visibly gets trimmed).
    budget_tokens: Option<i64>,
}

#[derive(Serialize)]
struct Replayed {
    mode: &'static str,
    budget_tokens: i64,
    /// What the agent asked to send, and what Enforce would send the model, in Loom's token estimate.
    asked_tokens: u32,
    sent_tokens: u32,
    messages_before: usize,
    messages_after: usize,
    dropped: usize,
    summarized: usize,
}

/// Run one more request of the demo through Enforce under a tight budget, without any model: the
/// rewritten request is simply discarded. It records a real turn, so the Plan, Turn diff and Context
/// tabs all show what happened.
async fn replay(AxState(st): AxState<Arc<State>>, req: Option<Json<ReplayReq>>) -> Response {
    let Some(store) = st.store.clone() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "loom: store unavailable").into_response();
    };
    let budget = req.and_then(|r| r.0.budget_tokens).unwrap_or(600).clamp(200, 200_000);
    let res: Result<Replayed> = async {
        seed(&store).await?;
        store.update_session(DEMO, &SessionUpdate { mode: Some("Enforce".into()), budget_tokens: Some(budget), ..Default::default() }).await?;
        let mut b = body(3);
        let n = store.turn_count(DEMO).await?;
        if let Some(m) = b["messages"].as_array_mut() {
            m.push(json!({"role": "assistant", "content": "On it."}));
            m.push(json!({"role": "user", "content": format!("Also double-check the error wording. (sample request {n})")}));
        }
        let before = b["messages"].as_array().map(Vec::len).unwrap_or(0);
        let bytes = Bytes::from(b.to_string());
        let done = crate::enforce::enforce(&store, None, st.embedder.as_ref(), &st.events, Provider::Anthropic, DEMO, &bytes, &Creds::default()).await?;
        let after = done
            .body
            .as_ref()
            .and_then(|b| serde_json::from_slice::<Value>(b).ok())
            .and_then(|v| v["messages"].as_array().map(Vec::len))
            .unwrap_or(before);
        Ok(Replayed {
            mode: "Enforce",
            budget_tokens: budget,
            asked_tokens: done.original_tokens,
            sent_tokens: done.sent_tokens,
            messages_before: before,
            messages_after: after,
            dropped: done.dropped,
            summarized: done.summarized,
        })
    }
    .await;
    match res {
        Ok(r) => {
            crate::api::plan_updated(&st, DEMO);
            Json(r).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "tutorial replay failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "loom: the sample request failed").into_response()
        }
    }
}
