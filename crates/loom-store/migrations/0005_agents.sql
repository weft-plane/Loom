-- Multi-agent view: a session can be a sub-agent of another session.
ALTER TABLE sessions ADD COLUMN parent_id TEXT;
ALTER TABLE sessions ADD COLUMN agent TEXT;
CREATE INDEX idx_sessions_parent ON sessions(parent_id);
