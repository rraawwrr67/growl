//! Stage-5 multi-factor seeder reputation and newcomer-aware prioritization.
//!
//! All arithmetic is integer-based and bounded. Confirmed volume is only one
//! of six components, so a high-volume but unreliable seeder cannot dominate
//! a smaller, consistently useful one.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

const COMPONENT_MAX: u64 = 1_000;

/// Locally observed inputs for reputation. Missing history receives neutral
/// success/availability/speed scores instead of being treated as a failure.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReputationMetrics {
    pub confirmed_bytes: u64,
    pub successful_transfers: u64,
    pub failed_transfers: u64,
    pub interrupted_transfers: u64,
    pub online_ms: u64,
    pub offline_ms: u64,
    pub timed_bytes: u64,
    pub transfer_time_ms: u64,
    pub completed_seeds: u64,
    pub unique_downloaders: u64,
}

/// Normalization targets and exploration cadence for the local rating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReputationPolicy {
    pub target_speed_bps: u64,
    pub target_completed_seeds: u64,
    pub target_unique_downloaders: u64,
    pub contribution_saturation_bytes: u64,
    /// A seeder stays in the exploration pool until this many verified chunks.
    pub newcomer_success_threshold: u64,
    /// Reserve one out of every N candidate positions for a newcomer.
    pub newcomer_every: usize,
}

impl Default for ReputationPolicy {
    fn default() -> Self {
        Self {
            target_speed_bps: 4 * 1024 * 1024,
            target_completed_seeds: 10,
            target_unique_downloaders: 8,
            contribution_saturation_bytes: 8 * 1024 * 1024 * 1024,
            newcomer_success_threshold: 3,
            newcomer_every: 4,
        }
    }
}

/// Public, UI-ready result of the weighted rating calculation.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReputationScore {
    /// Overall score in the inclusive range 0..=1000.
    pub rating: u32,
    /// Verified chunks as a percentage of all observed chunk outcomes.
    pub success_rate: u32,
    /// Observed online time as a percentage of all availability observations.
    pub availability: u32,
    /// Weighted average throughput of verified local downloads.
    pub speed_bps: u64,
    pub is_newcomer: bool,
}

/// Calculate a 0..=1000 rating. Weights: success 25%, availability 20%,
/// speed 15%, completed seeds 10%, distinct downloaders 20%, volume 10%.
pub fn score_reputation(metrics: &ReputationMetrics, policy: ReputationPolicy) -> ReputationScore {
    let attempts = metrics
        .successful_transfers
        .saturating_add(metrics.failed_transfers)
        .saturating_add(metrics.interrupted_transfers);
    let success = ratio_or_neutral(metrics.successful_transfers, attempts);
    let observed = metrics.online_ms.saturating_add(metrics.offline_ms);
    let availability = ratio_or_neutral(metrics.online_ms, observed);
    let speed_bps = if metrics.transfer_time_ms == 0 {
        0
    } else {
        (((metrics.timed_bytes as u128) * 1_000) / (metrics.transfer_time_ms as u128))
            .min(u64::MAX as u128) as u64
    };
    // Lack of a timing sample is unknown, not proof of a slow seeder.
    let speed = if metrics.timed_bytes == 0 {
        COMPONENT_MAX / 2
    } else {
        capped_ratio(speed_bps, policy.target_speed_bps)
    };
    let completed = capped_ratio(metrics.completed_seeds, policy.target_completed_seeds);
    let usefulness = capped_ratio(
        metrics.unique_downloaders,
        policy.target_unique_downloaders,
    );
    let contribution = capped_ratio(
        metrics.confirmed_bytes,
        policy.contribution_saturation_bytes,
    );

    let weighted = success
        .saturating_mul(25)
        .saturating_add(availability.saturating_mul(20))
        .saturating_add(speed.saturating_mul(15))
        .saturating_add(completed.saturating_mul(10))
        .saturating_add(usefulness.saturating_mul(20))
        .saturating_add(contribution.saturating_mul(10));

    ReputationScore {
        rating: (weighted / 100).min(COMPONENT_MAX) as u32,
        success_rate: percent_or_neutral(metrics.successful_transfers, attempts),
        availability: percent_or_neutral(metrics.online_ms, observed),
        speed_bps,
        is_newcomer: metrics.successful_transfers < policy.newcomer_success_threshold,
    }
}

