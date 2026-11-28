//! Recording what the user chooses to keep or reduce, and the default scoring weights.

use anyhow::Result;
use loom_core::{
    learn::Sample,
    policy::{node_features, Features, Weights},
};
use sqlx::Row;

use crate::{now_ms, Store};

/// What the user did to a node, as far as learning is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Pin,
    Restore,
    Keep,
    Summarize,
    Drop,
}

impl Choice {
    pub fn as_str(self) -> &'static str {
        match self {
            Choice::Pin => "pin",
            Choice::Restore => "restore",
            Choice::Keep => "keep",
            Choice::Summarize => "summarize",
            Choice::Drop => "drop",
        }
    }

    /// Did the user want the node kept (as opposed to reduced)?
    pub fn keeps(self) -> bool {
        matches!(self, Choice::Pin | Choice::Restore | Choice::Keep)
    }
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct ChoiceCounts {
    pub total: i64,
    pub keep: i64,
    pub reduce: i64,
}

impl Store {
    /// The scoring features of one node as they are right now: take this before changing the node,
    /// because the user's own change (a new importance, say) is not what led to their decision.
    /// Returns the node's session too; `None` if the node or its session is unknown.
    pub async fn choice_context(&self, node_id: &str) -> Result<Option<(String, Features)>> {
        let session: Option<String> = sqlx::query_scalar("SELECT session_id FROM nodes WHERE id = ?")
            .bind(node_id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(session) = session else { return Ok(None) };
        let Some(input) = self.policy_input(&session).await? else { return Ok(None) };
        let feats = node_features(&input);
        Ok(input.nodes.iter().position(|n| n.id == node_id).map(|i| (session, feats[i])))
    }

    /// Remember that the user did `choice` to this node when it looked like `f`.
    pub async fn record_choice(&self, session: &str, node_id: &str, choice: Choice, f: &Features) -> Result<()> {
        sqlx::query(
            "INSERT INTO user_choices
               (id, session_id, node_id, kind, keep, f_importance, f_recency, f_refs, f_relevance, f_superseded, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(node_id, kind) DO UPDATE SET
               keep = excluded.keep, f_importance = excluded.f_importance, f_recency = excluded.f_recency,
               f_refs = excluded.f_refs, f_relevance = excluded.f_relevance, f_superseded = excluded.f_superseded,
               created_at = excluded.created_at",
        )
        .bind(ulid::Ulid::new().to_string())
        .bind(session)
        .bind(node_id)
        .bind(choice.as_str())
        .bind(choice.keeps() as i64)
        .bind(f.importance as f64)
        .bind(f.recency as f64)
        .bind(f.refs as f64)
        .bind(f.relevance as f64)
        .bind(f.superseded as f64)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Everything recorded, oldest first.
    pub async fn choices(&self) -> Result<Vec<Sample>> {
        let rows = sqlx::query(
            "SELECT keep, f_importance, f_recency, f_refs, f_relevance, f_superseded FROM user_choices ORDER BY created_at, rowid",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|r| Sample {
                keep: r.get::<i64, _>("keep") != 0,
                features: Features {
                    importance: r.get::<f64, _>("f_importance") as f32,
                    recency: r.get::<f64, _>("f_recency") as f32,
                    refs: r.get::<f64, _>("f_refs") as f32,
                    relevance: r.get::<f64, _>("f_relevance") as f32,
                    superseded: r.get::<f64, _>("f_superseded") as f32,
                },
            })
            .collect())
    }

    pub async fn choice_counts(&self) -> Result<ChoiceCounts> {
        let r = sqlx::query("SELECT COUNT(*) AS n, COALESCE(SUM(keep), 0) AS k FROM user_choices")
            .fetch_one(&self.pool)
            .await?;
        let (total, keep): (i64, i64) = (r.get("n"), r.get("k"));
        Ok(ChoiceCounts { total, keep, reduce: total - keep })
    }

    /// Forget every recorded choice.
    pub async fn clear_choices(&self) -> Result<u64> {
        Ok(sqlx::query("DELETE FROM user_choices").execute(&self.pool).await?.rows_affected())
    }

    /// Weights used by sessions that have none of their own, if the user chose some.
    pub async fn default_weights(&self) -> Result<Option<Weights>> {
        let v: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = 'default_weights'")
            .fetch_optional(&self.pool)
            .await?;
        Ok(v.and_then(|v| serde_json::from_str(&v).ok()))
    }

    /// Set (or, with `None`, clear) the default weights.
    pub async fn set_default_weights(&self, w: Option<&Weights>) -> Result<()> {
        match w {
            Some(w) => {
                sqlx::query("INSERT INTO settings (key, value) VALUES ('default_weights', ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
                    .bind(serde_json::to_string(w)?)
                    .execute(&self.pool)
                    .await?;
            }
            None => {
                sqlx::query("DELETE FROM settings WHERE key = 'default_weights'").execute(&self.pool).await?;
            }
        }
        Ok(())
    }
}
