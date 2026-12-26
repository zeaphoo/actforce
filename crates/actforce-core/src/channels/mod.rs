//! Team channels: persisted channels, messages and a durable realtime log.
//!
//! Runs inside the ActForce process against the same SQLite pool as the rest of
//! the product. There is no standalone binary, no Postgres branch and no
//! per-session replay buffer: ordering and recovery live in `channel_events`.

pub mod error;
pub mod hub;
pub mod icons;
pub mod kinds;
pub mod models;
pub mod routes;
pub mod snowflake;
pub mod store;
pub mod support;
pub mod thread_routes;
pub mod threads;
pub mod visibility;
pub mod work;
pub mod ws;
#[cfg(test)]
mod ws_tests;

use std::sync::Arc;
use std::time::Duration;

use axum::routing::get;
use axum::Router;
use tracing::{info, warn};

use crate::channels::hub::{ChannelHub, TypingTracker};
use crate::channels::support::connectors::crypto::SecretStore;
use crate::channels::support::connectors::Registry;
use crate::autonomy::AutonomyController;
use crate::channels::visibility::{
    ChannelVisibility, InheritChannel, ParticipantVisibility, ThreadVisibility,
};
use crate::database::DbPool;


/// State shared by the REST handlers and the WebSocket gateway.
#[derive(Clone)]
pub struct ChannelsState {
    pub pool: DbPool,
    pub hub: Arc<ChannelHub>,
    pub typing: Arc<TypingTracker>,
    /// Default policy: workspace-wide for non-work channels, participants-only
    /// for work channels. Every read path goes through this seam.
    pub visibility: Arc<dyn ChannelVisibility>,
    /// Thread-level predicate used by the push and sync paths. Defaults to
    /// "inherit the channel, private threads only for members" and inherits
    /// work-channel participant visibility.
    pub thread_visibility: Arc<dyn ThreadVisibility>,
    /// External channel connectors available in this build.
    pub connectors: Arc<Registry>,
    /// Shared autonomy controller used by work channels. `None` keeps
    /// non-work channel tests independent; creating a work channel without it
    /// returns an explicit 503 instead of panicking.
    pub autonomy: Option<Arc<AutonomyController>>,
    /// Coalescing emitter for durable `work.state.update` channel events.
    pub work_events: Arc<crate::channels::work::state::WorkStateEvents>,
    /// Credential encryption key. `None` means "load the process-wide key on
    /// first use" (tests inject a fixed key instead).
    secrets: Option<Arc<SecretStore>>,
}

impl ChannelsState {
    pub fn new(pool: DbPool) -> Self {
        Self::with_visibility(pool, Arc::new(ParticipantVisibility))
    }

    pub fn with_visibility(pool: DbPool, visibility: Arc<dyn ChannelVisibility>) -> Self {
        let hub = Arc::new(ChannelHub::new());
        let work_events = Arc::new(crate::channels::work::state::WorkStateEvents::new(
            pool.clone(),
            Arc::clone(&hub),
        ));
        Self {
            pool,
            hub,
            typing: Arc::new(TypingTracker::default()),
            visibility,
            thread_visibility: Arc::new(InheritChannel),
            connectors: Arc::new(crate::channels::support::connectors::builtin()),
            autonomy: None,
            work_events,
            secrets: None,
        }
    }

    /// Configure the shared autonomy controller used for work-channel agents.
    pub fn with_autonomy(mut self, controller: Arc<AutonomyController>) -> Self {
        crate::channels::work::state::configure_work_state_observer(
            &controller,
            &self.work_events,
        );
        crate::channels::work::records::configure_work_records(
            &controller,
            &self.pool,
            Arc::clone(&self.hub),
        );
        self.autonomy = Some(controller);
        self
    }

    pub fn with_connectors(mut self, connectors: Arc<Registry>) -> Self {
        self.connectors = connectors;
        self
    }

    pub fn with_secret_store(mut self, secrets: Arc<SecretStore>) -> Self {
        self.secrets = Some(secrets);
        self
    }

    /// Credential store: injected in tests, otherwise the process-wide key.
    pub fn secret_store(&self) -> Arc<SecretStore> {
        self.secrets
            .clone()
            .unwrap_or_else(|| Arc::new(SecretStore::global()))
    }