/// Order candidates by multi-factor reputation while reserving every Nth
/// position for newcomers. `exploration_cursor` rotates the newcomer pool so
/// repeated downloads do not always probe the same new participant.
pub fn prioritize_candidates(
    candidates: &[String],
    metrics: &HashMap<String, ReputationMetrics>,
    policy: ReputationPolicy,
    exploration_cursor: usize,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut established = Vec::new();
    let mut newcomers = Vec::new();

    for peer in candidates {
        if !seen.insert(peer.clone()) {
            continue;
        }
        let peer_metrics = metrics.get(peer).copied().unwrap_or_default();
        let score = score_reputation(&peer_metrics, policy);
        if score.is_newcomer {
            newcomers.push((peer.clone(), score));
        } else {
            established.push((peer.clone(), (peer_metrics, score)));
        }
    }

    established.sort_by(|(peer_a, (metrics_a, score_a)), (peer_b, (metrics_b, score_b))| {
        score_b
            .rating
            .cmp(&score_a.rating)
            .then_with(|| score_b.success_rate.cmp(&score_a.success_rate))
            .then_with(|| score_b.availability.cmp(&score_a.availability))
            .then_with(|| score_b.speed_bps.cmp(&score_a.speed_bps))
            .then_with(|| metrics_b.confirmed_bytes.cmp(&metrics_a.confirmed_bytes))
            .then_with(|| peer_a.cmp(peer_b))
    });
    newcomers.sort_by(|(peer_a, score_a), (peer_b, score_b)| {
        score_b
            .availability
            .cmp(&score_a.availability)
            .then_with(|| peer_a.cmp(peer_b))
    });
    if !newcomers.is_empty() {
        let newcomer_count = newcomers.len();
        newcomers.rotate_left(exploration_cursor % newcomer_count);
    }

    let every = policy.newcomer_every.max(1);
    let mut ordered = Vec::with_capacity(candidates.len());
    let mut established_index = 0;
    let mut newcomer_index = 0;
    while established_index < established.len() || newcomer_index < newcomers.len() {
        let exploration_slot = !newcomers.is_empty() && (ordered.len() + 1) % every == 0;
        if exploration_slot && newcomer_index < newcomers.len() {
            ordered.push(newcomers[newcomer_index].0.clone());
            newcomer_index += 1;
        } else if established_index < established.len() {
            ordered.push(established[established_index].0.clone());
            established_index += 1;
        } else {
            ordered.push(newcomers[newcomer_index].0.clone());
            newcomer_index += 1;
        }
    }
    ordered
}

fn ratio_or_neutral(numerator: u64, denominator: u64) -> u64 {
    if denominator == 0 {
        COMPONENT_MAX / 2
    } else {
        (((numerator as u128) * (COMPONENT_MAX as u128)) / (denominator as u128))
            .min(COMPONENT_MAX as u128) as u64
    }
}

fn percent_or_neutral(numerator: u64, denominator: u64) -> u32 {
    if denominator == 0 {
        50
    } else {
        (((numerator as u128) * 100) / (denominator as u128)).min(100) as u32
    }
}

