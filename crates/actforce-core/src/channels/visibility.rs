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
}

/// v1 policy: workspace-wide visibility.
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
        let row: Option<(i64, String)> = sqlx::query_as(
            "SELECT is_private, owner_identity_id FROM threads WHERE id = ?",
        )
        .bind(thread_id)
        .fetch_optional(pool)
        .await?;

        // A missing row means the thread was deleted: deliver the tombstone.
        let Some((is_private, owner_identity_id)) = row else {
            return Ok(true);
        };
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
