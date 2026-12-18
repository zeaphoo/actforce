-- Optional preset color for a channel's icon. NULL means the default neutral
-- foreground. Values are validated against channels::icons::ICON_COLOR_IDS.
ALTER TABLE channels ADD COLUMN icon_color TEXT;
