-- Best-effort rollback: restore `connectors.channel_id` from the earliest
-- binding and drop the split settings columns.
-- no-transaction

PRAGMA foreign_keys = OFF;

ALTER TABLE channels DROP COLUMN appearance;
ALTER TABLE channels DROP COLUMN agent;

ALTER TABLE connectors ADD COLUMN channel_id TEXT;
UPDATE connectors SET channel_id = (
    SELECT cc.channel_id FROM channel_connectors cc
    WHERE cc.connector_id = connectors.id
    ORDER BY cc.created_at ASC LIMIT 1
);

DROP TABLE channel_connectors;
DROP INDEX IF EXISTS ix_connectors_provider;
CREATE INDEX IF NOT EXISTS ix_connectors_channel
    ON connectors(channel_id, provider);

PRAGMA foreign_keys = ON;
