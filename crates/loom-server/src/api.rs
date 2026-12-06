//! Control API (read-only in Phase 2).

use std::sync::Arc;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, State as AxState,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, patch, post, put},
    Json, Router,
};
use loom_core::{
    model::{Action, Node},
    policy::{self, Matcher, Plan, PolicyRule, Weights},
};
use loom_store::{NodePatch, SessionUpdate};
use serde::{Deserialize, Serialize};

use crate::gateway::State;

pub fn routes() -> Router<Arc<State>> {
    Router::new()
        .route("/api/sessions", get(sessions).post(create_session))
        .route("/api/sessions/{id}/nodes", get(nodes))
        .route("/api/sessions/{id}/graph", get(graph))
        .route("/api/sessions/{id}/turns", get(turns))
        .route("/api/sessions/{id}/family", get(family))
        .route("/api/sessions/{id}/diff/{a}/{b}", get(diff))
        .route("/ws/sessions/{id}", get(ws))
        .route("/api/sessions/{id}", put(update_session))
        .route("/api/sessions/{id}/plan", get(plan))
        .route("/api/sessions/{id}/match", post(match_rule))
        .route("/api/nodes/{id}", patch(patch_node))
        .route("/api/nodes/{id}/restore", post(restore_node))
        .route("/api/rules", get(list_rules).post(create_rule))
        .route("/api/rules/{id}", put(update_rule).delete(delete_rule))
        .merge(crate::knowledge_api::routes())
        .merge(crate::learning_api::routes())
        .merge(crate::tutorial::routes())
}

async fn turns(AxState(st): AxState<Arc<State>>, Path(id): Path<String>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    match store.list_turns(&id).await {
        Ok(t) => Json(t).into_response(),
        Err(e) => internal(e),
    }
}

async fn diff(AxState(st): AxState<Arc<State>>, Path((id, a, b)): Path<(String, u32, u32)>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    match store.diff_turns(&id, a, b).await {
        Ok(Some(d)) => Json(d).into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, "unknown turn").into_response(),
        Err(e) => internal(e),
    }
}

/// Live events for one session: `{"type":"turn_completed","turn":N,...}`.
async fn ws(AxState(st): AxState<Arc<State>>, Path(id): Path<String>, up: WebSocketUpgrade) -> Response {
    let rx = st.events.subscribe();
    up.on_upgrade(move |socket| pump(socket, rx, id))
}

async fn pump(mut socket: WebSocket, mut rx: tokio::sync::broadcast::Receiver<crate::gateway::Event>, id: String) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ev) if ev.session == id => {
                    let Ok(json) = serde_json::to_string(&ev) else { continue };
                    if socket.send(Message::Text(json.into())).await.is_err() { break }
                }
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            },
            // Client went away (or sent something we ignore).
            msg = socket.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                _ => {}
            },
        }
    }
}

#[derive(Serialize)]
struct NodeView {
    #[serde(flatten)]
    node: Node,
    preview: String,
}

fn unavailable() -> Response {
    (StatusCode::SERVICE_UNAVAILABLE, "loom: store unavailable").into_response()
}

fn internal(e: anyhow::Error) -> Response {
    tracing::error!(error = %e, "api error");
    (StatusCode::INTERNAL_SERVER_ERROR, "loom: internal error").into_response()
}

async fn sessions(AxState(st): AxState<Arc<State>>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    match store.list_sessions().await {
        Ok(s) => Json(s).into_response(),
        Err(e) => internal(e),
    }
}

fn view(mut node: Node) -> NodeView {
    let preview: String = node.content.chars().take(200).collect();
    node.content.clear(); // full content stays in the store; lists get a preview
    NodeView { node, preview }
}

async fn nodes(AxState(st): AxState<Arc<State>>, Path(id): Path<String>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    match store.list_nodes(&id).await {
        Ok(ns) => Json(ns.into_iter().map(view).collect::<Vec<_>>()).into_response(),
        Err(e) => internal(e),
    }
}

#[derive(Serialize)]
struct Graph {
    nodes: Vec<NodeView>,
    edges: Vec<loom_core::graph::Edge>,
}

async fn graph(AxState(st): AxState<Arc<State>>, Path(id): Path<String>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    match tokio::try_join!(store.list_nodes(&id), store.list_edges(&id)) {
        Ok((ns, edges)) => Json(Graph { nodes: ns.into_iter().map(view).collect(), edges }).into_response(),
        Err(e) => internal(e),
    }
}

