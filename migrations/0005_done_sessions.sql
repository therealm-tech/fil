-- The session that called `session_start`, to tell once this one is done.
ALTER TABLE sessions ADD COLUMN opened_by TEXT;
ALTER TABLE sessions ADD COLUMN auto_close INTEGER NOT NULL DEFAULT 0;
-- Null while the session has work left.
ALTER TABLE sessions ADD COLUMN report TEXT;
