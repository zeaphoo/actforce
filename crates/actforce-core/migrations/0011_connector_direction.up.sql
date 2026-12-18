-- Split email connectors into inbound (IMAP receive) and outbound (SMTP send).
-- Existing combined connectors keep `both`; new connectors store `inbound` or
-- `outbound`. The account uniqueness key includes direction so the same
-- mailbox address can be configured once as a receiver and once as a sender.
ALTER TABLE connectors ADD COLUMN direction TEXT NOT NULL DEFAULT 'both'
    CHECK (direction IN ('inbound', 'outbound', 'both'));

DROP INDEX IF EXISTS ux_connectors_account;
CREATE UNIQUE INDEX IF NOT EXISTS ux_connectors_account
    ON connectors(provider, direction, account_key) WHERE account_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS ix_connectors_direction
    ON connectors(direction, enabled);
