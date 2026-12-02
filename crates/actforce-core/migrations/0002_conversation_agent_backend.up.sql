-- Per-conversation agent engine.
--
-- NULL means "not recorded" (conversations created before this column); those
-- fall back to the process default at request time.
ALTER TABLE conversations ADD COLUMN agent_backend TEXT;

CREATE INDEX IF NOT EXISTS ix_conversations_agent_backend ON conversations(agent_backend);
