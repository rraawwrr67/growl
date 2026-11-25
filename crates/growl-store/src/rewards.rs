//! Stage-4 persistent seeder statistics, bonuses and local leaderboard.

use std::collections::HashMap;

use growl_econ::{
    calculate_reward, now_ms, receipt_day, BonusPolicy, DailyRewardState, Reward,
};
use growl_econ::{Receipt, MILLISECONDS_PER_DAY};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use super::{econ::ReceiptDirection, Store, StoreError};

/// Result of atomically storing a receipt and applying its reward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RewardOutcome {
    pub receipt_id: i64,
    pub duplicate: bool,
    pub reward: Reward,
}

/// Public profile shown by the desktop UI and CLI.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeederProfile {
    pub peer: String,
    pub bonus_balance: u64,
    pub reputation: u64,
    pub confirmed_bytes: u64,
    pub rank: Option<u64>,
    pub today_bytes: u64,
    pub today_bonus: u64,
    pub today_reputation: u64,
}

/// One row of the local seeder leaderboard.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaderboardEntry {
    pub rank: u64,
    pub peer: String,
    pub bonus_balance: u64,
    pub reputation: u64,
    pub confirmed_bytes: u64,
}

impl Store {
    /// Store a verified receipt and update all reward counters in one SQLite
    /// transaction. The unique receipt constraint makes retries idempotent.
    ///
    /// Signature, chunk hash/length and peer binding must be validated by the
    /// network layer before calling this method. Locally issued receipts are
    /// safe to record immediately after their chunk passes SHA-256 verification.
    pub fn record_receipt_with_reward(
        &self,
        receipt: &Receipt,
        direction: ReceiptDirection,
    ) -> Result<RewardOutcome, StoreError> {
        self.record_receipt_with_policy(receipt, direction, BonusPolicy::default())
    }

