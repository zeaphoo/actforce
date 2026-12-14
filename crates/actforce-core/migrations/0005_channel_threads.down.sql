-- Rollback for 0005_channel_threads.up.sql
--
-- Thread structure is dropped (messages are kept): the old schema has no thread
-- dimension, so `root_id` goes back to being NULL for every message.
--
-- Order matters. `channel_messages.thread_id` has ON DELETE CASCADE, so the
-- table must be rebuilt (dropping that foreign key) *before* `threads` is
-- dropped; otherwise SQLite's implicit DELETE on DROP TABLE would cascade and
-- delete every thread message.

CREATE TABLE channel_messages_old (
    id            TEXT PRIMARY KEY,
    channel_id    TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    sort_key      INTEGER NOT NULL,
    client_msg_id TEXT,
    sender_id     TEXT NOT NULL,
    sender_kind   TEXT NOT NULL DEFAULT 'user'
                  CHECK (sender_kind IN ('user', 'agent', 'system')),
    sender_name   TEXT NOT NULL DEFAULT '',
    content       TEXT NOT NULL DEFAULT '',
    embeds        TEXT NOT NULL DEFAULT '[]',
    attachments   TEXT NOT NULL DEFAULT '[]',
    mentions      TEXT NOT NULL DEFAULT '[]',
    pinned        INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    message_type  INTEGER NOT NULL DEFAULT 0,
    reference_id  TEXT,
    root_id       TEXT,
    edited_at     DATETIME,
    created_at    DATETIME NOT NULL
);

INSERT INTO channel_messages_old
    (id, channel_id, sort_key, client_msg_id, sender_id, sender_kind, sender_name,
     content, embeds, attachments, mentions, pinned, message_type, reference_id,
     root_id, edited_at, created_at)
SELECT
    id, channel_id, sort_key, client_msg_id, sender_id, sender_kind, sender_name,
    content, embeds, attachments, mentions, pinned, message_type, reference_id,
    NULL, edited_at, created_at
FROM channel_messages;

DROP TABLE channel_messages;
ALTER TABLE channel_messages_old RENAME TO channel_messages;

CREATE INDEX IF NOT EXISTS ix_channel_messages_page
    ON channel_messages(channel_id, sort_key, id);

CREATE UNIQUE INDEX IF NOT EXISTS ux_channel_messages_client_id
    ON channel_messages(channel_id, sender_id, client_msg_id)
    WHERE client_msg_id IS NOT NULL;

DROP TABLE IF EXISTS thread_members;

DROP INDEX IF EXISTS ux_threads_root;
DROP INDEX IF EXISTS ix_threads_channel;
DROP TABLE IF EXISTS threads;

ALTER TABLE channels DROP COLUMN settings;

UPDATE channels SET kind = 'text' WHERE kind = 'chat';
