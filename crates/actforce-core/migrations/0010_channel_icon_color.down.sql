-- Rollback for 0010_channel_icon_color.up.sql
ALTER TABLE channels DROP COLUMN icon_color;
