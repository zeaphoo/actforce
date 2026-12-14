-- Rollback for 0007_support.up.sql
DROP INDEX IF EXISTS ix_support_sessions_expiry;
DROP TABLE IF EXISTS support_widget_sessions;

DROP TABLE IF EXISTS support_faq_fts;
DROP TABLE IF EXISTS support_faq;

DROP INDEX IF EXISTS ix_support_outbox_due;
DROP INDEX IF EXISTS ix_support_outbox_inflight;
DROP INDEX IF EXISTS ix_support_outbox_msg;
DROP TABLE IF EXISTS support_outbox;

DROP INDEX IF EXISTS ux_support_refs;
DROP TABLE IF EXISTS support_external_refs;

DROP INDEX IF EXISTS ux_support_cases_thread;
DROP INDEX IF EXISTS ix_support_cases_assignee;
DROP INDEX IF EXISTS ix_support_cases_inbox;
DROP TABLE IF EXISTS support_cases;

DROP INDEX IF EXISTS ux_support_contacts_key;
DROP TABLE IF EXISTS support_contacts;

DROP INDEX IF EXISTS ix_support_connectors_inbox;
DROP TABLE IF EXISTS support_connectors;

DROP TABLE IF EXISTS support_agents;
DROP TABLE IF EXISTS support_inboxes;
