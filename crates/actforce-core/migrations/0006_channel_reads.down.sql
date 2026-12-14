-- Rollback for 0006_channel_reads.up.sql
DROP INDEX IF EXISTS ix_channel_reads_identity;
DROP TABLE IF EXISTS channel_reads;
