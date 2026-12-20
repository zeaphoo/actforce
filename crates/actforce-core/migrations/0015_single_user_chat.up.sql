-- Single-user local model: chat transcripts now live in v3 JSONL session files,
-- so the SQLite conversations/messages tables are removed without data
-- backfill. Projects become a single-user table (no owner_identity_id) with a
-- globally unique root_dir and at most one global default project.

DROP INDEX IF EXISTS ix_messages_id;
DROP INDEX IF EXISTS ix_messages_conversation_id;
DROP TABLE IF EXISTS messages;

DROP INDEX IF EXISTS ix_conversations_id;
DROP INDEX IF EXISTS ix_conversations_owner_identity_id;
DROP INDEX IF EXISTS ix_conversations_agent_backend;
DROP INDEX IF EXISTS ix_conversations_llm_model_id;
DROP INDEX IF EXISTS ix_conversations_project;
DROP INDEX IF EXISTS ix_conversations_cwd;
DROP TABLE IF EXISTS conversations;

DROP INDEX IF EXISTS ix_projects_owner;
DROP INDEX IF EXISTS ux_projects_default;
DROP INDEX IF EXISTS ux_projects_owner_root;

ALTER TABLE projects RENAME TO projects_legacy;

CREATE TABLE projects (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    root_dir   TEXT NOT NULL,
    is_default INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    created_at DATETIME NOT NULL,
    updated_at DATETIME NOT NULL
);

-- Collapse any per-owner duplicate roots left from the multi-user model,
-- preferring the default row for that root.
INSERT INTO projects (id, name, root_dir, is_default, created_at, updated_at)
SELECT p.id, p.name, p.root_dir, p.is_default, p.created_at, p.updated_at
FROM projects_legacy p
WHERE p.id = (
    SELECT p2.id
    FROM projects_legacy p2
    WHERE p2.root_dir = p.root_dir
    ORDER BY p2.is_default DESC, p2.created_at ASC, p2.id ASC
    LIMIT 1
);

-- At most one default project globally.
UPDATE projects
SET is_default = 0
WHERE is_default = 1
  AND id <> (
      SELECT id
      FROM projects
      WHERE is_default = 1
      ORDER BY created_at ASC, id ASC
      LIMIT 1
  );

DROP TABLE projects_legacy;

CREATE UNIQUE INDEX IF NOT EXISTS ux_projects_root_dir
    ON projects(root_dir);
CREATE UNIQUE INDEX IF NOT EXISTS ux_projects_default
    ON projects(is_default) WHERE is_default = 1;
CREATE INDEX IF NOT EXISTS ix_projects_updated
    ON projects(is_default DESC, updated_at DESC);
