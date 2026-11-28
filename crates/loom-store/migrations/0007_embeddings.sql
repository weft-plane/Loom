-- Embeddings of node text, cached by content hash and embedding model so the same text is only
-- embedded once, across sessions.
CREATE TABLE embeddings (
  content_hash BLOB NOT NULL,
  model TEXT NOT NULL,
  dim INTEGER NOT NULL,
  vec BLOB NOT NULL,           -- little-endian f32s
  PRIMARY KEY (content_hash, model)
);
