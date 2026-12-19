-- Explicit conversation working directory. Conversation create/update accepts
-- only this directory; project_id is resolved/auto-created from it.
ALTER TABLE conversations ADD COLUMN cwd TEXT;
CREATE INDEX IF NOT EXISTS ix_conversations_cwd
    ON conversations(cwd);
