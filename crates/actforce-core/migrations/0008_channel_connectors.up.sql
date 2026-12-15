-- Connectors become global credentials. A connector is one external account
-- (mailbox, bot, widget); channels bind to it many-to-many through
-- `channel_connectors`, so the same credentials can be reused by several
-- channels. Channel-kind-specific settings are split into three typed columns:
-- `settings` (core), `agent` (agent working principles) and `appearance` (UI
-- copy).
--
-- `connectors` must be rebuilt to drop `channel_id`: the column is part of a
-- foreign key, which SQLite's ALTER TABLE DROP COLUMN refuses, and DROP TABLE
-- with foreign_keys=ON would cascade into `outbox`/`support_cases`. PRAGMA
-- foreign_keys cannot be toggled inside a transaction, hence no-transaction.
-- no-transaction

PRAGMA foreign_keys = OFF;

CREATE TABLE IF NOT EXISTS channel_connectors (
    channel_id   TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    connector_id TEXT NOT NULL REFERENCES connectors(id) ON DELETE CASCADE,
    created_at   DATETIME NOT NULL,
    PRIMARY KEY (channel_id, connector_id)
);

-- Existing 1:1 bindings become bindings in the join table.
INSERT OR IGNORE INTO channel_connectors (channel_id, connector_id, created_at)
    SELECT channel_id, id, created_at FROM connectors;

CREATE TABLE connectors_new (
    id                    TEXT PRIMARY KEY,
    provider              TEXT NOT NULL,
    account_key           TEXT,
    display_name          TEXT NOT NULL DEFAULT '',
    enabled               INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    config                TEXT NOT NULL DEFAULT '{}',
    secrets               TEXT NOT NULL DEFAULT '{}',
    status                TEXT NOT NULL DEFAULT 'pending'
                          CHECK (status IN ('pending', 'healthy', 'error', 'disabled')),
    last_inbound_at       DATETIME,
    last_outbound_at      DATETIME,
    last_error            TEXT,
    consecutive_failures  INTEGER NOT NULL DEFAULT 0,
    created_at            DATETIME NOT NULL,
    updated_at            DATETIME NOT NULL
);

INSERT INTO connectors_new
    (id, provider, account_key, display_name, enabled, config, secrets, status,
     last_inbound_at, last_outbound_at, last_error, consecutive_failures,
     created_at, updated_at)
SELECT id, provider, account_key, display_name, enabled, config, secrets, status,
       last_inbound_at, last_outbound_at, last_error, consecutive_failures,
       created_at, updated_at
FROM connectors;

DROP TABLE connectors;
ALTER TABLE connectors_new RENAME TO connectors;

CREATE INDEX IF NOT EXISTS ix_channel_connectors_channel
    ON channel_connectors(channel_id);
CREATE INDEX IF NOT EXISTS ix_channel_connectors_connector
    ON channel_connectors(connector_id, created_at);
CREATE UNIQUE INDEX IF NOT EXISTS ux_connectors_account
    ON connectors(provider, account_key) WHERE account_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS ix_connectors_provider
    ON connectors(provider, account_key);

ALTER TABLE channels ADD COLUMN agent TEXT;
ALTER TABLE channels ADD COLUMN appearance TEXT;

PRAGMA foreign_keys = ON;
