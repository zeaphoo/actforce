-- Model provider auth modes, encrypted OAuth credentials, refresh state, and
-- field-level metadata overrides for auto-refreshed model rows.

ALTER TABLE llm_providers
    ADD COLUMN auth_type TEXT NOT NULL DEFAULT 'none'
    CHECK (auth_type IN ('none', 'api_key', 'oauth'));
ALTER TABLE llm_providers
    ADD COLUMN auth_version INTEGER NOT NULL DEFAULT 0;

-- Existing API Key providers continue to work without being re-saved.
UPDATE llm_providers
SET auth_type = 'api_key'
WHERE api_key IS NOT NULL AND trim(api_key) <> '';

CREATE TABLE IF NOT EXISTS llm_provider_oauth (
    provider_id           TEXT PRIMARY KEY
                          REFERENCES llm_providers(id) ON DELETE CASCADE,
    credential_ciphertext TEXT NOT NULL,
    expires_at            INTEGER,
    account_label         TEXT,
    status                TEXT NOT NULL DEFAULT 'connected'
                          CHECK (status IN ('connected', 'expired', 'error')),
    last_error            TEXT,
    created_at            DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at            DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS llm_provider_refresh (
    provider_id     TEXT PRIMARY KEY
                    REFERENCES llm_providers(id) ON DELETE CASCADE,
    last_success_at INTEGER,
    last_attempt_at INTEGER,
    failures        INTEGER NOT NULL DEFAULT 0 CHECK (failures >= 0),
    backoff_until   INTEGER,
    last_error      TEXT,
    updated_at      DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);

ALTER TABLE llm_models
    ADD COLUMN metadata_overrides_json TEXT NOT NULL DEFAULT '{}';

-- Conservatively protect existing non-empty metadata from future auto-refresh
-- overwrites. These are the same field names used by the override helpers.
UPDATE llm_models
SET metadata_overrides_json = json_set(metadata_overrides_json, '$.name', json('true'))
WHERE name IS NOT NULL AND trim(name) <> '';

UPDATE llm_models
SET metadata_overrides_json = json_set(metadata_overrides_json, '$.api', json('true'))
WHERE api IS NOT NULL AND trim(api) <> '';

UPDATE llm_models
SET metadata_overrides_json = json_set(metadata_overrides_json, '$.base_url', json('true'))
WHERE base_url IS NOT NULL AND trim(base_url) <> '';

UPDATE llm_models
SET metadata_overrides_json = json_set(metadata_overrides_json, '$.reasoning', json('true'))
WHERE reasoning = 1;

UPDATE llm_models
SET metadata_overrides_json = json_set(metadata_overrides_json, '$.input', json('true'))
WHERE input_json IS NOT NULL
  AND trim(input_json) <> ''
  AND trim(input_json) <> '["text"]';

UPDATE llm_models
SET metadata_overrides_json = json_set(metadata_overrides_json, '$.input_limits', json('true'))
WHERE input_limits_json IS NOT NULL AND trim(input_limits_json) <> '';

UPDATE llm_models
SET metadata_overrides_json = json_set(metadata_overrides_json, '$.context_window', json('true'))
WHERE context_window IS NOT NULL;

UPDATE llm_models
SET metadata_overrides_json = json_set(metadata_overrides_json, '$.max_tokens', json('true'))
WHERE max_tokens IS NOT NULL;

UPDATE llm_models
SET metadata_overrides_json = json_set(metadata_overrides_json, '$.cost', json('true'))
WHERE cost_input IS NOT NULL
   OR cost_output IS NOT NULL
   OR cost_cache_read IS NOT NULL
   OR cost_cache_write IS NOT NULL;

UPDATE llm_models
SET metadata_overrides_json = json_set(metadata_overrides_json, '$.cost_tiers', json('true'))
WHERE cost_tiers_json IS NOT NULL AND trim(cost_tiers_json) <> '';

UPDATE llm_models
SET metadata_overrides_json = json_set(metadata_overrides_json, '$.headers', json('true'))
WHERE headers_json IS NOT NULL
  AND trim(headers_json) <> ''
  AND trim(headers_json) <> '{}';

UPDATE llm_models
SET metadata_overrides_json = json_set(metadata_overrides_json, '$.compat', json('true'))
WHERE compat_json IS NOT NULL
  AND trim(compat_json) <> ''
  AND trim(compat_json) <> '{}';

UPDATE llm_models
SET metadata_overrides_json = json_set(metadata_overrides_json, '$.thinking_level_map', json('true'))
WHERE thinking_level_map_json IS NOT NULL AND trim(thinking_level_map_json) <> '';
