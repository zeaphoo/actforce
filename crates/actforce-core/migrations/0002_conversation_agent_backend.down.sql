DROP INDEX IF EXISTS ix_conversations_agent_backend;
ALTER TABLE conversations DROP COLUMN agent_backend;