    pub fn with_channel_visibility(mut self, visibility: Arc<dyn ChannelVisibility>) -> Self {
        self.visibility = visibility;
        self
    }

    pub fn with_thread_visibility(mut self, visibility: Arc<dyn ThreadVisibility>) -> Self {
        self.thread_visibility = visibility;
        self
    }
}

/// Mounted at `/api/channels`; the collection lives at `/api/channels/`
/// (trailing slash), matching the rest of the API's nest behaviour.
pub fn router() -> Router<ChannelsState> {
    Router::new()
        .route("/", get(routes::list).post(routes::create))
        .route("/kinds", get(routes::channel_kinds))
        .route("/identities", get(routes::list_identities))
        .route("/unread", get(routes::unread))
        .route("/sync", get(routes::sync))
        .route("/ws", get(ws::upgrade))
        .route(
            "/{channel_id}",
            get(routes::get)
                .patch(routes::update)
                .delete(routes::remove),
        )
        .route(
            "/{channel_id}/settings",
            axum::routing::patch(routes::patch_settings),
        )
        .route(
            "/{channel_id}/agent",
            axum::routing::patch(routes::patch_agent),
        )
        .route(
            "/{channel_id}/appearance",
            axum::routing::patch(routes::patch_appearance),
        )
        .route(
            "/{channel_id}/support/cases",
            get(support::routes::list_cases).post(support::routes::create_case),
        )
        .route(
            "/{channel_id}/support/stats",
            get(support::routes::channel_stats),
        )
        .route(
            "/{channel_id}/connectors",
            get(support::connectors::routes::list_channel_connectors)
                .post(support::connectors::routes::bind_connector),
        )
        .route(
            "/{channel_id}/connectors/{connector_id}",
            axum::routing::delete(support::connectors::routes::unbind_connector),
        )
        .route(
            "/{channel_id}/read",
            axum::routing::post(routes::mark_read),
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
        .route(
            "/{channel_id}/participants",
            get(work::participants::list).post(work::participants::add),
        )
        .route(
            "/{channel_id}/participants/{identity_id}",
            axum::routing::delete(work::participants::remove),
        )
        .route(
            "/{channel_id}/work",
            get(work::routes::get_snapshot).patch(work::routes::patch_work),
        )
        .route(
            "/{channel_id}/work/start",
            axum::routing::post(work::routes::start),
        )
        .route(
            "/{channel_id}/work/pause",
            axum::routing::post(work::routes::pause),
        )
        .route(
            "/{channel_id}/work/resume",
            axum::routing::post(work::routes::resume),
        )
        .route(
            "/{channel_id}/work/stop",
            axum::routing::post(work::routes::stop),
        )
        .route(
            "/{channel_id}/work/threads/{thread_id}/session",
            get(work::routes::execution_session),
        )
        .route(
            "/{channel_id}/threads",
            get(thread_routes::list).post(thread_routes::create),
        )
        .route(
            "/{channel_id}/messages/{message_id}/thread",
            axum::routing::post(thread_routes::create_from_message),
        )
}

/// Thread routes live under `/api/threads` (not `/api/channels/...`) so a thread
/// keeps one canonical URL: `/api/threads/{id}`.
pub fn thread_router() -> Router<ChannelsState> {
    Router::new()
        .route(
            "/{thread_id}",
            get(thread_routes::get)
                .patch(thread_routes::update)
                .delete(thread_routes::remove),
        )
        .route(
            "/{thread_id}/read",
            axum::routing::post(thread_routes::mark_read),
        )
        .route(
            "/{thread_id}/messages",
            get(thread_routes::list_messages).post(thread_routes::create_message),
        )
}

/// Archive threads that have been idle longer than their
/// `auto_archive_duration`. Runs inside the process against the same pool; the
/// events it produces are broadcast like any other `thread.update`.
pub fn spawn_thread_janitor(pool: DbPool, hub: Arc<ChannelHub>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            match threads::archive_idle(&pool).await {
                Ok(events) => {
                    for event in events {
                        if let Ok(text) = serde_json::to_string(&event) {
                            hub.broadcast(Arc::<str>::from(text));
                        }
                    }
                }
                Err(error) => warn!(error = %error, "thread auto-archive failed"),
            }
        }
    });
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

        // Newest migration first restores the pre-single-user schema shape
        // (including conversations/messages) for the older migrations below.
        sqlx::raw_sql(include_str!("../../migrations/0015_single_user_chat.down.sql"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO conversations (id, title, owner_identity_id) VALUES ('cv1', 't', 'ui1')",
        )
        .execute(&pool)
        .await
        .unwrap();

        // Reverse order, newest first: each layer references the one below it,
        // and dropping a parent while a child still points at it fails.
        sqlx::raw_sql(include_str!("../../migrations/0014_merge_projects_by_user.down.sql"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0013_conversation_cwd.down.sql"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0012_projects.down.sql"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0011_connector_direction.down.sql"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0008_channel_connectors.down.sql"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0007_support.down.sql"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0006_channel_reads.down.sql"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0005_channel_threads.down.sql"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../../migrations/0004_channels.down.sql"))
            .execute(&pool)
            .await
            .unwrap();

        let tables: Vec<(String,)> = sqlx::query_as(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND (name IN \
             ('channels', 'channel_messages', 'channel_events', 'threads', 'thread_members', 'channel_reads', \
              'connectors', 'channel_connectors', 'external_contacts', 'support_cases', 'outbox', 'projects') \
             OR name LIKE 'support_%')",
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

    #[tokio::test]
    async fn thread_migration_keeps_messages_and_renames_text() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();

        sqlx::raw_sql(include_str!("../../migrations/0004_channels.up.sql"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO channels (id, kind, name, owner_identity_id, created_at, updated_at) \
             VALUES ('ch1', 'text', 't', 'ui1', 'x', 'x')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO channel_messages (id, channel_id, sort_key, sender_id, created_at) \
             VALUES ('m1', 'ch1', 1, 'ui1', 'x')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO channel_events (type, channel_id, payload, created_at) \
             VALUES ('message.create', 'ch1', '{}', 'x')",
        )
        .execute(&pool)
        .await
        .unwrap();

        sqlx::raw_sql(include_str!("../../migrations/0005_channel_threads.up.sql"))
            .execute(&pool)
            .await
            .unwrap();

        let kind: (String,) = sqlx::query_as("SELECT kind FROM channels WHERE id = 'ch1'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(kind.0, "chat");

        let thread_id: (Option<String>,) =
            sqlx::query_as("SELECT thread_id FROM channel_messages WHERE id = 'm1'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(thread_id.0.is_none());

        let indexes: Vec<(String,)> = sqlx::query_as(
            "SELECT name FROM sqlite_master WHERE type = 'index' \
             AND tbl_name IN ('channel_messages', 'threads') \
             AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let indexes: Vec<&str> = indexes.iter().map(|(name,)| name.as_str()).collect();
        assert_eq!(
            indexes,
            vec![
                "ix_channel_messages_page",
                "ix_channel_messages_thread",
                "ix_threads_channel",
                "ux_channel_messages_client_id",
                "ux_threads_root",
            ]
        );

        let events: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM channel_events")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(events.0, 1, "channel_events must be untouched");

        sqlx::query(
            "INSERT INTO threads (id, channel_id, root_message_id, owner_identity_id, created_at, updated_at) \
             VALUES ('th1', 'ch1', 'm1', 'ui1', 'x', 'x')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO channel_messages (id, channel_id, thread_id, sort_key, sender_id, created_at) \
             VALUES ('m2', 'ch1', 'th1', 2, 'ui1', 'x')",
        )
        .execute(&pool)
        .await
        .unwrap();

        let main: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM channel_messages WHERE channel_id = 'ch1' AND thread_id IS NULL",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(main.0, 1, "thread messages must not leak into the timeline");

        sqlx::raw_sql(include_str!("../../migrations/0005_channel_threads.down.sql"))
            .execute(&pool)
            .await
            .unwrap();

        let kind: (String,) = sqlx::query_as("SELECT kind FROM channels WHERE id = 'ch1'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(kind.0, "text");
        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM channel_messages")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count.0, 2, "rollback keeps messages, drops thread grouping");
    }
}
