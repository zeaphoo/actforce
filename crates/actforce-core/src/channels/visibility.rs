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
