use serde::{Deserialize, Serialize};

use crate::config::{AntiSpamConfig, TierLimits};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PublisherTier {
    New,
    Established,
    Restricted,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublisherHistory {
    pub independent_groups: u32,
    pub clean_releases: u32,
    pub confirmed_incidents: u32,
    pub remediated_incidents: u32,
    pub last_remediation_ms: Option<u64>,
    pub last_normal_activity_ms: Option<u64>,
}

impl PublisherHistory {
    pub fn active_incidents(&self) -> u32 {
        self.confirmed_incidents.saturating_sub(self.remediated_incidents)
    }
}

#[derive(Debug, Clone)]
pub struct PublicationUsage {
    pub publications_in_window: u32,
    pub active_publications: u32,
    pub updates_in_window: u32,
    pub last_rejected_republish_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitDecision {
    pub allowed: bool,
    pub tier: PublisherTier,
    pub reason: Option<String>,
    pub retry_after_ms: Option<u64>,
    pub publications_remaining: u32,
    pub active_remaining: u32,
    pub updates_remaining: u32,
}

pub fn tier_at(config: &AntiSpamConfig, history: &PublisherHistory, now_ms: u64) -> PublisherTier {
    if history.active_incidents() > 0 {
        return PublisherTier::Restricted;
    }
    let restoring = history.last_remediation_ms.is_some_and(|timestamp| {
        now_ms.saturating_sub(timestamp) < config.restore_normal_activity_ms
    });
    if !restoring
        && history.independent_groups >= config.established_min_independent_groups
        && history.clean_releases >= config.established_min_clean_releases
    {
        PublisherTier::Established
    } else {
        PublisherTier::New
    }
}

pub fn limits_for(config: &AntiSpamConfig, tier: PublisherTier) -> &TierLimits {
    match tier {
        PublisherTier::New => &config.new_tier,
        PublisherTier::Established => &config.established_tier,
        PublisherTier::Restricted => &config.restricted_tier,
    }
}

pub fn check_publication(
    config: &AntiSpamConfig,
    history: &PublisherHistory,
    usage: &PublicationUsage,
    now_ms: u64,
    is_update: bool,
) -> LimitDecision {
    let tier = tier_at(config, history, now_ms);
    let limits = limits_for(config, tier);
    let publications_remaining = limits.max_publications.saturating_sub(usage.publications_in_window);
    let active_remaining = limits.max_active.saturating_sub(usage.active_publications);
    let updates_remaining = limits.max_updates.saturating_sub(usage.updates_in_window);
    if let Some(last) = usage.last_rejected_republish_ms {
        let cooldown_ends = last.saturating_add(limits.republish_cooldown_ms);
        if now_ms < cooldown_ends {
            return LimitDecision {
                allowed: false,
                tier,
                reason: Some("Republishing a rejected product is still in cooldown".into()),
                retry_after_ms: Some(cooldown_ends),
                publications_remaining,
                active_remaining,
                updates_remaining,
            };
        }
    }
    if !is_update && usage.active_publications >= limits.max_active {
        return LimitDecision {
            allowed: false,
            tier,
            reason: Some("The active publication limit is reached".into()),
            retry_after_ms: None,
            publications_remaining,
            active_remaining,
            updates_remaining,
        };
    }
    if is_update && usage.updates_in_window >= limits.max_updates {
        return LimitDecision {
            allowed: false,
            tier,
            reason: Some("The product update frequency limit is reached".into()),
            retry_after_ms: Some(now_ms.saturating_add(config.update_window_ms)),
            publications_remaining,
            active_remaining,
            updates_remaining,
        };
    }
    if usage.publications_in_window >= limits.max_publications {
        return LimitDecision {
            allowed: false,
            tier,
            reason: Some("The publication limit for this period is reached".into()),
            retry_after_ms: Some(now_ms.saturating_add(config.publication_window_ms)),
            publications_remaining,
            active_remaining,
            updates_remaining,
        };
    }
    LimitDecision {
        allowed: true,
        tier,
        reason: None,
        retry_after_ms: None,
        publications_remaining,
        active_remaining,
        updates_remaining,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CatalogStatus {
    Pending,
    Published,
    LimitedVisibility,
    Quarantined,
    Rejected,
    Removed,
}

impl CatalogStatus {
    pub fn visible_in_store(self) -> bool {
        matches!(self, Self::Published | Self::LimitedVisibility)
    }

    pub fn visible_in_recommendations(self) -> bool {
        self == Self::Published
    }
}
