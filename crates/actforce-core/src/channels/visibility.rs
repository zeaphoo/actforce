//! Channel visibility seam.
//!
//! v1 exposes every channel to every workspace identity, but that is a policy,
//! not a fact: different channel kinds have different (often dynamic) member
//! sources. All read paths go through this one predicate so adding membership
//! later is an implementation swap, not an interface migration.

use std::collections::HashSet;

use async_trait::async_trait;

use crate::database::DbPool;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Visibility {
    /// Every channel in the workspace is visible (v1).
    All,
    /// Only these channel IDs are visible.
    Only(HashSet<String>),
}

impl Visibility {
    pub fn allows(&self, channel_id: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(ids) => ids.contains(channel_id),
        }
    }

    /// Log events may carry no channel (reserved); treat those as visible.
    pub fn allows_optional(&self, channel_id: Option<&str>) -> bool {
        match channel_id {
            Some(id) => self.allows(id),
            None => true,
        }
    }
}

#[async_trait]
pub trait ChannelVisibility: Send + Sync {
    async fn visible(
        &self,
        pool: &DbPool,
        identity_id: &str,
    ) -> anyhow::Result<Visibility>;

    /// Delivery-time check for one channel event. Implementations backed by
    /// dynamic membership should override this so live pushes see membership
    /// changes immediately instead of waiting for the cached visible set.
    async fn allows_channel(
        &self,
        pool: &DbPool,
        identity_id: &str,
        _is_admin: bool,
        channel_id: &str,
    ) -> anyhow::Result<bool> {
        Ok(self.visible(pool, identity_id).await?.allows(channel_id))
    }
}

/// Legacy workspace-wide policy (non-work channels remain workspace-visible
/// under [`ParticipantVisibility`]).
pub struct WorkspaceVisible;

#[async_trait]
impl ChannelVisibility for WorkspaceVisible {
    async fn visible(
        &self,
        _pool: &DbPool,
        _identity_id: &str,
    ) -> anyhow::Result<Visibility> {
        Ok(Visibility::All)
    }
}

/// Default policy: non-work channels stay workspace-visible; work channels are
/// visible only to their owner, stored human members and workspace admins.
pub struct ParticipantVisibility;

#[async_trait]
impl ChannelVisibility for ParticipantVisibility {
    async fn visible(
        &self,
        pool: &DbPool,
        identity_id: &str,
    ) -> anyhow::Result<Visibility> {
        let is_admin = crate::channels::work::is_workspace_admin(pool, identity_id)
            .await
            .map_err(|error| anyhow::anyhow!(error))?;
        let channels = crate::channels::store::list_channels(pool, true)
            .await
            .map_err(|error| anyhow::anyhow!(error))?;
        let ids = channels
            .into_iter()
            .filter(|channel| {
                crate::channels::work::channel_visible_to(channel, identity_id, is_admin)
            })
            .map(|channel| channel.id)
            .collect();
        Ok(Visibility::Only(ids))
    }

    async fn allows_channel(
        &self,
        pool: &DbPool,
        identity_id: &str,
        is_admin: bool,
        channel_id: &str,
    ) -> anyhow::Result<bool> {
        crate::channels::work::can_view_work_channel(pool, identity_id, is_admin, channel_id)
            .await
            .map_err(|error| anyhow::anyhow!(error))
    }
}

/// Thread-level predicate. The default inherits the channel; a private thread
/// narrows to its owner, members and admins. Support/ticketing swaps in its own
/// implementation (inbox agents see every ticket, an assignee only their own).
#[async_trait]
pub trait ThreadVisibility: Send + Sync {
    async fn allows(
        &self,
        pool: &DbPool,
        identity_id: &str,
        is_admin: bool,
        thread_id: &str,
    ) -> anyhow::Result<bool>;
}

pub struct InheritChannel;

#[async_trait]
impl ThreadVisibility for InheritChannel {
    async fn allows(
        &self,
        pool: &DbPool,
        identity_id: &str,
        is_admin: bool,
        thread_id: &str,
    ) -> anyhow::Result<bool> {
        let row: Option<(String, i64, String)> = sqlx::query_as(
            "SELECT channel_id, is_private, owner_identity_id FROM threads WHERE id = ?",
        )
        .bind(thread_id)
        .fetch_optional(pool)
        .await?;

        // A missing row means the thread was deleted: deliver the tombstone.
        let Some((channel_id, is_private, owner_identity_id)) = row else {
            return Ok(true);
        };

        // Work channels inherit participant visibility onto all their threads.
        // Non-work channels keep the workspace-wide behavior.
        if let Some(channel) = crate::channels::store::get_channel(pool, &channel_id).await? {
            if channel.kind == crate::channels::models::ChannelKind::Work
                && !crate::channels::work::can_view_channel(
                    pool,
                    &channel,
                    identity_id,
                    is_admin,
                )
                .await?
            {
                return Ok(false);
            }
        }

        if is_private == 0 || is_admin || owner_identity_id == identity_id {
            return Ok(true);
        }

        let member: Option<(i64,)> = sqlx::query_as(
            "SELECT 1 FROM thread_members WHERE thread_id = ? AND identity_id = ?",
        )
        .bind(thread_id)
        .bind(identity_id)
        .fetch_optional(pool)
        .await?;
        Ok(member.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_allows_everything_including_missing_channel() {
        let visibility = Visibility::All;
        assert!(visibility.allows("ch_1"));
        assert!(visibility.allows_optional(None));
    }

    #[test]
    fn only_filters_by_id() {
        let visibility = Visibility::Only(HashSet::from(["ch_1".to_string()]));
        assert!(visibility.allows("ch_1"));
        assert!(!visibility.allows("ch_2"));
        assert!(!visibility.allows_optional(Some("ch_2")));
    }
}
