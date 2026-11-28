-- Learning the scoring weights from what the user does.
-- One row per (node, kind of choice): doing the same thing to the same node again replaces the row,
-- so repeated clicking cannot outweigh everything else.
CREATE TABLE user_choices (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  node_id TEXT NOT NULL,
  kind TEXT NOT NULL,            -- pin | restore | keep | summarize | drop
  keep INTEGER NOT NULL,         -- 1: the user wanted it kept, 0: reduced
  f_importance REAL NOT NULL,
  f_recency REAL NOT NULL,
  f_refs REAL NOT NULL,
  f_relevance REAL NOT NULL,
  f_superseded REAL NOT NULL,
  created_at INTEGER NOT NULL,
  UNIQUE (node_id, kind)
);
CREATE INDEX idx_user_choices_time ON user_choices(created_at);

-- Small key/value settings (currently: the default scoring weights for sessions that have none).
CREATE TABLE settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
