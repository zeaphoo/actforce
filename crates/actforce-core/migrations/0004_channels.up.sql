-- Team channels: persisted channels, messages and the append-only event log.
--
-- `kind` intentionally has no CHECK constraint. Channel kinds are validated in
-- Rust (ChannelKind::parse) because SQLite cannot alter a CHECK constraint
-- without rebuilding the table, and new kinds are expected over time.

CREATE TABLE IF NOT EXISTS channels (
    id                TEXT PRIMARY KEY,
    kind              TEXT NOT NULL DEFAULT 'text',
    name              TEXT,
    topic             TEXT,
    position          INTEGER NOT NULL DEFAULT 0,
    owner_identity_id TEXT NOT NULL,
    last_message_id   TEXT,
    recipients        TEXT NOT NULL DEFAULT '[]',
    archived          INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
    created_at        DATETIME NOT NULL,
    updated_at        DATETIME NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_channels_position
    ON channels(archived, position, id);

CREATE TABLE IF NOT EXISTS channel_messages (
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

CREATE INDEX IF NOT EXISTS ix_channel_messages_page
    ON channel_messages(channel_id, sort_key, id);

CREATE UNIQUE INDEX IF NOT EXISTS ux_channel_messages_client_id
    ON channel_messages(channel_id, sender_id, client_msg_id)
    WHERE client_msg_id IS NOT NULL;

-- Durable, append-only log for reconnects and cross-channel sync. No foreign
-- key on channel_id: a channel.delete tombstone must survive the channel row.
CREATE TABLE IF NOT EXISTS channel_events (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    type       TEXT NOT NULL,
    channel_id TEXT,
    payload    TEXT NOT NULL,
    created_at DATETIME NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_channel_events_created
    ON channel_events(created_at);
