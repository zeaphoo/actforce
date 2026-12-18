DROP INDEX IF EXISTS ix_connectors_direction;
DROP INDEX IF EXISTS ux_connectors_account;
CREATE UNIQUE INDEX IF NOT EXISTS ux_connectors_account
    ON connectors(provider, account_key) WHERE account_key IS NOT NULL;
ALTER TABLE connectors DROP COLUMN direction;
