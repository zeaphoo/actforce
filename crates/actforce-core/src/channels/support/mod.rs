//! Support: a `support` channel is an inbox, a ticket is a thread under it.
//!
//! The channel itself is a normal channel (created through `POST /api/channels`,
//! configured through the generic settings endpoints). Case-specific routes
//! live under `/api/channels/{id}/support/*` and `/api/support/cases/*`;
//! connectors are global (`/api/connectors`) and bound per channel
//! (`/api/channels/{id}/connectors`).

pub mod connectors;
pub mod files;
pub mod inbound;
pub mod models;
pub mod outbox;
pub mod routes;
pub mod store;
pub mod threading;
pub mod worker;

#[cfg(test)]
mod inbound_tests;
#[cfg(test)]
mod outbox_tests;
#[cfg(test)]
mod tests;

use axum::routing::{get, post};
use axum::Router;

use crate::channels::ChannelsState;

/// Mounted at `/api/support`: ticket side rows and attachment downloads. Inbox
/// listing/creation is just `GET/POST /api/channels` with `kind=support`.
pub fn router() -> Router<ChannelsState> {
    Router::new()
        .route(
            "/cases/{case_id}",
            get(routes::get_case).patch(routes::update_case),
        )
        .route(
            "/cases/{case_id}/messages",
            get(routes::list_case_messages).post(routes::create_case_message),
        )
        .route("/cases/{case_id}/notes", post(routes::create_note))
        .route("/files/{token}", get(routes::download_file))
}
