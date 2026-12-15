-- Support inboxes: an inbox is a `channels` row with `kind = 'support'`; its
-- settings live in `channels.settings` (validated by `kinds::SupportSettings`).
-- A ticket is a `threads` row under the inbox; messages stay in
-- `channel_messages` (thread_id points at the ticket).
--
-- `connectors`, `external_contacts` and `outbox` are generic external-channel
-- infrastructure: they are shared by any future provider (email, web widget,
-- feishu, wecom, taobao, ...) and are deliberately not `support_`-prefixed.
--
-- This migration does not rebuild `channels`, `threads` or `channel_messages`;
-- it only adds one nullable column to `channel_messages`.

-- Provider message id, used for inbound dedupe and reply threading
-- (In-Reply-To / References lookups). NULL for internal messages.
ALTER TABLE channel_messages ADD COLUMN external_id TEXT;
CREATE UNIQUE INDEX IF NOT EXISTS ux_channel_messages_external
    ON channel_messages(channel_id, external_id) WHERE external_id IS NOT NULL;

-- An external account connection (one mailbox, one bot, ...) bound to a channel.
CREATE TABLE IF NOT EXISTS connectors (
    id                    TEXT PRIMARY KEY,
    channel_id            TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    provider              TEXT NOT NULL,                  -- email | web_widget | feishu | wecom_kf
    account_key           TEXT,                           -- email:foo@bar.com (unique per provider)
    display_name          TEXT NOT NULL DEFAULT '',
    enabled               INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    config                TEXT NOT NULL DEFAULT '{}',     -- imap/smtp hosts, from_address, uid cursor, ...
    secrets               TEXT NOT NULL DEFAULT '{}',     -- AEAD-encrypted JSON
    status                TEXT NOT NULL DEFAULT 'pending'
                          CHECK (status IN ('pending', 'healthy', 'error', 'disabled')),
    last_inbound_at       DATETIME,
    last_outbound_at      DATETIME,
    last_error            TEXT,
    consecutive_failures  INTEGER NOT NULL DEFAULT 0,
    created_at            DATETIME NOT NULL,
    updated_at            DATETIME NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_connectors_channel
    ON connectors(channel_id, provider);
-- One account (mailbox) can only be bound once, otherwise two connectors would
-- poll the same mailbox and ingest every message twice.
CREATE UNIQUE INDEX IF NOT EXISTS ux_connectors_account
    ON connectors(provider, account_key) WHERE account_key IS NOT NULL;

-- External people (customers, visitors). They never get a `user_identities` row.
CREATE TABLE IF NOT EXISTS external_contacts (
    id                TEXT PRIMARY KEY,
    channel_id        TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    external_key      TEXT NOT NULL,                      -- email:foo@bar.com
    display_name      TEXT NOT NULL DEFAULT '',
    avatar_url        TEXT,
    email             TEXT,
    reply_to          TEXT,
    attributes        TEXT NOT NULL DEFAULT '{}',
    blocked           INTEGER NOT NULL DEFAULT 0 CHECK (blocked IN (0, 1)),
    first_seen_at     DATETIME NOT NULL,
    last_seen_at      DATETIME NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_external_contacts_key
    ON external_contacts(channel_id, external_key);

-- Ticket attributes, 1:1 with a thread. Open = `closed_at IS NULL`.
CREATE TABLE IF NOT EXISTS support_cases (
    thread_id         TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    channel_id        TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    connector_id      TEXT REFERENCES connectors(id) ON DELETE SET NULL,
    contact_id        TEXT NOT NULL REFERENCES external_contacts(id) ON DELETE CASCADE,
    subject           TEXT,
    last_activity_at  DATETIME NOT NULL,
    closed_at         DATETIME,
    close_reason      TEXT,                               -- inactive | manual
    created_at        DATETIME NOT NULL,
    updated_at        DATETIME NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_support_cases_channel
    ON support_cases(channel_id, last_activity_at DESC);
CREATE INDEX IF NOT EXISTS ix_support_cases_contact
    ON support_cases(channel_id, contact_id, last_activity_at DESC);
-- One open ticket per contact per inbox: the invariant behind "same address,
-- same thread" (a new mail over the silence window closes the old ticket first).
CREATE UNIQUE INDEX IF NOT EXISTS ux_support_cases_open_contact
    ON support_cases(channel_id, contact_id) WHERE closed_at IS NULL;

-- Outbound delivery queue: "has this reply been sent to the customer yet?".
-- One row per message that must leave through a connector.
CREATE TABLE IF NOT EXISTS outbox (
    message_id        TEXT PRIMARY KEY REFERENCES channel_messages(id) ON DELETE CASCADE,
    connector_id      TEXT NOT NULL REFERENCES connectors(id) ON DELETE CASCADE,
    thread_id         TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    state             TEXT NOT NULL DEFAULT 'pending'
                      CHECK (state IN ('pending', 'sending', 'sent', 'failed', 'dead')),
    attempts          INTEGER NOT NULL DEFAULT 0,
    next_attempt_at   DATETIME,
    locked_at         DATETIME,                            -- claimed when state = 'sending'
    last_error        TEXT,
    sent_at           DATETIME,
    created_at        DATETIME NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_outbox_due
    ON outbox(state, next_attempt_at);
