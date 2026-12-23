DROP TABLE IF EXISTS llm_provider_refresh;
DROP TABLE IF EXISTS llm_provider_oauth;

ALTER TABLE llm_models DROP COLUMN metadata_overrides_json;
ALTER TABLE llm_providers DROP COLUMN auth_version;
ALTER TABLE llm_providers DROP COLUMN auth_type;
