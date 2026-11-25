//! Stage-4 seeder bonuses and reputation.
//!
//! Rewards are calculated only from signed, deduplicated transfer receipts.
//! The pure function in this module contains the economic rules; SQLite
//! supplies the daily counters and persists the resulting ledger entries.

pub const MILLISECONDS_PER_DAY: u64 = 86_400_000;
pub const MAX_RECEIPT_AGE_MS: u64 = 24 * 60 * 60 * 1_000;
pub const MAX_RECEIPT_FUTURE_SKEW_MS: u64 = 5 * 60 * 1_000;

/// Economic limits. All counters use integer arithmetic and saturate at
/// `u64::MAX`, so malformed input cannot wrap around into a large reward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BonusPolicy {
    pub bytes_per_bonus: u64,
    pub bytes_per_reputation: u64,
    pub max_bonus_per_day: u64,
    pub max_reputation_per_day: u64,
    pub max_bytes_per_downloader_per_day: u64,
}

impl Default for BonusPolicy {
    fn default() -> Self {
        Self {
            bytes_per_bonus: 1024 * 1024,
            bytes_per_reputation: 16 * 1024 * 1024,
            max_bonus_per_day: 100,
            max_reputation_per_day: 25,
            max_bytes_per_downloader_per_day: 1024 * 1024 * 1024,
        }
    }
}

/// Counters already consumed by this seeder on the receipt's UTC day.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DailyRewardState {
    pub seeder_bytes: u64,
    pub downloader_bytes: u64,
    pub bonus_earned: u64,
    pub reputation_earned: u64,
}

/// The portion of a receipt accepted by the policy and its reward.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reward {
    pub credited_bytes: u64,
    pub bonus: u64,
    pub reputation: u64,
}

/// UTC day number used by all daily limits.
pub fn receipt_day(timestamp_ms: u64) -> u64 {
    timestamp_ms / MILLISECONDS_PER_DAY
}

/// Reject stale receipts and timestamps too far in the future. This limits
/// replay across daily windows and prevents moving rewards to another day.
pub fn receipt_timestamp_is_valid(timestamp_ms: u64, now_ms: u64) -> bool {
    timestamp_ms <= now_ms.saturating_add(MAX_RECEIPT_FUTURE_SKEW_MS)
        && now_ms.saturating_sub(timestamp_ms) <= MAX_RECEIPT_AGE_MS
}

/// Calculate one receipt's reward against its current daily counters.
///
/// Byte remainders are retained in `seeder_bytes`: four 256 KiB chunks earn
/// the same bonus as one 1 MiB chunk. Per-downloader byte limits and daily
/// bonus/reputation caps are applied before the new counters are persisted.
pub fn calculate_reward(bytes: u64, state: DailyRewardState, policy: BonusPolicy) -> Reward {
    let downloader_remaining = policy
        .max_bytes_per_downloader_per_day
        .saturating_sub(state.downloader_bytes);
    let credited_bytes = bytes.min(downloader_remaining);

    let old_bytes = state.seeder_bytes;
    let new_bytes = old_bytes.saturating_add(credited_bytes);
    let bonus_due = unit_delta(old_bytes, new_bytes, policy.bytes_per_bonus);
    let reputation_due = unit_delta(old_bytes, new_bytes, policy.bytes_per_reputation);

    let bonus = bonus_due.min(
        policy
            .max_bonus_per_day
            .saturating_sub(state.bonus_earned),
    );
    let reputation = reputation_due.min(
        policy
            .max_reputation_per_day
            .saturating_sub(state.reputation_earned),
    );

    Reward {
        credited_bytes,
        bonus,
        reputation,
    }
}

