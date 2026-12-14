//! Visibility for support inboxes and tickets.
//!
//! - Inbox (channel): only agents and admins see a `support` channel. Other
//!   kinds keep the workspace-wide policy.
//! - Ticket (thread): inbox agents, the assignee and admins; everything else
//!   falls back to the default "inherit channel" rule.

use std::collections::HashSet;

use async_trait::async_trait;

use crate::channels::support::store;
use crate::channels::visibility::{
    ChannelVisibility, InheritChannel, ThreadVisibility, Visibility,
};
use crate::database::DbPool;

pub struct SupportVisible;

#[async_trait]
impl ChannelVisibility for SupportVisible {
    async fn visible(&self, pool: &DbPool, identity_id: &str) -> anyhow::Result<Visibility> {
        let is_admin: Option<(i64,)> = sqlx::query_as(
            r#"
            SELECT 1 FROM user_identities ui
            JOIN users u ON u.id = ui.user_id
            WHERE ui.id = ? AND u.role = 'admin'
            "#,
        )
        .bind(identity_id)
        .fetch_optional(pool)
        .await?;
        if is_admin.is_some() {
            return Ok(Visibility::All);
        }

        // Everything that is not an inbox stays workspace-wide visible.
        let rows: Vec<(String,)> =
            sqlx::query_as("SELECT id FROM channels WHERE kind <> 'support'")
                .fetch_all(pool)
                .await?;
        let mut allowed: HashSet<String> = rows.into_iter().map(|(id,)| id).collect();
        for inbox in store::agent_inboxes(pool, identity_id).await? {
            allowed.insert(inbox);
        }
        Ok(Visibility::Only(allowed))
    }
}

pub struct SupportThreadVisibility;

#[async_trait]
impl ThreadVisibility for SupportThreadVisibility {
    async fn allows(
        &self,
        pool: &DbPool,
        identity_id: &str,
        is_admin: bool,
        thread_id: &str,
    ) -> anyhow::Result<bool> {
        let row: Option<(String, Option<String>)> = sqlx::query_as(
            r#"
            SELECT t.channel_id, s.assignee_identity_id
            FROM threads t
            LEFT JOIN support_cases s ON s.thread_id = t.id
            WHERE t.id = ?
            "#,
        )
        .bind(thread_id)
        .fetch_optional(pool)
        .await?;

        // Missing thread: deleted; the tombstone may still be delivered.
        let Some((channel_id, assignee)) = row else {
            return Ok(true);
        };

        let kind: Option<(String,)> = sqlx::query_as("SELECT kind FROM channels WHERE id = ?")
            .bind(&channel_id)
            .fetch_optional(pool)
            .await?;
        if kind.as_ref().map(|(kind,)| kind.as_str()) != Some("support") {
            return InheritChannel
                .allows(pool, identity_id, is_admin, thread_id)
                .await;
        }

        if is_admin || assignee.as_deref() == Some(identity_id) {
            return Ok(true);
        }
        Ok(store::is_agent(pool, &channel_id, identity_id)
            .await
            .unwrap_or(false))
    }
}
