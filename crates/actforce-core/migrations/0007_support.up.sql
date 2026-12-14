-- Support channels: an inbox is a `channels` row (`kind = 'support'`), a ticket
-- is a `threads` row under it, and messages stay in `channel_messages`.
--
-- This migration only adds support-specific side tables. It does not touch
-- `channels`, `threads` or `channel_messages`.

CREATE TABLE IF NOT EXISTS support_inboxes (
    channel_id        TEXT PRIMARY KEY REFERENCES channels(id) ON DELETE CASCADE,
    public_key        TEXT NOT NULL UNIQUE,
    auto_reply        TEXT NOT NULL DEFAULT 'faq_only',   -- off | faq_only | all
    greeting          TEXT,
    offline_message   TEXT,
    business_hours    TEXT NOT NULL DEFAULT '{}',
    default_locale    TEXT NOT NULL DEFAULT 'zh-CN',
    assignment        TEXT NOT NULL DEFAULT 'manual',     -- manual | round_robin
    faq_threshold     REAL NOT NULL DEFAULT 0.35,
    created_at        DATETIME NOT NULL,
    updated_at        DATETIME NOT NULL
);

CREATE TABLE IF NOT EXISTS support_agents (
    inbox_channel_id  TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    identity_id       TEXT NOT NULL,
    role              TEXT NOT NULL DEFAULT 'agent',      -- agent | viewer
    created_at        DATETIME NOT NULL,
    PRIMARY KEY (inbox_channel_id, identity_id)
);

