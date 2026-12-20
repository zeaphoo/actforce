use std::sync::OnceLock;
use sqlx::{sqlite::SqlitePoolOptions, Pool, Sqlite};

use crate::config::CONFIG;

/// Database pool type
pub type DbPool = Pool<Sqlite>;

/// Global pool for use in threads where the main pool isn't accessible
static GLOBAL_POOL: OnceLock<DbPool> = OnceLock::new();

pub fn set_global_pool(pool: DbPool) {
    let _ = GLOBAL_POOL.set(pool);
}

pub fn get_global_pool() -> Option<&'static DbPool> {
    GLOBAL_POOL.get()
}

/// Initialize database connection pool
pub async fn init_db() -> anyhow::Result<DbPool> {
    let database_url = CONFIG.database_url();
    tracing::info!("Initializing database: {}", database_url);

    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&CONFIG.db_path)
        .create_if_missing(true)
        .foreign_keys(true)
        .busy_timeout(std::time::Duration::from_secs(5));

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?;

    tracing::info!("Running database migrations...");
    sqlx::migrate!("./migrations").run(&pool).await?;
    tracing::info!("Database initialized successfully");
    Ok(pool)
}

/// Generate a prefixed random ID (matches Python gen_prefix_random_digits_id)
pub fn gen_prefix_random_id(prefix: &str, digits: usize) -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let random_part: String = (0..digits)
        .map(|_| char::from_digit(rng.gen_range(0..10), 10).unwrap())
        .collect();
    format!("{prefix}{random_part}")
}

/// Generate a prefixed time-based random ID
pub fn gen_prefix_time_random_id(prefix: &str, digits: usize) -> String {
    use chrono::Local;
    use rand::Rng;
    let time_part = Local::now().format("%Y%m%d%H%M%S").to_string();
    let mut rng = rand::thread_rng();
    let random_part: String = (0..digits)
        .map(|_| char::from_digit(rng.gen_range(0..10), 10).unwrap())
        .collect();
    format!("{prefix}{time_part}{random_part}")
}

/// Default enabled model row id, if any.
pub async fn default_llm_model_id(pool: &DbPool) -> anyhow::Result<Option<String>> {
    let row: Option<(String,)> = sqlx::query_as(
        r#"
        SELECT m.id
        FROM llm_models m
        JOIN llm_providers p ON p.id = m.provider_id
        WHERE m.is_default = 1 AND m.is_enabled = 1 AND p.is_enabled = 1
        LIMIT 1
        "#,
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id,)| id))
}

#[cfg(test)]
mod migration_tests {
    use super::*;

    async fn migrated_pool() -> DbPool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .expect("migrations run");
        pool
    }

    #[tokio::test]
    async fn single_user_migration_drops_legacy_chat_tables() {
        let pool = migrated_pool().await;
        let tables: Vec<(String,)> = sqlx::query_as(
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             AND name IN ('conversations', 'messages')",
        )
        .fetch_all(&pool)
        .await
        .expect("query tables");
        assert!(tables.is_empty());

        let project_columns: Vec<(String,)> =
            sqlx::query_as("SELECT name FROM pragma_table_info('projects')")
                .fetch_all(&pool)
                .await
                .expect("query columns");
        let columns: Vec<&str> = project_columns.iter().map(|(name,)| name.as_str()).collect();
        assert!(!columns.contains(&"owner_identity_id"));
        assert!(columns.contains(&"root_dir"));
    }
}
