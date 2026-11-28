//! Learning the scoring weights from the user's pins, restores and forced actions.
//!
//! `GET /api/learning` shows what has been recorded and the weights that would fit it. Nothing
//! changes until `POST /api/learning/apply`, which sets them for one session or as the default.

use std::sync::Arc;

use axum::{
    extract::State as AxState,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use loom_core::{
    learn::{learn, LearnConfig, Learned},
    model::Action,
    policy::Weights,
};
use loom_store::{Choice, ChoiceCounts, NodePatch, SessionUpdate};
use serde::{Deserialize, Serialize};

use crate::gateway::State;

pub fn routes() -> Router<Arc<State>> {
    Router::new()
        .route("/api/learning", get(overview).delete(clear_choices))
        .route("/api/learning/apply", post(apply))
        .route("/api/learning/default", delete(reset_default))
}

/// What a node edit says about what the user wanted, if anything: pinning wins over a forced action.
pub fn choice_of(p: &NodePatch) -> Option<Choice> {
    if p.pinned == Some(true) {
        return Some(Choice::Pin);
    }
    match p.user_action {
        Some(Some(Action::Keep)) => Some(Choice::Keep),
        Some(Some(Action::Summarize)) => Some(Choice::Summarize),
        Some(Some(Action::Drop)) => Some(Choice::Drop),
        _ => None,
    }
}

#[derive(Serialize)]
struct Overview {
    counts: ChoiceCounts,
    /// The weights in use for sessions that have none of their own.
    current: Weights,
    /// Whether `current` was set by learning (rather than being the built-in defaults).
    current_is_learned: bool,
    learned: Learned,
}

async fn compute(st: &State) -> anyhow::Result<Option<(Overview, Weights)>> {
    let Some(store) = &st.store else { return Ok(None) };
    let (samples, stored, counts) = tokio::try_join!(store.choices(), store.default_weights(), store.choice_counts())?;
    let current_is_learned = stored.is_some();
    let current = stored.unwrap_or_default();
    let learned = learn(&samples, &current, &LearnConfig::default());
    let weights = learned.weights.clone();
    Ok(Some((Overview { counts, current, current_is_learned, learned }, weights)))
}

fn internal(e: anyhow::Error) -> Response {
    tracing::error!(error = %e, "learning api error");
    (StatusCode::INTERNAL_SERVER_ERROR, "loom: internal error").into_response()
}

fn unavailable() -> Response {
    (StatusCode::SERVICE_UNAVAILABLE, "loom: store unavailable").into_response()
}

async fn overview(AxState(st): AxState<Arc<State>>) -> Response {
    match compute(&st).await {
        Ok(Some((o, _))) => Json(o).into_response(),
        Ok(None) => unavailable(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
struct Apply {
    /// Set the learned weights for this session; without it they become the default for sessions
    /// that have no weights of their own.
    session: Option<String>,
}

#[derive(Serialize)]
struct Applied {
    applied: bool,
    reason: String,
    weights: Weights,
}

async fn apply(AxState(st): AxState<Arc<State>>, Json(a): Json<Apply>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    let (o, weights) = match compute(&st).await {
        Ok(Some(x)) => x,
        Ok(None) => return unavailable(),
        Err(e) => return internal(e),
    };
    if !o.learned.changed {
        return Json(Applied { applied: false, reason: o.learned.reason, weights: o.current }).into_response();
    }
    let res = match &a.session {
        Some(id) => match store
            .update_session(id, &SessionUpdate { weights: Some(weights.clone()), ..Default::default() })
            .await
        {
            Ok(true) => Ok(()),
            Ok(false) => return (StatusCode::NOT_FOUND, "loom: unknown session").into_response(),
            Err(e) => Err(e),
        },
        None => store.set_default_weights(Some(&weights)).await,
    };
    if let Err(e) = res {
        return internal(e);
    }
    match &a.session {
        Some(id) => crate::api::plan_updated(&st, id),
        None => {
            if let Ok(all) = store.list_sessions().await {
                all.iter().for_each(|s| crate::api::plan_updated(&st, &s.id));
            }
        }
    }
    Json(Applied { applied: true, reason: o.learned.reason, weights }).into_response()
}

/// Forget every recorded choice (the weights already applied stay as they are).
async fn clear_choices(AxState(st): AxState<Arc<State>>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    match store.clear_choices().await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => internal(e),
    }
}

/// Go back to the built-in default weights for sessions that have none of their own.
async fn reset_default(AxState(st): AxState<Arc<State>>) -> Response {
    let Some(store) = &st.store else { return unavailable() };
    match store.set_default_weights(None).await {
        Ok(()) => {
            if let Ok(all) = store.list_sessions().await {
                all.iter().for_each(|s| crate::api::plan_updated(&st, &s.id));
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => internal(e),
    }
}
