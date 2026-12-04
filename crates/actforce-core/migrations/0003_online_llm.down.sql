DROP INDEX IF EXISTS ix_conversations_llm_model_id;
ALTER TABLE conversations DROP COLUMN llm_model_id;

DROP INDEX IF EXISTS ix_llm_models_enabled;
DROP INDEX IF EXISTS ix_llm_models_provider;
DROP INDEX IF EXISTS ux_llm_models_default;
DROP TABLE IF EXISTS llm_models;

DROP INDEX IF EXISTS ux_llm_providers_name;
DROP TABLE IF EXISTS llm_providers;
