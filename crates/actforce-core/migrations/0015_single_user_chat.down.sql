-- Restore the pre-single-user schema shape so earlier migrations can still be
-- rolled back. Old chat data is not restorable; conversations/messages are
-- recreated empty and project ownership falls back to a synthetic local owner.

DROP INDEX IF EXISTS ix_projects_updated;
DROP INDEX IF EXISTS ux_projects_default;
DROP INDEX IF EXISTS ux_projects_root_dir;

ALTER TABLE projects RENAME TO projects_single;

CREATE TABLE projects (
    id                TEXT PRIMARY KEY,
    owner_identity_id TEXT NOT NULL,
    name              TEXT NOT NULL,
    root_dir          TEXT NOT NULL,
    is_default        INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    created_at        DATETIME NOT NULL,
    updated_at        DATETIME NOT NULL
);

INSERT INTO projects
    (id, owner_identity_id, name, root_dir, is_default, created_at, updated_at)
SELECT id, 'local', name, root_dir, is_default, created_at, updated_at
FROM projects_single;

DROP TABLE projects_single;

CREATE UNIQUE INDEX IF NOT EXISTS ux_projects_owner_root
    ON projects(owner_identity_id, root_dir);
CREATE UNIQUE INDEX IF NOT EXISTS ux_projects_default
    ON projects(owner_identity_id) WHERE is_default = 1;
CREATE INDEX IF NOT EXISTS ix_projects_owner
    ON projects(owner_identity_id, is_default DESC, updated_at DESC);

CREATE TABLE IF NOT EXISTS conversations (
    id                TEXT PRIMARY KEY,
    title             TEXT,
    owner_identity_id TEXT NOT NULL,
    agent_backend     TEXT,
    llm_model_id      TEXT REFERENCES llm_models(id) ON DELETE SET NULL,
    project_id        TEXT REFERENCES projects(id) ON DELETE SET NULL,
    cwd               TEXT,
    created_at        DATETIME DEFAULT CURRENT_TIMESTAMP,
    updated_at        DATETIME DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS ix_conversations_id ON conversations(id);
CREATE INDEX IF NOT EXISTS ix_conversations_owner_identity_id ON conversations(owner_identity_id);
CREATE INDEX IF NOT EXISTS ix_conversations_agent_backend ON conversations(agent_backend);
CREATE INDEX IF NOT EXISTS ix_conversations_llm_model_id ON conversations(llm_model_id);
CREATE INDEX IF NOT EXISTS ix_conversations_project ON conversations(project_id, updated_at);
CREATE INDEX IF NOT EXISTS ix_conversations_cwd ON conversations(cwd);

CREATE TABLE IF NOT EXISTS messages (
    id TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    content_json TEXT,
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
    updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS ix_messages_id ON messages(id);
CREATE INDEX IF NOT EXISTS ix_messages_conversation_id ON messages(conversation_id);