fn unit_delta(old_bytes: u64, new_bytes: u64, unit: u64) -> u64 {
    if unit == 0 {
        return 0;
    }
    (new_bytes / unit).saturating_sub(old_bytes / unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn byte_remainders_accumulate() {
        let policy = BonusPolicy::default();
        let first = calculate_reward(256 * 1024, DailyRewardState::default(), policy);
        assert_eq!(first.bonus, 0);
        assert_eq!(first.credited_bytes, 256 * 1024);

        let fourth = calculate_reward(
            256 * 1024,
            DailyRewardState {
                seeder_bytes: 3 * 256 * 1024,
                downloader_bytes: 3 * 256 * 1024,
                ..DailyRewardState::default()
            },
            policy,
        );
        assert_eq!(fourth.bonus, 1);
    }

    #[test]
    fn reputation_uses_independent_threshold() {
        let reward = calculate_reward(16 * MIB, DailyRewardState::default(), BonusPolicy::default());
        assert_eq!(reward.bonus, 16);
        assert_eq!(reward.reputation, 1);
    }

    #[test]
    fn downloader_daily_byte_cap_limits_credit() {
        let policy = BonusPolicy::default();
        let reward = calculate_reward(
            2 * MIB,
            DailyRewardState {
                downloader_bytes: policy.max_bytes_per_downloader_per_day - MIB,
                ..DailyRewardState::default()
            },
            policy,
        );
        assert_eq!(reward.credited_bytes, MIB);
        assert_eq!(reward.bonus, 1);

        let exhausted = calculate_reward(
            MIB,
            DailyRewardState {
                downloader_bytes: policy.max_bytes_per_downloader_per_day,
                ..DailyRewardState::default()
            },
            policy,
        );
        assert_eq!(exhausted, Reward::default());
    }

    #[test]
    fn daily_bonus_and_reputation_caps_are_enforced() {
        let policy = BonusPolicy::default();
        let reward = calculate_reward(
            1024 * MIB,
            DailyRewardState::default(),
            policy,
        );
        assert_eq!(reward.bonus, 100);
        assert_eq!(reward.reputation, 25);
        assert_eq!(reward.credited_bytes, 1024 * MIB);

        let exhausted = calculate_reward(
            1024 * MIB,
            DailyRewardState {
                bonus_earned: 100,
                reputation_earned: 25,
                ..DailyRewardState::default()
            },
            policy,
        );
        assert_eq!(exhausted.bonus, 0);
        assert_eq!(exhausted.reputation, 0);
        assert_eq!(exhausted.credited_bytes, 1024 * MIB);
    }

    #[test]
    fn zero_units_and_overflow_are_safe() {
        let zero_units = BonusPolicy {
            bytes_per_bonus: 0,
            bytes_per_reputation: 0,
            ..BonusPolicy::default()
        };
        assert_eq!(
            calculate_reward(u64::MAX, DailyRewardState::default(), zero_units).bonus,
            0
        );

        let saturated = calculate_reward(
            u64::MAX,
            DailyRewardState {
                seeder_bytes: u64::MAX - 1,
                downloader_bytes: u64::MAX,
                ..DailyRewardState::default()
            },
            BonusPolicy {
                max_bytes_per_downloader_per_day: u64::MAX,
                ..BonusPolicy::default()
            },
        );
        assert_eq!(saturated.credited_bytes, 0);
    }

    #[test]
    fn receipt_age_window_rejects_replays_and_future_timestamps() {
        let now = 2 * MILLISECONDS_PER_DAY;
        assert!(receipt_timestamp_is_valid(now, now));
        assert!(receipt_timestamp_is_valid(
            now - MAX_RECEIPT_AGE_MS,
            now
        ));
        assert!(!receipt_timestamp_is_valid(
            now - MAX_RECEIPT_AGE_MS - 1,
            now
        ));
        assert!(receipt_timestamp_is_valid(
            now + MAX_RECEIPT_FUTURE_SKEW_MS,
            now
        ));
        assert!(!receipt_timestamp_is_valid(
            now + MAX_RECEIPT_FUTURE_SKEW_MS + 1,
            now
        ));
        assert_eq!(receipt_day(now), 2);
    }
}
