use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TierLimits {
    pub max_publications: u32,
    pub max_active: u32,
    pub max_updates: u32,
    pub republish_cooldown_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AntiSpamConfig {
    pub schema_version: u32,
    pub publication_window_ms: u64,
    pub update_window_ms: u64,
    pub new_tier: TierLimits,
    pub established_tier: TierLimits,
    pub restricted_tier: TierLimits,
    pub established_min_independent_groups: u32,
    pub established_min_clean_releases: u32,
    pub restore_normal_activity_ms: u64,
    pub duplicate_package_threshold: f64,
    pub duplicate_metadata_threshold: f64,
    pub similar_title_threshold: f64,
    pub similar_description_threshold: f64,
    pub max_event_bytes: usize,
    pub max_events_per_response: usize,
    pub max_events_per_actor: usize,
    pub complaint_group_window_ms: u64,
    pub max_complaints_per_group_window: u32,
}

impl Default for AntiSpamConfig {
    fn default() -> Self {
        serde_json::from_str(include_str!("../../../config/anti-spam-v1.json"))
            .expect("embedded anti-spam config is valid")
    }
}

impl AntiSpamConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1
            || self.publication_window_ms == 0
            || self.update_window_ms == 0
            || self.restore_normal_activity_ms == 0
            || self.max_event_bytes < 1024
            || self.max_events_per_response == 0
            || self.max_events_per_actor == 0
            || self.max_complaints_per_group_window == 0
        {
            return Err("Invalid anti-spam windows or event limits".into());
        }
        for tier in [&self.new_tier, &self.established_tier, &self.restricted_tier] {
            if tier.max_publications == 0 || tier.max_active == 0 || tier.max_updates == 0 {
                return Err("Anti-spam tier limits must be positive".into());
            }
        }
        for threshold in [
            self.duplicate_package_threshold,
            self.duplicate_metadata_threshold,
            self.similar_title_threshold,
            self.similar_description_threshold,
        ] {
            if !(0.0..=1.0).contains(&threshold) {
                return Err("Duplicate thresholds must be between 0 and 1".into());
            }
        }
        Ok(())
    }
}
