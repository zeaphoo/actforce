//! Team channels: persisted channels, messages and a durable realtime log.
//!
//! Runs inside the ActForce process against the same SQLite pool as the rest of
//! the product. There is no standalone binary, no Postgres branch and no
//! per-session replay buffer: ordering and recovery live in `channel_events`.

pub mod error;
pub mod hub;
pub mod models;
pub mod routes;
pub mod snowflake;
pub mod store;
pub mod visibility;
pub mod ws;

use std::sync::Arc;
use std::time::Duration;

use axum::routing::get;
use axum::Router;
use tracing::{info, warn};

use crate::channels::hub::{ChannelHub, TypingTracker};
use crate::channels::visibility::{ChannelVisibility, WorkspaceVisible};
use crate::database::DbPool;


/// State shared by the REST handlers and the WebSocket gateway.
#[derive(Clone)]
pub struct ChannelsState {
    pub pool: DbPool,
    pub hub: Arc<ChannelHub>,
    pub typing: Arc<TypingTracker>,
    /// v1 policy is "workspace-wide visible". Every read path goes through this
    /// so adding membership later is an implementation swap, not a migration.
    pub visibility: Arc<dyn ChannelVisibility>,
}

impl ChannelsState {
    pub fn new(pool: DbPool) -> Self {
        Self::with_visibility(pool, Arc::new(WorkspaceVisible))
    }

    pub fn with_visibility(pool: DbPool, visibility: Arc<dyn ChannelVisibility>) -> Self {
        Self {
            pool,
            hub: Arc::new(ChannelHub::new()),
            typing: Arc::new(TypingTracker::default()),
            visibility,
        }
    }
}

/// Mounted at `/api/channels`; the collection lives at `/api/channels/`
/// (trailing slash), matching the rest of the API's nest behaviour.
pub fn router() -> Router<ChannelsState> {
    Router::new()
        .route("/", get(routes::list).post(routes::create))
        .route("/sync", get(routes::sync))
        .route("/ws", get(ws::upgrade))
        .route(
            "/{channel_id}",
            get(routes::get)
                .patch(routes::update)
                .delete(routes::remove),
        )
        .route(
            "/{channel_id}/messages",
            get(routes::list_messages).post(routes::create_message),
        )
        .route(
            "/{channel_id}/messages/{message_id}",
            get(routes::get_message)
                .patch(routes::update_message)
                .delete(routes::remove_message),
        )
}

/// Event retention. Events are the recovery log, so they are kept for a while
/// even though messages are the product data; once pruned, old cursors degrade
/// to `sync_expired` and clients re-bootstrap.
pub fn spawn_retention(pool: DbPool) {
    let days = std::env::var("ACTFORCE_CHANNELS_EVENT_RETENTION_DAYS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(30);

    if days <= 0 {
        info!("Channel event retention disabled (ACTFORCE_CHANNELS_EVENT_RETENTION_DAYS<=0)");
        return;
    }

    info!(days, "Channel event retention enabled");
    tokio::spawn(async move {
        loop {
            match store::prune_events(&pool, days).await {
                Ok(removed) if removed > 0 => {
                    info!(removed, days, "Pruned channel events");
                }
                Ok(_) => {}
                Err(error) => {
                    warn!(error = %error, "Failed to prune channel events");
                }
            }
            tokio::time::sleep(Duration::from_secs(24 * 60 * 60)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use sqlx::sqlite::SqlitePoolOptions;

    #[tokio::test]
    async fn migration_rolls_back_without_touching_other_tables() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO conversations (id, title, owner_identity_id) VALUES ('cv1', 't', 'ui1')",
        )
        .execute(&pool)
        .await
        .unwrap();

        sqlx::raw_sql(include_str!("../../migrations/0004_channels.down.sql"))
            .execute(&pool)
            .await
            .unwrap();

        let tables: Vec<(String,)> = sqlx::query_as(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('channels', 'channel_messages', 'channel_events')",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert!(tables.is_empty());

        let conversations: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM conversations")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(conversations.0, 1);
    }
}
