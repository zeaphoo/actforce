-- Per-channel display icon. Stores a stable preset id from channels::icons;
-- the frontend maps ids to the shared Lucide icon set. NULL means "use the
-- default icon for the channel kind".
ALTER TABLE channels ADD COLUMN icon TEXT;