    /// Variant with explicit policy, useful for deterministic integration tests.
    pub fn record_receipt_with_policy(
        &self,
        receipt: &Receipt,
        direction: ReceiptDirection,
        policy: BonusPolicy,
    ) -> Result<RewardOutcome, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO receipts
             (root_hash, chunk_index, chunk_hash, bytes, seeder_peer,
              downloader_peer, timestamp_ms, signature, direction)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                receipt.root_hash,
                receipt.chunk_index as i64,
                receipt.chunk_hash,
                receipt.bytes as i64,
                receipt.seeder_peer,
                receipt.downloader_peer,
                receipt.timestamp_ms as i64,
                receipt.signature,
                direction.as_str(),
            ],
        )?;

        if inserted == 0 {
            let receipt_id = tx.query_row(
                "SELECT id FROM receipts
                 WHERE root_hash = ?1 AND chunk_index = ?2
                   AND seeder_peer = ?3 AND downloader_peer = ?4",
                params![
                    receipt.root_hash,
                    receipt.chunk_index as i64,
                    receipt.seeder_peer,
                    receipt.downloader_peer
                ],
                |row| row.get(0),
            )?;
            return Ok(RewardOutcome {
                receipt_id,
                duplicate: true,
                reward: Reward::default(),
            });
        }

        let receipt_id = tx.last_insert_rowid();
        let day = receipt_day(receipt.timestamp_ms);
        let (seeder_bytes, bonus_earned, reputation_earned) = tx
            .query_row(
                "SELECT confirmed_bytes, bonus_earned, reputation_earned
                 FROM seeder_daily_stats WHERE peer = ?1 AND day = ?2",
                params![receipt.seeder_peer, day as i64],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)? as u64,
                        row.get::<_, i64>(1)? as u64,
                        row.get::<_, i64>(2)? as u64,
                    ))
                },
            )
            .optional()?
            .unwrap_or_default();
        let downloader_bytes = tx
            .query_row(
                "SELECT confirmed_bytes FROM downloader_daily_stats
                 WHERE seeder_peer = ?1 AND downloader_peer = ?2 AND day = ?3",
                params![receipt.seeder_peer, receipt.downloader_peer, day as i64],
                |row| Ok(row.get::<_, i64>(0)? as u64),
            )
            .optional()?
            .unwrap_or(0);

        let reward = calculate_reward(
            receipt.bytes,
            DailyRewardState {
                seeder_bytes,
                downloader_bytes,
                bonus_earned,
                reputation_earned,
            },
            policy,
        );

        tx.execute(
            "INSERT INTO seeder_daily_stats
             (peer, day, confirmed_bytes, bonus_earned, reputation_earned)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(peer, day) DO UPDATE SET
               confirmed_bytes = confirmed_bytes + excluded.confirmed_bytes,
               bonus_earned = bonus_earned + excluded.bonus_earned,
               reputation_earned = reputation_earned + excluded.reputation_earned",
            params![
                receipt.seeder_peer,
                day as i64,
                reward.credited_bytes as i64,
                reward.bonus as i64,
                reward.reputation as i64,
            ],
        )?;
        tx.execute(
            "INSERT INTO downloader_daily_stats
             (seeder_peer, downloader_peer, day, confirmed_bytes)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(seeder_peer, downloader_peer, day) DO UPDATE SET
               confirmed_bytes = confirmed_bytes + excluded.confirmed_bytes",
            params![
                receipt.seeder_peer,
                receipt.downloader_peer,
                day as i64,
                reward.credited_bytes as i64,
            ],
        )?;
        tx.execute(
            "INSERT INTO seeder_stats
             (peer, bonus_balance, reputation, confirmed_bytes, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(peer) DO UPDATE SET
               bonus_balance = bonus_balance + excluded.bonus_balance,
               reputation = reputation + excluded.reputation,
               confirmed_bytes = confirmed_bytes + excluded.confirmed_bytes,
               updated_at_ms = excluded.updated_at_ms",
            params![
                receipt.seeder_peer,
                reward.bonus as i64,
                reward.reputation as i64,
                reward.credited_bytes as i64,
                receipt.timestamp_ms as i64,
            ],
        )?;
        tx.execute(
            "INSERT INTO bonus_ledger
             (receipt_id, peer, downloader_peer, day, credited_bytes,
              bonus, reputation, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                receipt_id,
                receipt.seeder_peer,
                receipt.downloader_peer,
                day as i64,
                reward.credited_bytes as i64,
                reward.bonus as i64,
                reward.reputation as i64,
                receipt.timestamp_ms as i64,
            ],
        )?;
        tx.commit()?;

        Ok(RewardOutcome {
            receipt_id,
            duplicate: false,
            reward,
        })
    }

    /// Profile for the current UTC day.
    pub fn seeder_profile(&self, peer: &str) -> Result<SeederProfile, StoreError> {
        self.seeder_profile_at(peer, receipt_day(now_ms()))
    }

    /// Profile with an explicit day, useful for tests and audit tools.
    pub fn seeder_profile_at(&self, peer: &str, day: u64) -> Result<SeederProfile, StoreError> {
        let stats = self
            .conn
            .query_row(
                "SELECT bonus_balance, reputation, confirmed_bytes
                 FROM seeder_stats WHERE peer = ?1",
                params![peer],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)? as u64,
                        row.get::<_, i64>(1)? as u64,
                        row.get::<_, i64>(2)? as u64,
                    ))
                },
            )
            .optional()?;
        let (bonus_balance, reputation, confirmed_bytes) = stats.unwrap_or_default();
        let rank = if stats.is_some() {
            Some(
                self.conn.query_row(
                    "SELECT COUNT(*) + 1 FROM seeder_stats
                     WHERE reputation > ?2
                        OR (reputation = ?2 AND confirmed_bytes > ?3)
                        OR (reputation = ?2 AND confirmed_bytes = ?3 AND peer < ?1)",
                    params![peer, reputation as i64, confirmed_bytes as i64],
                    |row| Ok(row.get::<_, i64>(0)? as u64),
                )?,
            )
        } else {
            None
        };
        let today = self
            .conn
            .query_row(
                "SELECT confirmed_bytes, bonus_earned, reputation_earned
                 FROM seeder_daily_stats WHERE peer = ?1 AND day = ?2",
                params![peer, day as i64],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)? as u64,
                        row.get::<_, i64>(1)? as u64,
                        row.get::<_, i64>(2)? as u64,
                    ))
                },
            )
            .optional()?
            .unwrap_or_default();

        Ok(SeederProfile {
            peer: peer.to_string(),
            bonus_balance,
            reputation,
            confirmed_bytes,
            rank,
            today_bytes: today.0,
            today_bonus: today.1,
            today_reputation: today.2,
        })
    }

    /// Local leaderboard: reputation first, useful bytes as tie-breaker.
    pub fn leaderboard(&self, limit: u32) -> Result<Vec<LeaderboardEntry>, StoreError> {
        if limit == 0 {
            return Ok(vec![]);
        }
        let mut stmt = self.conn.prepare(
            "SELECT peer, bonus_balance, reputation, confirmed_bytes
             FROM seeder_stats
             ORDER BY reputation DESC, confirmed_bytes DESC, peer ASC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)? as u64,
                row.get::<_, i64>(2)? as u64,
                row.get::<_, i64>(3)? as u64,
            ))
        })?;
        Ok(rows
            .enumerate()
            .map(|(index, row)| {
                let (peer, bonus_balance, reputation, confirmed_bytes) = row?;
                Ok(LeaderboardEntry {
                    rank: index as u64 + 1,
                    peer,
                    bonus_balance,
                    reputation,
                    confirmed_bytes,
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?)
    }

    /// Reputation snapshot used to prioritize candidate seeders without
    /// holding the SQLite lock across asynchronous network operations.
    pub fn reputations(&self) -> Result<HashMap<String, u64>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT peer, reputation FROM seeder_stats")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
        })?;
        Ok(rows.collect::<Result<HashMap<_, _>, _>>()?)
    }

    /// Recent reward ledger entries for one seeder (newest first).
    pub fn reward_history(&self, peer: &str, limit: u32) -> Result<Vec<Reward>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT credited_bytes, bonus, reputation FROM bonus_ledger
             WHERE peer = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![peer, limit as i64], |row| {
            Ok(Reward {
                credited_bytes: row.get::<_, i64>(0)? as u64,
                bonus: row.get::<_, i64>(1)? as u64,
                reputation: row.get::<_, i64>(2)? as u64,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Current UTC day exposed for callers that display daily limits.
    pub fn current_reward_day() -> u64 {
        now_ms() / MILLISECONDS_PER_DAY
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use growl_econ::ReceiptDraft;
    use libp2p_identity::{Keypair, PeerId};

    const MIB: u64 = 1024 * 1024;
    const DAY: u64 = 20_000 * MILLISECONDS_PER_DAY;

    fn peer(key: &Keypair) -> String {
        PeerId::from_public_key(&key.public()).to_string()
    }

    fn receipt(
        seeder: &Keypair,
        downloader: &Keypair,
        chunk_index: u64,
        bytes: u64,
        timestamp_ms: u64,
    ) -> Receipt {
        Receipt::sign(
            ReceiptDraft {
                root_hash: "ab".repeat(32),
                chunk_index,
                chunk_hash: "cd".repeat(32),
                bytes,
                seeder_peer: peer(seeder),
                timestamp_ms,
            },
            downloader,
        )
        .unwrap()
    }

    #[test]
    fn accrual_accumulates_and_duplicate_is_idempotent() {
        let store = Store::open_in_memory().unwrap();
        let seeder = Keypair::generate_ed25519();
        let downloader = Keypair::generate_ed25519();
        let seeder_peer = peer(&seeder);

        let first = receipt(&seeder, &downloader, 0, MIB / 2, DAY);
        first.verify().unwrap();
        let outcome = store
            .record_receipt_with_reward(&first, ReceiptDirection::Received)
            .unwrap();
        assert_eq!(outcome.reward.bonus, 0);

        let second = receipt(&seeder, &downloader, 1, MIB / 2, DAY + 1);
        let outcome = store
            .record_receipt_with_reward(&second, ReceiptDirection::Received)
            .unwrap();
        assert_eq!(outcome.reward.bonus, 1);
        assert_eq!(outcome.reward.credited_bytes, MIB / 2);

        let duplicate = store
            .record_receipt_with_reward(&second, ReceiptDirection::Received)
            .unwrap();
        assert!(duplicate.duplicate);
        assert_eq!(duplicate.receipt_id, outcome.receipt_id);
        assert_eq!(duplicate.reward, Reward::default());

        let profile = store.seeder_profile_at(&seeder_peer, receipt_day(DAY)).unwrap();
        assert_eq!(profile.bonus_balance, 1);
        assert_eq!(profile.confirmed_bytes, MIB);
        assert_eq!(profile.today_bytes, MIB);
        assert_eq!(profile.rank, Some(1));
        assert_eq!(store.reward_history(&seeder_peer, 10).unwrap().len(), 2);
    }

    #[test]
    fn per_downloader_and_daily_caps_survive_storage() {
        let store = Store::open_in_memory().unwrap();
        let seeder = Keypair::generate_ed25519();
        let downloader = Keypair::generate_ed25519();
        let seeder_peer = peer(&seeder);
        let policy = BonusPolicy::default();

        let huge = receipt(&seeder, &downloader, 0, 2 * 1024 * MIB, DAY);
        let outcome = store
            .record_receipt_with_reward(&huge, ReceiptDirection::Received)
            .unwrap();
        assert_eq!(
            outcome.reward.credited_bytes,
            policy.max_bytes_per_downloader_per_day
        );
        assert_eq!(outcome.reward.bonus, 100);
        assert_eq!(outcome.reward.reputation, 25);

        let ignored = receipt(&seeder, &downloader, 1, MIB, DAY + 1);
        let outcome = store
            .record_receipt_with_reward(&ignored, ReceiptDirection::Received)
            .unwrap();
        assert_eq!(outcome.reward, Reward::default());

        // A different downloader can contribute bytes, but daily reward caps
        // remain exhausted for this seeder.
        let other = Keypair::generate_ed25519();
        let next = receipt(&seeder, &other, 2, 32 * MIB, DAY + 2);
        let outcome = store
            .record_receipt_with_reward(&next, ReceiptDirection::Received)
            .unwrap();
        assert_eq!(outcome.reward.credited_bytes, 32 * MIB);
        assert_eq!(outcome.reward.bonus, 0);
        assert_eq!(outcome.reward.reputation, 0);

        let profile = store.seeder_profile_at(&seeder_peer, receipt_day(DAY)).unwrap();
        assert_eq!(profile.bonus_balance, 100);
        assert_eq!(profile.reputation, 25);
        assert_eq!(profile.today_bonus, 100);
        assert_eq!(profile.today_reputation, 25);
    }

    #[test]
    fn new_utc_day_resets_limits() {
        let store = Store::open_in_memory().unwrap();
        let seeder = Keypair::generate_ed25519();
        let downloader = Keypair::generate_ed25519();
        let seeder_peer = peer(&seeder);

        for (chunk, timestamp) in [(0, DAY), (1, DAY + MILLISECONDS_PER_DAY)] {
            let receipt = receipt(&seeder, &downloader, chunk, 1024 * MIB, timestamp);
            let outcome = store
                .record_receipt_with_reward(&receipt, ReceiptDirection::Issued)
                .unwrap();
            assert_eq!(outcome.reward.bonus, 100);
            assert_eq!(outcome.reward.reputation, 25);
        }
        let profile = store.seeder_profile_at(&seeder_peer, receipt_day(DAY)).unwrap();
        assert_eq!(profile.bonus_balance, 200);
        assert_eq!(profile.reputation, 50);
        assert_eq!(profile.today_bonus, 100);
    }

    #[test]
    fn leaderboard_is_ordered_and_exposes_reputation_snapshot() {
        let store = Store::open_in_memory().unwrap();
        let low = Keypair::generate_ed25519();
        let high = Keypair::generate_ed25519();
        let downloader = Keypair::generate_ed25519();

        for (seeder, bytes) in [(&low, 16 * MIB), (&high, 32 * MIB)] {
            let receipt = receipt(seeder, &downloader, 0, bytes, DAY);
            store
                .record_receipt_with_reward(&receipt, ReceiptDirection::Issued)
                .unwrap();
        }

        let board = store.leaderboard(10).unwrap();
        assert_eq!(board.len(), 2);
        assert_eq!(board[0].peer, peer(&high));
        assert_eq!(board[0].reputation, 2);
        assert_eq!(board[1].peer, peer(&low));
        assert_eq!(store.leaderboard(0).unwrap().len(), 0);

        let reputations = store.reputations().unwrap();
        assert_eq!(reputations[&peer(&high)], 2);
        assert_eq!(reputations[&peer(&low)], 1);
    }
}
