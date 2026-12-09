-- Rollback for 0004_channels.up.sql
DROP INDEX IF EXISTS ix_channel_events_created;
DROP TABLE IF EXISTS channel_events;

DROP INDEX IF EXISTS ux_channel_messages_client_id;
DROP INDEX IF EXISTS ix_channel_messages_page;
DROP TABLE IF EXISTS channel_messages;

DROP INDEX IF EXISTS ix_channels_position;
DROP TABLE IF EXISTS channels;
