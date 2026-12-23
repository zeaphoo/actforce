-- Personal avatar stored as a compact image data URL on the user row.
ALTER TABLE users ADD COLUMN avatar_url TEXT;
