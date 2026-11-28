//! Embeddings of node text and the similarity edges derived from them.

use anyhow::Result;
use loom_core::embed::{from_bytes, to_bytes};
use sqlx::Row;

use crate::Store;

/// Text that needs an embedding: its content hash, and the (truncated) text to embed.
pub struct Pending {
    pub hash: [u8; 32],
    pub text: String,
}

/// A node with its embedding.
pub struct NodeVector {
    pub node_id: String,
    pub vector: Vec<f32>,
}

/// How much of a node's text is embedded. Models have input limits, and the start of a message or
/// file says most about what it is.
pub const EMBED_CHARS: usize = 2000;

impl Store {
    /// Distinct texts in this session that have no embedding from `model` yet, newest first.
    pub async fn pending_embeddings(&self, session_id: &str, model: &str, limit: usize) -> Result<Vec<Pending>> {
        let rows = sqlx::query(
            "SELECT n.content_hash, MIN(n.content) AS content, MAX(n.rowid) AS newest
             FROM nodes n
             WHERE n.session_id = ?1 AND n.status != 'DroppedByAgent'
               AND NOT EXISTS (SELECT 1 FROM embeddings e WHERE e.content_hash = n.content_hash AND e.model = ?2)
             GROUP BY n.content_hash ORDER BY newest DESC LIMIT ?3",
        )
        .bind(session_id)
        .bind(model)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .filter_map(|r| {
                let hash: [u8; 32] = r.get::<Vec<u8>, _>("content_hash").try_into().ok()?;
                let text: String = r.get::<String, _>("content").chars().take(EMBED_CHARS).collect();
                (!text.trim().is_empty()).then_some(Pending { hash, text })
            })
            .collect())
    }

    pub async fn put_embeddings(&self, model: &str, items: &[([u8; 32], Vec<f32>)]) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        for (hash, v) in items {
            sqlx::query("INSERT OR REPLACE INTO embeddings (content_hash, model, dim, vec) VALUES (?, ?, ?, ?)")
                .bind(hash.as_slice())
                .bind(model)
                .bind(v.len() as i64)
                .bind(to_bytes(v))
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The embedding of one text, if it has one.
    pub async fn embedding_of(&self, hash: &[u8; 32], model: &str) -> Result<Option<Vec<f32>>> {
        let b: Option<Vec<u8>> = sqlx::query_scalar("SELECT vec FROM embeddings WHERE content_hash = ? AND model = ?")
            .bind(hash.as_slice())
            .bind(model)
            .fetch_optional(&self.pool)
            .await?;
        Ok(b.and_then(|b| from_bytes(&b)))
    }

    /// Embeddings of the session's nodes (those that have one), in first-seen order. Rows that do not
    /// decode are skipped.
    pub async fn node_vectors(&self, session_id: &str, model: &str) -> Result<Vec<NodeVector>> {
        let rows = sqlx::query(
            "SELECT n.id, e.vec FROM nodes n JOIN embeddings e ON e.content_hash = n.content_hash AND e.model = ?2
             WHERE n.session_id = ?1 AND n.status != 'DroppedByAgent' ORDER BY n.rowid",
        )
        .bind(session_id)
        .bind(model)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .filter_map(|r| Some(NodeVector { node_id: r.get("id"), vector: from_bytes(&r.get::<Vec<u8>, _>("vec"))? }))
            .collect())
    }

    /// Replace the session's similarity edges with `pairs` (`from`, `to`, cosine).
    pub async fn replace_similar_edges(&self, session_id: &str, pairs: &[(String, String, f32)]) -> Result<()> {
        let _guard = self.write.lock().await;
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "DELETE FROM edges WHERE kind = 'Similar' AND from_id IN (SELECT id FROM nodes WHERE session_id = ?)",
        )
        .bind(session_id)
        .execute(&mut *tx)
        .await?;
        for (a, b, w) in pairs {
            sqlx::query("INSERT OR IGNORE INTO edges (from_id, to_id, kind, weight) VALUES (?, ?, 'Similar', ?)")
                .bind(a)
                .bind(b)
                .bind(*w as f64)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
