//! Support inboxes: an inbox is a `support` channel, a ticket is a thread.

pub mod models;
pub mod routes;
pub mod store;
pub mod visibility;

#[cfg(test)]
mod tests;

use axum::routing::{delete, get, post, put};
use axum::Router;

use crate::channels::ChannelsState;

/// Mounted at `/api/support`.
pub fn router() -> Router<ChannelsState> {
    Router::new()
        .route("/inboxes", get(routes::list_inboxes).post(routes::create_inbox))
        .route(
            "/inboxes/{inbox_id}",
            get(routes::get_inbox)
                .patch(routes::update_inbox)
                .delete(routes::remove_inbox),
        )
        .route("/inboxes/{inbox_id}/agents", get(routes::list_agents))
        .route(
            "/inboxes/{inbox_id}/agents/{identity_id}",
            put(routes::upsert_agent).delete(routes::remove_agent),
        )
        .route(
            "/inboxes/{inbox_id}/cases",
            get(routes::list_cases).post(routes::create_case),
        )
        .route(
            "/cases/{case_id}",
            get(routes::get_case).patch(routes::update_case),
        )
        .route(
            "/cases/{case_id}/messages",
            get(routes::list_case_messages).post(routes::create_case_message),
        )
        .route("/cases/{case_id}/notes", post(routes::create_note))
        .route(
            "/inboxes/{inbox_id}/stats",
            get(routes::inbox_stats),
        )
}