// ---------------------------------------------------------------- policy

fn bad(msg: &str) -> Response {
    (StatusCode::BAD_REQUEST, msg.to_string()).into_response()
}

fn not_found(what: &str) -> Response {
    (StatusCode::NOT_FOUND, format!("unknown {what}")).into_response()
}

/// Tell live viewers that the next plan changed.
pub(crate) fn plan_updated(st: &State, session: &str) {
    let _ = st.events.send(crate::gateway::Event {
        session: session.to_string(),
        kind: "plan_updated",
        turn: 0,
        new: 0,
        missing: 0,
        tokens: 0,
    });
}

#[derive(Serialize)]
struct PlanResponse {
    plan: Plan,
    mode: String,
    /// 0 in settings means "model default"; this is the budget actually used.
    budget_tokens: u32,
    budget_is_default: bool,
    /// Tokens of your notes, already taken out of `budget_tokens` (Enforce adds them to every request).
    notes_tokens: u32,
    weights: Weights,
    /// Edits made since the last model call; they apply to the next one.
    pending_changes: bool,
    /// The model used for summaries, if one is configured.
    summarizer: Option<SummarizerInfo>,
}

#[derive(Serialize)]
struct SummarizerInfo {
    model: String,
    provider: String,
}

async fn plan(AxState(st): AxState<Arc<State>>, Path(id): Path<String>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    let res: anyhow::Result<Option<PlanResponse>> = async {
        let (Some(data), Some(settings)) = (store.policy_data(&id).await?, store.session_settings(&id).await?) else {
            return Ok(None);
        };
        let notes_tokens = data.memory_tokens;
        let mut inp = data.input;
        if let Some(e) = &st.embedder {
            inp.semantic = e.semantic_scores(&id, &inp, false).await;
        }
        Ok(Some(PlanResponse {
            plan: policy::plan(&inp),
            mode: settings.mode,
            budget_tokens: inp.budget,
            budget_is_default: settings.budget_tokens <= 0,
            notes_tokens,
            weights: inp.weights,
            pending_changes: store.pending_changes(&id).await?,
            summarizer: st
                .summarizer
                .as_ref()
                .map(|s| SummarizerInfo { model: s.cfg.model.clone(), provider: format!("{:?}", s.cfg.provider) }),
        }))
    }
    .await;
    match res {
        Ok(Some(p)) => Json(p).into_response(),
        Ok(None) => not_found("session"),
        Err(e) => internal(e),
    }
}

fn check_update(u: &SessionUpdate) -> Option<Response> {
    match u.mode.as_deref() {
        None | Some("Observe") | Some("Suggest") | Some("Enforce") => {}
        Some(_) => return Some(bad("mode must be Observe, Suggest or Enforce")),
    }
    if u.budget_tokens.is_some_and(|b| b < 0) {
        return Some(bad("budget_tokens must be >= 0 (0 = model default)"));
    }
    if let Some(w) = &u.weights {
        let nums = [w.w_imp, w.w_rec, w.w_ref, w.w_task, w.w_sup, w.tau, w.summarize_threshold];
        if nums.iter().any(|x| !x.is_finite()) || w.tau <= 0.0 {
            return Some(bad("weights must be finite numbers and tau must be > 0"));
        }
    }
    None
}

#[derive(Serialize)]
struct FamilyMember {
    id: String,
    name: Option<String>,
    parent_id: Option<String>,
    agent: Option<String>,
    depth: usize,
    model: Option<String>,
    mode: String,
    turns: i64,
    nodes: i64,
    /// Tokens in this agent's newest request, as it sent it and as the model received it.
    request_tokens: i64,
    sent_tokens: i64,
    saved_tokens: i64,
}

#[derive(Serialize, Default)]
struct FamilyTotals {
    sessions: usize,
    turns: i64,
    request_tokens: i64,
    sent_tokens: i64,
    saved_tokens: i64,
}

#[derive(Serialize)]
struct Family {
    root: String,
    members: Vec<FamilyMember>,
    totals: FamilyTotals,
}

