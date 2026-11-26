//! Stage-5 persistence for multi-factor reputation observations.

use std::collections::HashMap;

use growl_econ::ReputationMetrics;
use rusqlite::{params, OptionalExtension, Row, Transaction};

use super::{Store, StoreError};

/// Network failures are interrupted transfers; missing or corrupt chunks are
/// ordinary failures. Both reduce the success component, while remaining
/// separately visible for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferFailure {
    Failed,
    Interrupted,
}

impl Store {
    /// Observe a peer as online/offline. Time since the previous observation
    /// is attributed to the previous state; queries include the current span.
    pub fn observe_peer(
        &self,
        peer: &str,
        online: bool,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        ensure_reputation_row(&tx, peer, now_ms)?;
        let previous = tx
            .query_row(
                "SELECT last_observed_ms, is_online FROM seeder_reputation_stats WHERE peer = ?1",
                params![peer],
                |row| Ok((row.get::<_, i64>(0)? as u64, row.get::<_, Option<i64>>(1)?)),
            )
            .optional()?
            .unwrap_or((now_ms, None));
        let elapsed = now_ms.saturating_sub(previous.0) as i64;
        let online_elapsed = if previous.1 == Some(1) { elapsed } else { 0 };
        let offline_elapsed = if previous.1 == Some(0) { elapsed } else { 0 };
        tx.execute(
            "UPDATE seeder_reputation_stats SET
               online_ms = online_ms + ?2,
               offline_ms = offline_ms + ?3,
               last_observed_ms = ?4,
               is_online = ?5,
               updated_at_ms = ?4
             WHERE peer = ?1",
            params![peer, online_elapsed, offline_elapsed, now_ms as i64, online as i64],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Record a failed or interrupted chunk request. Calls are local
    /// observations and do not affect signed-receipt bonus accounting.
    pub fn record_transfer_failure(
        &self,
        peer: &str,
        failure: TransferFailure,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let column = match failure {
            TransferFailure::Failed => "failed_transfers",
            TransferFailure::Interrupted => "interrupted_transfers",
        };
        let tx = self.conn.unchecked_transaction()?;
        ensure_reputation_row(&tx, peer, now_ms)?;
        tx.execute(
            &format!(
                "UPDATE seeder_reputation_stats
                 SET {column} = {column} + 1, updated_at_ms = ?2 WHERE peer = ?1"
            ),
            params![peer, now_ms as i64],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Add a verified transfer timing sample. Throughput is calculated from
    /// total bytes / total time rather than from an easily skewed last sample.
    pub fn record_transfer_timing(
        &self,
        peer: &str,
        bytes: u64,
        duration_ms: u64,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        ensure_reputation_row(&tx, peer, now_ms)?;
        tx.execute(
            "UPDATE seeder_reputation_stats SET
               timed_bytes = timed_bytes + ?2,
               transfer_time_ms = transfer_time_ms + ?3,
               updated_at_ms = ?4
             WHERE peer = ?1",
            params![
                peer,
                bytes as i64,
                duration_ms.max(1) as i64,
                now_ms as i64
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Reputation inputs for one peer, including the open availability span.
    pub fn reputation_metrics_at(
        &self,
        peer: &str,
        now_ms: u64,
    ) -> Result<ReputationMetrics, StoreError> {
        self.conn
            .query_row(
                &format!("{} WHERE r.peer = ?1", METRICS_SELECT),
                params![peer],
                |row| metrics_from_row(row, now_ms),
            )
            .optional()
            .map(|metrics| metrics.unwrap_or_default())
            .map_err(StoreError::from)
    }

    /// Snapshot all known peers without keeping the SQLite lock during async
    /// network selection.
    pub fn reputation_metrics(
        &self,
        now_ms: u64,
    ) -> Result<HashMap<String, ReputationMetrics>, StoreError> {
        let mut stmt = self.conn.prepare(METRICS_SELECT)?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(12)?, metrics_from_row(row, now_ms)?))
        })?;
        Ok(rows.collect::<Result<HashMap<_, _>, _>>()?)
    }
}

/// Called in the receipt transaction after a new, verified receipt is stored.
/// Successful chunks and completed distributions therefore remain idempotent.
pub(crate) fn record_verified_transfer(
    tx: &Transaction<'_>,
    seeder_peer: &str,
    downloader_peer: &str,
    root_hash: &str,
    timestamp_ms: u64,
) -> Result<(), StoreError> {
    ensure_reputation_row(tx, seeder_peer, timestamp_ms)?;
    tx.execute(
        "UPDATE seeder_reputation_stats SET
           successful_transfers = successful_transfers + 1,
           updated_at_ms = ?2
         WHERE peer = ?1",
        params![seeder_peer, timestamp_ms as i64],
    )?;

    let total_chunks = tx.query_row(
        "SELECT COUNT(*) FROM chunks WHERE root_hash = ?1",
        params![root_hash],
        |row| Ok(row.get::<_, i64>(0)? as u64),
    )?;
    if total_chunks == 0 {
        return Ok(());
    }
    let confirmed_chunks = tx.query_row(
        "SELECT COUNT(DISTINCT chunk_index) FROM receipts
         WHERE root_hash = ?1 AND seeder_peer = ?2 AND downloader_peer = ?3",
        params![root_hash, seeder_peer, downloader_peer],
        |row| Ok(row.get::<_, i64>(0)? as u64),
    )?;
    if confirmed_chunks < total_chunks {
        return Ok(());
    }

    let inserted = tx.execute(
        "INSERT OR IGNORE INTO seeder_completed_seeds
         (seeder_peer, downloader_peer, root_hash, completed_at_ms)
         VALUES (?1, ?2, ?3, ?4)",
        params![seeder_peer, downloader_peer, root_hash, timestamp_ms as i64],
    )?;
    if inserted == 1 {
        tx.execute(
            "UPDATE seeder_reputation_stats SET completed_seeds = completed_seeds + 1
             WHERE peer = ?1",
            params![seeder_peer],
        )?;
    }
    Ok(())
}

fn ensure_reputation_row(
    tx: &Transaction<'_>,
    peer: &str,
    now_ms: u64,
) -> Result<(), rusqlite::Error> {
    tx.execute(
        "INSERT OR IGNORE INTO seeder_reputation_stats
         (peer, last_observed_ms, updated_at_ms) VALUES (?1, ?2, ?2)",
        params![peer, now_ms as i64],
    )?;
    Ok(())
}

const METRICS_SELECT: &str = r#"
    SELECT COALESCE(s.confirmed_bytes, 0),
           r.successful_transfers, r.failed_transfers, r.interrupted_transfers,
           r.timed_bytes, r.transfer_time_ms, r.completed_seeds,
           r.online_ms, r.offline_ms, r.last_observed_ms, r.is_online,
           (SELECT COUNT(DISTINCT receipts.downloader_peer) FROM receipts
            WHERE receipts.seeder_peer = r.peer),
           r.peer
    FROM seeder_reputation_stats r
    LEFT JOIN seeder_stats s ON s.peer = r.peer
"#;

fn metrics_from_row(row: &Row<'_>, now_ms: u64) -> Result<ReputationMetrics, rusqlite::Error> {
    let mut online_ms = row.get::<_, i64>(7)? as u64;
    let mut offline_ms = row.get::<_, i64>(8)? as u64;
    let last_observed_ms = row.get::<_, i64>(9)? as u64;
    let is_online = row.get::<_, Option<i64>>(10)?;
    let elapsed = now_ms.saturating_sub(last_observed_ms);
    match is_online {
        Some(1) => online_ms = online_ms.saturating_add(elapsed),
        Some(0) => offline_ms = offline_ms.saturating_add(elapsed),
        _ => {}
    }
    Ok(ReputationMetrics {
        confirmed_bytes: row.get::<_, i64>(0)? as u64,
        successful_transfers: row.get::<_, i64>(1)? as u64,
        failed_transfers: row.get::<_, i64>(2)? as u64,
        interrupted_transfers: row.get::<_, i64>(3)? as u64,
        online_ms,
        offline_ms,
        timed_bytes: row.get::<_, i64>(4)? as u64,
        transfer_time_ms: row.get::<_, i64>(5)? as u64,
        completed_seeds: row.get::<_, i64>(6)? as u64,
        unique_downloaders: row.get::<_, i64>(11)? as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn availability_accumulates_online_and_offline_time() {
        let store = Store::open_in_memory().unwrap();
        store.observe_peer("peer", true, 1_000).unwrap();
        assert_eq!(
            store.reputation_metrics_at("peer", 1_000).unwrap().online_ms,
            0
        );
        assert_eq!(
            store.reputation_metrics_at("peer", 6_000).unwrap().online_ms,
            5_000
        );

        store.observe_peer("peer", false, 6_000).unwrap();
        let metrics = store.reputation_metrics_at("peer", 11_000).unwrap();
        assert_eq!(metrics.online_ms, 5_000);
        assert_eq!(metrics.offline_ms, 5_000);
    }

    #[test]
    fn failures_and_timing_are_persistent_inputs() {
        let store = Store::open_in_memory().unwrap();
        store
            .record_transfer_failure("peer", TransferFailure::Failed, 100)
            .unwrap();
        store
            .record_transfer_failure("peer", TransferFailure::Interrupted, 101)
            .unwrap();
        store
            .record_transfer_timing("peer", 4 * 1024 * 1024, 2_000, 102)
            .unwrap();

        let metrics = store.reputation_metrics_at("peer", 102).unwrap();
        assert_eq!(metrics.failed_transfers, 1);
        assert_eq!(metrics.interrupted_transfers, 1);
        assert_eq!(metrics.timed_bytes, 4 * 1024 * 1024);
        assert_eq!(metrics.transfer_time_ms, 2_000);
        assert!(store
            .reputation_metrics(102)
            .unwrap()
            .contains_key("peer"));
    }
}
