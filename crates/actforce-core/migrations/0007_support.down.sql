DROP TABLE IF EXISTS outbox;
DROP TABLE IF EXISTS support_cases;
DROP INDEX IF EXISTS ux_external_contacts_key;
DROP TABLE IF EXISTS external_contacts;
DROP INDEX IF EXISTS ux_connectors_account;
DROP INDEX IF EXISTS ix_connectors_channel;
DROP TABLE IF EXISTS connectors;
DROP INDEX IF EXISTS ux_channel_messages_external;
ALTER TABLE channel_messages DROP COLUMN external_id;