CREATE TABLE IF NOT EXISTS support_connectors (
    id                    TEXT PRIMARY KEY,
    inbox_channel_id      TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    provider              TEXT NOT NULL,                  -- email | web_widget | feishu | wecom_kf
    display_name          TEXT NOT NULL DEFAULT '',
    enabled               INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    config                TEXT NOT NULL DEFAULT '{}',
    secrets               TEXT NOT NULL DEFAULT '{}',     -- AEAD-encrypted JSON
    allowed_origins       TEXT NOT NULL DEFAULT '[]',
    status                TEXT NOT NULL DEFAULT 'pending',-- pending|healthy|error|disabled
    last_inbound_at       DATETIME,
    last_outbound_at      DATETIME,
    last_error            TEXT,
    consecutive_failures  INTEGER NOT NULL DEFAULT 0,
    created_at            DATETIME NOT NULL,
    updated_at            DATETIME NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_support_connectors_inbox
    ON support_connectors(inbox_channel_id, provider);

CREATE TABLE IF NOT EXISTS support_contacts (
    id                TEXT PRIMARY KEY,
    inbox_channel_id  TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    external_key      TEXT NOT NULL,                      -- email:foo@bar / widget:<uuid>
    display_name      TEXT NOT NULL DEFAULT '',
    avatar_url        TEXT,
    email             TEXT,
    phone             TEXT,
    locale            TEXT,
    attributes        TEXT NOT NULL DEFAULT '{}',
    blocked           INTEGER NOT NULL DEFAULT 0 CHECK (blocked IN (0, 1)),
    first_seen_at     DATETIME NOT NULL,
    last_seen_at      DATETIME NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_support_contacts_key
    ON support_contacts(inbox_channel_id, external_key);

CREATE TABLE IF NOT EXISTS support_cases (
    thread_id              TEXT PRIMARY KEY REFERENCES threads(id) ON DELETE CASCADE,
    inbox_channel_id       TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    connector_id           TEXT REFERENCES support_connectors(id) ON DELETE SET NULL,
    contact_id             TEXT NOT NULL REFERENCES support_contacts(id) ON DELETE CASCADE,
    external_thread_key    TEXT,
    subject                TEXT,
    status                 TEXT NOT NULL DEFAULT 'open',   -- open|pending|resolved|closed
    priority               TEXT NOT NULL DEFAULT 'normal', -- low|normal|high|urgent
    assignee_identity_id   TEXT,
    tags                   TEXT NOT NULL DEFAULT '[]',
    mode                   TEXT NOT NULL DEFAULT 'ai',     -- ai|draft|human
    last_inbound_message_id TEXT,
    first_response_at      DATETIME,
    resolved_at            DATETIME,
    closed_at              DATETIME,
    created_at             DATETIME NOT NULL,
    updated_at             DATETIME NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_support_cases_inbox
    ON support_cases(inbox_channel_id, status, updated_at DESC);
CREATE INDEX IF NOT EXISTS ix_support_cases_assignee
    ON support_cases(assignee_identity_id, status);
CREATE UNIQUE INDEX IF NOT EXISTS ux_support_cases_thread
    ON support_cases(connector_id, external_thread_key)
    WHERE external_thread_key IS NOT NULL;

CREATE TABLE IF NOT EXISTS support_external_refs (
    id            TEXT PRIMARY KEY,
    connector_id  TEXT NOT NULL REFERENCES support_connectors(id) ON DELETE CASCADE,
    ref_kind      TEXT NOT NULL,      -- message | thread | contact
    external_id   TEXT NOT NULL,
    thread_id     TEXT,
    message_id    TEXT,
    contact_id    TEXT,
    created_at    DATETIME NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_support_refs
    ON support_external_refs(connector_id, ref_kind, external_id);

CREATE TABLE IF NOT EXISTS support_outbox (
    id               TEXT PRIMARY KEY,
    connector_id     TEXT NOT NULL REFERENCES support_connectors(id) ON DELETE CASCADE,
    thread_id        TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    message_id       TEXT NOT NULL REFERENCES channel_messages(id) ON DELETE CASCADE,
    idempotency_key  TEXT NOT NULL,
    payload          TEXT NOT NULL DEFAULT '{}',
    state            TEXT NOT NULL DEFAULT 'pending',   -- pending|sending|sent|failed|dead
    attempts         INTEGER NOT NULL DEFAULT 0,
    next_attempt_at  DATETIME NOT NULL,
    locked_at        DATETIME,
    last_error       TEXT,
    created_at       DATETIME NOT NULL,
    sent_at          DATETIME
);
CREATE UNIQUE INDEX IF NOT EXISTS ux_support_outbox_msg
    ON support_outbox(connector_id, message_id);
-- One in-flight delivery per ticket keeps replies ordered.
CREATE UNIQUE INDEX IF NOT EXISTS ux_support_outbox_inflight
    ON support_outbox(thread_id) WHERE state = 'sending';
CREATE INDEX IF NOT EXISTS ix_support_outbox_due
    ON support_outbox(state, next_attempt_at);

CREATE TABLE IF NOT EXISTS support_faq (
    id                TEXT PRIMARY KEY,
    inbox_channel_id  TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    question          TEXT NOT NULL,
    answer            TEXT NOT NULL,
    tags              TEXT NOT NULL DEFAULT '[]',
    locale            TEXT,
    enabled           INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    hit_count         INTEGER NOT NULL DEFAULT 0,
    created_at        DATETIME NOT NULL,
    updated_at        DATETIME NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS support_faq_fts USING fts5(
    faq_id UNINDEXED, tokens, tokenize = 'unicode61'
);

CREATE TABLE IF NOT EXISTS support_widget_sessions (
    id            TEXT PRIMARY KEY,
    connector_id  TEXT NOT NULL REFERENCES support_connectors(id) ON DELETE CASCADE,
    contact_id    TEXT NOT NULL REFERENCES support_contacts(id) ON DELETE CASCADE,
    thread_id     TEXT,
    token_hash    TEXT NOT NULL,
    origin        TEXT,
    ip_hash       TEXT,
    user_agent    TEXT,
    created_at    DATETIME NOT NULL,
    last_seen_at  DATETIME NOT NULL,
    expires_at    DATETIME NOT NULL,
    revoked_at    DATETIME
);
CREATE INDEX IF NOT EXISTS ix_support_sessions_expiry
    ON support_widget_sessions(expires_at);