/// Every agent in the tree this session belongs to, parents first, with what each is holding.
async fn family(AxState(st): AxState<Arc<State>>, Path(id): Path<String>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    let res = async {
        let (all, latest) = tokio::try_join!(store.list_sessions(), store.latest_request_tokens())?;
        Ok::<_, anyhow::Error>((all, latest))
    }
    .await;
    let (mut all, latest) = match res {
        Ok(x) => x,
        Err(e) => return internal(e),
    };
    if !all.iter().any(|s| s.id == id) {
        return not_found("session");
    }
    // Oldest first, so siblings keep a stable order.
    all.sort_by_key(|s| s.created_at);
    let links: Vec<_> = all.iter().map(|s| (s.id.clone(), s.parent_id.clone())).collect();
    let tree = loom_core::agents::family(&links, &id);
    let by_id: std::collections::HashMap<_, _> = all.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut totals = FamilyTotals::default();
    let members: Vec<FamilyMember> = tree
        .iter()
        .filter_map(|m| {
            let s = by_id.get(m.id.as_str())?;
            let (request_tokens, sent_tokens) = latest.get(&s.id).copied().unwrap_or((0, 0));
            totals.sessions += 1;
            totals.turns += s.turns;
            totals.request_tokens += request_tokens;
            totals.sent_tokens += sent_tokens;
            totals.saved_tokens += s.saved_tokens;
            Some(FamilyMember {
                id: s.id.clone(),
                name: s.name.clone(),
                parent_id: m.parent.clone(),
                agent: s.agent.clone(),
                depth: m.depth,
                model: s.model.clone(),
                mode: s.mode.clone(),
                turns: s.turns,
                nodes: s.nodes,
                request_tokens,
                sent_tokens,
                saved_tokens: s.saved_tokens,
            })
        })
        .collect();
    let root = members.first().map(|m| m.id.clone()).unwrap_or(id);
    Json(Family { root, members, totals }).into_response()
}

