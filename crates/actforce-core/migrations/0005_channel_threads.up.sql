-- Channel threads: conversations inside a channel, plus per-kind settings.
--
-- Three things happen here, all in one migration because they share the same
-- table rebuild:
--
--   1. `channels.settings` carries type-specific settings as JSON (validated in
--      Rust per kind; see channels/kinds.rs).
--   2. `kind = 'text'` is renamed to `'chat'`: a channel does not decide the
--      content type, the message does (`chat` channels accept images, video,
--      files and embeds exactly like text).
--   3. `channel_messages.root_id` (a dead column that was always NULL) becomes
--      `thread_id` with a foreign key, and the `sender_kind` CHECK is dropped.
--
-- Why the rebuild: SQLite cannot add a column with a foreign key, and cannot
-- alter a CHECK constraint, without rebuilding the table. Doing both in one
-- rebuild also saves `add-support-channels` from rebuilding a second time just
-- to add the `contact` sender kind.
--
-- `threads.root_message_id` deliberately has no foreign key: it would create a
-- cycle (messages -> threads -> messages) and the column is optional anyway
-- (forum posts and support tickets are created before their first message).
-- The same-channel check is done in Rust.

ALTER TABLE channels ADD COLUMN settings TEXT NOT NULL DEFAULT '{}';

-- `channels.kind` keeps its `DEFAULT 'text'` (SQLite cannot alter a default
-- without rebuilding the table, and rebuilding `channels` would cascade-delete
-- its children). Every insert binds `kind` explicitly from the Rust enum, and
-- `ChannelKind::parse` maps the legacy `text` value to `chat`, so the default is
-- never observed in practice.
UPDATE channels SET kind = 'chat' WHERE kind = 'text';

CREATE TABLE IF NOT EXISTS threads (
    id                    TEXT PRIMARY KEY,
    channel_id            TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    root_message_id       TEXT,
    owner_identity_id     TEXT NOT NULL,
    name                  TEXT,
    is_private            INTEGER NOT NULL DEFAULT 0 CHECK (is_private IN (0, 1)),
    archived              INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
    locked                INTEGER NOT NULL DEFAULT 0 CHECK (locked IN (0, 1)),
    auto_archive_duration INTEGER NOT NULL DEFAULT 1440,
    settings              TEXT NOT NULL DEFAULT '{}',
    last_message_id       TEXT,
    message_count         INTEGER NOT NULL DEFAULT 0,
    created_at            DATETIME NOT NULL,
    updated_at            DATETIME NOT NULL,
    archived_at           DATETIME
);

-- List path: WHERE channel_id = ? AND archived = 0 ORDER BY updated_at DESC.
CREATE INDEX IF NOT EXISTS ix_threads_channel
    ON threads(channel_id, archived, updated_at DESC);

-- A message can open at most one thread.
CREATE UNIQUE INDEX IF NOT EXISTS ux_threads_root
    ON threads(root_message_id) WHERE root_message_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS thread_members (
    thread_id   TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    identity_id TEXT NOT NULL,
    joined_at   DATETIME NOT NULL,
    PRIMARY KEY (thread_id, identity_id)
);

CREATE TABLE channel_messages_new (
    id            TEXT PRIMARY KEY,
    channel_id    TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    -- NULL = channel main timeline, otherwise the thread this message belongs to.
    thread_id     TEXT REFERENCES threads(id) ON DELETE CASCADE,
    sort_key      INTEGER NOT NULL,
    client_msg_id TEXT,
    sender_id     TEXT NOT NULL,
    -- No CHECK: sender kinds are validated by the Rust enum. SQLite cannot alter
    -- a CHECK without rebuilding, and new kinds (e.g. `contact`) are expected.
    sender_kind   TEXT NOT NULL DEFAULT 'user',
    sender_name   TEXT NOT NULL DEFAULT '',
    content       TEXT NOT NULL DEFAULT '',
    embeds        TEXT NOT NULL DEFAULT '[]',
    attachments   TEXT NOT NULL DEFAULT '[]',
    mentions      TEXT NOT NULL DEFAULT '[]',
    pinned        INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    message_type  INTEGER NOT NULL DEFAULT 0,
    reference_id  TEXT,
    edited_at     DATETIME,
    created_at    DATETIME NOT NULL
);

INSERT INTO channel_messages_new
    (id, channel_id, thread_id, sort_key, client_msg_id, sender_id, sender_kind,
     sender_name, content, embeds, attachments, mentions, pinned, message_type,
     reference_id, edited_at, created_at)
SELECT
    id, channel_id, NULL, sort_key, client_msg_id, sender_id, sender_kind,
    sender_name, content, embeds, attachments, mentions, pinned, message_type,
    reference_id, edited_at, created_at
FROM channel_messages;

DROP TABLE channel_messages;
ALTER TABLE channel_messages_new RENAME TO channel_messages;

-- Main timeline: excludes thread messages so forum/support views stay clean.
CREATE INDEX IF NOT EXISTS ix_channel_messages_page
    ON channel_messages(channel_id, sort_key, id) WHERE thread_id IS NULL;

-- Thread pagination: cursor is validated against this index.
CREATE INDEX IF NOT EXISTS ix_channel_messages_thread
    ON channel_messages(thread_id, sort_key, id) WHERE thread_id IS NOT NULL;

-- Unchanged semantics: thread messages share channel_id, so the same
-- client_msg_id still maps to one message per channel.
CREATE UNIQUE INDEX IF NOT EXISTS ux_channel_messages_client_id
    ON channel_messages(channel_id, sender_id, client_msg_id)
    WHERE client_msg_id IS NOT NULL;
