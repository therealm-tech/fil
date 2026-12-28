ALTER TABLE sessions ADD COLUMN agent TEXT NOT NULL DEFAULT 'claude_code'
CHECK (agent IN ('claude_code', 'pi'));
