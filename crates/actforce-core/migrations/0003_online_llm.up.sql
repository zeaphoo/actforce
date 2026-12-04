-- Online LLM providers and models.
--
-- LangPower / local inference is intentionally out of scope: these tables only
-- describe remote, OpenAI-compatible / OpenAI Responses / Anthropic services.

CREATE TABLE IF NOT EXISTS llm_providers (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    api           TEXT NOT NULL DEFAULT 'openai-completions',
    base_url      TEXT NOT NULL,
    api_key       TEXT,
    headers_json  TEXT NOT NULL DEFAULT '{}',
    compat_json   TEXT NOT NULL DEFAULT '{}',
    is_enabled    INTEGER NOT NULL DEFAULT 1 CHECK (is_enabled IN (0, 1)),
    sort_order    INTEGER NOT NULL DEFAULT 0,
    created_by    TEXT,
    updated_by    TEXT,
    created_at    DATETIME DEFAULT CURRENT_TIMESTAMP,
    updated_at    DATETIME DEFAULT CURRENT_TIMESTAMP
);

CREATE UNIQUE INDEX IF NOT EXISTS ux_llm_providers_name
    ON llm_providers(name COLLATE NOCASE);

CREATE TABLE IF NOT EXISTS llm_models (
    id                      TEXT PRIMARY KEY,
    provider_id             TEXT NOT NULL REFERENCES llm_providers(id) ON DELETE CASCADE,
    model_id                TEXT NOT NULL,
    name                    TEXT,
    api                     TEXT,
    base_url                TEXT,
    reasoning               INTEGER NOT NULL DEFAULT 0 CHECK (reasoning IN (0, 1)),
    input_json              TEXT NOT NULL DEFAULT '["text"]',
    input_limits_json       TEXT,
    context_window          INTEGER,
    max_tokens              INTEGER,
    cost_input              REAL CHECK (cost_input IS NULL OR cost_input >= 0),
    cost_output             REAL CHECK (cost_output IS NULL OR cost_output >= 0),
    cost_cache_read         REAL CHECK (cost_cache_read IS NULL OR cost_cache_read >= 0),
    cost_cache_write        REAL CHECK (cost_cache_write IS NULL OR cost_cache_write >= 0),
    cost_tiers_json         TEXT,
    headers_json            TEXT,
    compat_json             TEXT,
    thinking_level_map_json TEXT,
    is_enabled              INTEGER NOT NULL DEFAULT 1 CHECK (is_enabled IN (0, 1)),
    is_default              INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    sort_order              INTEGER NOT NULL DEFAULT 0,
    created_by              TEXT,
    updated_by              TEXT,
    created_at              DATETIME DEFAULT CURRENT_TIMESTAMP,
    updated_at              DATETIME DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (provider_id, model_id)
);

CREATE UNIQUE INDEX IF NOT EXISTS ux_llm_models_default
    ON llm_models(is_default) WHERE is_default = 1;

CREATE INDEX IF NOT EXISTS ix_llm_models_provider
    ON llm_models(provider_id, sort_order);

CREATE INDEX IF NOT EXISTS ix_llm_models_enabled
    ON llm_models(is_enabled);

ALTER TABLE conversations
    ADD COLUMN llm_model_id TEXT REFERENCES llm_models(id) ON DELETE SET NULL;

CREATE INDEX IF NOT EXISTS ix_conversations_llm_model_id
    ON conversations(llm_model_id);
