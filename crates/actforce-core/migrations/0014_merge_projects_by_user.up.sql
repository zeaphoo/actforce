-- Projects belong to the user account, not one device identity. Merge project
-- shortcuts that were created under several linked identities for the same
-- user and canonicalize owner_identity_id to the user id when linked
-- (unlinked/test identities keep their own id). Conversations keep their cwd;
-- project_id references are remapped to the surviving project.
-- no-transaction

PRAGMA foreign_keys = OFF;

CREATE TEMP TABLE project_owner_map AS
SELECT
    p.id AS old_id,
    COALESCE(NULLIF(ui.user_id, ''), p.owner_identity_id) AS owner_key,
    p.name AS name,
    p.root_dir AS root_dir,
    p.is_default AS is_default,
    p.created_at AS created_at,
    p.updated_at AS updated_at
FROM projects p
LEFT JOIN user_identities ui ON ui.id = p.owner_identity_id;

CREATE TEMP TABLE project_keep AS
SELECT
    m.old_id AS old_id,
    (
        SELECT m2.old_id
        FROM project_owner_map m2
        WHERE m2.owner_key = m.owner_key AND m2.root_dir = m.root_dir
        ORDER BY m2.is_default DESC, m2.created_at ASC, m2.old_id ASC
        LIMIT 1
    ) AS keep_id
FROM project_owner_map m;

UPDATE conversations
SET project_id = (
    SELECT k.keep_id FROM project_keep k WHERE k.old_id = conversations.project_id
)
WHERE project_id IS NOT NULL;

CREATE TABLE projects_new (
    id                TEXT PRIMARY KEY,
    owner_identity_id TEXT NOT NULL,
    name              TEXT NOT NULL,
    root_dir          TEXT NOT NULL,
    is_default        INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    created_at        DATETIME NOT NULL,
    updated_at        DATETIME NOT NULL
);

INSERT INTO projects_new
    (id, owner_identity_id, name, root_dir, is_default, created_at, updated_at)
SELECT
    m.old_id, m.owner_key, m.name, m.root_dir, m.is_default, m.created_at, m.updated_at
FROM project_owner_map m
JOIN project_keep k ON k.old_id = m.old_id AND k.keep_id = m.old_id;

-- Each canonical owner may keep only one default project.
UPDATE projects_new
SET is_default = 0
WHERE is_default = 1
  AND id <> (
      SELECT p2.id
      FROM projects_new p2
      WHERE p2.owner_identity_id = projects_new.owner_identity_id
        AND p2.is_default = 1
      ORDER BY p2.created_at ASC, p2.id ASC
      LIMIT 1
  );

DROP TABLE projects;
ALTER TABLE projects_new RENAME TO projects;

CREATE UNIQUE INDEX IF NOT EXISTS ux_projects_owner_root
    ON projects(owner_identity_id, root_dir);
CREATE UNIQUE INDEX IF NOT EXISTS ux_projects_default
    ON projects(owner_identity_id) WHERE is_default = 1;
CREATE INDEX IF NOT EXISTS ix_projects_owner
    ON projects(owner_identity_id, is_default DESC, updated_at DESC);

DROP TABLE project_keep;
DROP TABLE project_owner_map;

PRAGMA foreign_keys = ON;