fn capped_ratio(value: u64, target: u64) -> u64 {
    if target == 0 {
        return 0;
    }
    (((value as u128) * (COMPONENT_MAX as u128)) / (target as u128))
        .min(COMPONENT_MAX as u128) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;

    fn reliable_metrics() -> ReputationMetrics {
        ReputationMetrics {
            confirmed_bytes: 256 * MIB,
            successful_transfers: 40,
            online_ms: 9_000,
            offline_ms: 1_000,
            timed_bytes: 80 * MIB,
            transfer_time_ms: 20_000,
            completed_seeds: 5,
            unique_downloaders: 4,
            ..ReputationMetrics::default()
        }
    }

    #[test]
    fn reliability_beats_unreliable_volume() {
        let reliable = score_reputation(&reliable_metrics(), ReputationPolicy::default());
        let bulky = ReputationMetrics {
            confirmed_bytes: 100 * GIB,
            successful_transfers: 100,
            failed_transfers: 60,
            interrupted_transfers: 40,
            online_ms: 1_000,
            offline_ms: 9_000,
            timed_bytes: 100 * GIB,
            transfer_time_ms: 100 * 60 * 60 * 1_000,
            unique_downloaders: 1,
            ..ReputationMetrics::default()
        };
        let bulky = score_reputation(&bulky, ReputationPolicy::default());
        assert!(reliable.rating > bulky.rating);
        assert_eq!(reliable.success_rate, 100);
        assert_eq!(bulky.success_rate, 50);
        assert_eq!(bulky.availability, 10);
    }

    #[test]
    fn speed_completion_and_usefulness_change_rating() {
        let baseline = ReputationMetrics {
            successful_transfers: 10,
            ..ReputationMetrics::default()
        };
        let baseline_score = score_reputation(&baseline, ReputationPolicy::default());
        let mut improved = baseline;
        improved.timed_bytes = 40 * MIB;
        improved.transfer_time_ms = 10_000;
        improved.completed_seeds = 10;
        improved.unique_downloaders = 8;
        improved.online_ms = 100_000;
        let improved_score = score_reputation(&improved, ReputationPolicy::default());
        assert!(improved_score.rating > baseline_score.rating);
        assert_eq!(improved_score.speed_bps, 4 * MIB);
        assert!(!improved_score.is_newcomer);
    }

    #[test]
    fn volume_has_only_ten_percent_weight() {
        let mut small = reliable_metrics();
        small.confirmed_bytes = 0;
        let mut large = small;
        large.confirmed_bytes = 1_000 * GIB;
        let small = score_reputation(&small, ReputationPolicy::default());
        let large = score_reputation(&large, ReputationPolicy::default());
        assert_eq!(large.rating - small.rating, 100);
    }

    #[test]
    fn newcomers_get_reserved_and_rotating_slots() {
        let policy = ReputationPolicy::default();
        let established = (0..8)
            .map(|index| {
                let peer = format!("established-{index}");
                let metrics = ReputationMetrics {
                    successful_transfers: 10,
                    ..ReputationMetrics::default()
                };
                (peer, metrics)
            })
            .collect::<HashMap<_, _>>();
        let mut metrics = established;
        metrics.insert("new-a".into(), ReputationMetrics::default());
        metrics.insert("new-b".into(), ReputationMetrics::default());
        let mut candidates = metrics.keys().cloned().collect::<Vec<_>>();
        candidates.push("new-a".into());

        let first = prioritize_candidates(&candidates, &metrics, policy, 0);
        assert_eq!(first.len(), 10, "duplicate candidates are removed");
        assert_eq!(first[3], "new-a");
        assert_eq!(first[7], "new-b");

        let second = prioritize_candidates(&candidates, &metrics, policy, 1);
        assert_eq!(second[3], "new-b");
        assert_eq!(second[7], "new-a");
    }

    #[test]
    fn reliable_candidates_keep_priority_and_empty_input_is_safe() {
        let policy = ReputationPolicy::default();
        let mut metrics = HashMap::new();
        metrics.insert("reliable".into(), reliable_metrics());
        metrics.insert(
            "new".into(),
            ReputationMetrics {
                online_ms: 10_000,
                ..ReputationMetrics::default()
            },
        );
        let candidates = vec!["new".into(), "reliable".into(), "unknown".into()];
        let ordered = prioritize_candidates(&candidates, &metrics, policy, 0);
        assert_eq!(ordered[0], "reliable");
        assert_eq!(ordered.len(), 3);
        assert!(prioritize_candidates(&[], &metrics, policy, 0).is_empty());
    }

    #[test]
    fn zero_targets_and_extreme_values_stay_bounded() {
        let metrics = ReputationMetrics {
            confirmed_bytes: u64::MAX,
            successful_transfers: u64::MAX,
            timed_bytes: u64::MAX,
            transfer_time_ms: 1,
            ..ReputationMetrics::default()
        };
        let score = score_reputation(
            &metrics,
            ReputationPolicy {
                target_speed_bps: 0,
                target_completed_seeds: 0,
                target_unique_downloaders: 0,
                contribution_saturation_bytes: 0,
                newcomer_every: 0,
                ..ReputationPolicy::default()
            },
        );
        assert!(score.rating <= 1_000);
        assert_eq!(score.success_rate, 100);
    }
}
