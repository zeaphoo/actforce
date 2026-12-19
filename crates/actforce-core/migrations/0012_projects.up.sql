-- User-private projects. A project's root_dir is a local user file directory
-- that conversations may read and write; it is unrelated to the app data root,
-- QuickPI session storage or chat attachment storage.
CREATE TABLE IF NOT EXISTS projects (
    id                TEXT PRIMARY KEY,
    owner_identity_id TEXT NOT NULL,
    name              TEXT NOT NULL,
    root_dir          TEXT NOT NULL,
    is_default        INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    created_at        DATETIME NOT NULL,
    updated_at        DATETIME NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS ux_projects_owner_root
    ON projects(owner_identity_id, root_dir);
CREATE UNIQUE INDEX IF NOT EXISTS ux_projects_default
    ON projects(owner_identity_id) WHERE is_default = 1;
CREATE INDEX IF NOT EXISTS ix_projects_owner
    ON projects(owner_identity_id, is_default DESC, updated_at DESC);

ALTER TABLE conversations
    ADD COLUMN project_id TEXT REFERENCES projects(id) ON DELETE SET NULL;
CREATE INDEX IF NOT EXISTS ix_conversations_project
    ON conversations(project_id, updated_at);
