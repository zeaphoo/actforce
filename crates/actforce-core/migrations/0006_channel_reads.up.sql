-- Read cursors for channels and threads.
--
-- Unread counts are derived (messages newer than the cursor), not stored: the
-- message tables already have `(channel_id, sort_key)` / `(thread_id, sort_key)`
-- indexes, so a count is one indexed range scan. That keeps the counter from
-- drifting when messages are deleted or replayed.

CREATE TABLE IF NOT EXISTS channel_reads (
    identity_id   TEXT NOT NULL,
    scope_kind    TEXT NOT NULL CHECK (scope_kind IN ('channel', 'thread')),
    scope_id      TEXT NOT NULL,
    last_sort_key INTEGER NOT NULL DEFAULT 0,
    updated_at    DATETIME NOT NULL,
    PRIMARY KEY (identity_id, scope_kind, scope_id)
);

CREATE INDEX IF NOT EXISTS ix_channel_reads_identity
    ON channel_reads(identity_id);