async fn update_session(
    AxState(st): AxState<Arc<State>>,
    Path(id): Path<String>,
    Json(u): Json<SessionUpdate>,
) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    if let Some(bad) = check_update(&u) {
        return bad;
    }
    match store.update_session(&id, &u).await {
        Ok(true) => {
            plan_updated(&st, &id);
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => not_found("session"),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
struct NewSession {
    id: String,
    /// Make this a sub-agent of another session.
    parent: Option<String>,
    /// A short label for the agent.
    agent: Option<String>,
    #[serde(flatten)]
    settings: SessionUpdate,
}

/// Create a session before its first request (idempotent), optionally with settings, so an
/// SDK can set a budget or mode up front. An existing session just gets the settings applied.
async fn create_session(AxState(st): AxState<Arc<State>>, Json(n): Json<NewSession>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    let id = n.id.trim();
    if id.is_empty() || id.chars().count() > 200 || id.chars().any(char::is_control) {
        return bad("id must be 1 to 200 characters, without control characters");
    }
    if let Some(bad) = check_update(&n.settings) {
        return bad;
    }
    let parent = n.parent.as_deref().map(str::trim).filter(|p| !p.is_empty());
    let agent = n.agent.as_deref().map(str::trim).filter(|a| !a.is_empty());
    if parent.is_some_and(|p| p.chars().count() > 200 || p.chars().any(char::is_control)) {
        return bad("parent must be 1 to 200 characters, without control characters");
    }
    if agent.is_some_and(|a| a.chars().count() > 80 || a.chars().any(char::is_control)) {
        return bad("agent must be 1 to 80 characters, without control characters");
    }
    let res: anyhow::Result<Result<bool, &str>> = async {
        let created = store.ensure_session(id).await?;
        if (parent.is_some() || agent.is_some()) && !store.link_session(id, parent, agent).await? {
            return Ok(Err("that parent would make a loop or a tree that is too deep"));
        }
        store.update_session(id, &n.settings).await?;
        Ok(Ok(created))
    }
    .await;
    let res = match res {
        Ok(Ok(created)) => Ok(created),
        Ok(Err(why)) => return (StatusCode::CONFLICT, why.to_string()).into_response(),
        Err(e) => Err(e),
    };
    match res {
        Ok(created) => {
            plan_updated(&st, id);
            (
                if created { StatusCode::CREATED } else { StatusCode::OK },
                Json(serde_json::json!({ "id": id, "created": created })),
            )
                .into_response()
        }
        Err(e) => internal(e),
    }
}

async fn patch_node(AxState(st): AxState<Arc<State>>, Path(id): Path<String>, Json(p): Json<NodePatch>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    if p.importance.is_some_and(|i| !i.is_finite()) {
        return bad("importance must be a number between 0 and 1");
    }
    // What the node looked like when the user chose, for learning. Never allowed to get in the way.
    let choice = crate::learning_api::choice_of(&p);
    let before = match choice {
        Some(_) => store.choice_context(&id).await.ok().flatten(),
        None => None,
    };
    match store.patch_node(&id, &p).await {
        Ok(Some(session)) => {
            // The tutorial's demo session is for touring: clicking in it teaches Loom nothing.
            let before = before.filter(|_| !crate::tutorial::is_tutorial(&session));
            if let (Some(c), Some((_, f))) = (choice, before) {
                if let Err(e) = store.record_choice(&session, &id, c, &f).await {
                    tracing::debug!(error = %e, "could not record the choice");
                }
            }
            plan_updated(&st, &session);
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(None) => not_found("node"),
        Err(e) => internal(e),
    }
}

async fn restore_node(AxState(st): AxState<Arc<State>>, Path(id): Path<String>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    let before = store.choice_context(&id).await.ok().flatten();
    match store.restore_node(&id).await {
        Ok(Some(session)) => {
            if let Some((_, f)) = before.filter(|_| !crate::tutorial::is_tutorial(&session)) {
                if let Err(e) = store.record_choice(&session, &id, loom_store::Choice::Restore, &f).await {
                    tracing::debug!(error = %e, "could not record the choice");
                }
            }
            plan_updated(&st, &session);
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(None) => not_found("node"),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
struct RuleQuery {
    session: Option<String>,
}

async fn list_rules(
    AxState(st): AxState<Arc<State>>,
    axum::extract::Query(q): axum::extract::Query<RuleQuery>,
) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    match store.list_rules(q.session.as_deref()).await {
        Ok(r) => Json(r).into_response(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
struct RuleBody {
    session_id: Option<String>,
    matcher: Matcher,
    action: Action,
    #[serde(default)]
    priority: i32,
}

async fn save_rule(st: &State, id: String, b: RuleBody) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    if b.matcher.is_empty() {
        return bad("a rule needs at least one condition (kind, source_glob, min_tokens, older_than_turns)");
    }
    let rule = PolicyRule { id, session_id: b.session_id, matcher: b.matcher, action: b.action, priority: b.priority };
    match store.upsert_rule(&rule).await {
        Ok(()) => {
            match &rule.session_id {
                Some(s) => plan_updated(st, s),
                None => {
                    if let Ok(all) = store.list_sessions().await {
                        all.iter().for_each(|s| plan_updated(st, &s.id));
                    }
                }
            }
            (StatusCode::OK, Json(rule)).into_response()
        }
        Err(e) => internal(e),
    }
}

async fn create_rule(AxState(st): AxState<Arc<State>>, Json(b): Json<RuleBody>) -> Response {
    save_rule(&st, ulid::Ulid::new().to_string(), b).await
}

async fn update_rule(AxState(st): AxState<Arc<State>>, Path(id): Path<String>, Json(b): Json<RuleBody>) -> Response {
    save_rule(&st, id, b).await
}

async fn delete_rule(AxState(st): AxState<Arc<State>>, Path(id): Path<String>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    match store.delete_rule(&id).await {
        Ok(true) => {
            if let Ok(all) = store.list_sessions().await {
                all.iter().for_each(|s| plan_updated(&st, &s.id));
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => not_found("rule"),
        Err(e) => internal(e),
    }
}

#[derive(Serialize)]
struct MatchResult {
    count: usize,
    tokens: u32,
    ids: Vec<String>,
}

/// Live match count for the rule editor: which nodes of the next request would this matcher hit?
async fn match_rule(AxState(st): AxState<Arc<State>>, Path(id): Path<String>, Json(m): Json<Matcher>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    match store.policy_input(&id).await {
        Ok(Some(inp)) => {
            let hits: Vec<_> =
                inp.nodes.iter().filter(|n| m.matches(n, inp.latest_turn.saturating_sub(n.first_seen_turn))).collect();
            Json(MatchResult {
                count: hits.len(),
                tokens: hits.iter().map(|n| n.tokens).sum(),
                ids: hits.iter().map(|n| n.id.clone()).collect(),
            })
            .into_response()
        }
        Ok(None) => not_found("session"),
        Err(e) => internal(e),
    }
}
