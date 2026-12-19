DROP INDEX IF EXISTS ix_conversations_project;
ALTER TABLE conversations DROP COLUMN project_id;
DROP INDEX IF EXISTS ix_projects_owner;
DROP INDEX IF EXISTS ux_projects_default;
DROP INDEX IF EXISTS ux_projects_owner_root;
DROP TABLE IF EXISTS projects;
