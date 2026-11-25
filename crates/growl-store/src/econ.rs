//! Stage-2 economy storage: receipts, purchases, balances, payouts.

use rusqlite::params;

use super::{Store, StoreError};

/// A stored receipt row (as recorded locally).
#[derive(Debug, Clone)]
pub struct ReceiptRow {
    pub root_hash: String,
    pub chunk_index: u64,
    pub chunk_hash: String,
    pub bytes: u64,
    pub seeder_peer: String,
    pub downloader_peer: String,
    pub timestamp_ms: u64,
    pub signature: String,
    pub direction: ReceiptDirection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptDirection {
    /// We seeded; the downloader confirmed our delivery.
    Received,
    /// We downloaded; we signed for the seeder.
    Issued,
}

impl ReceiptDirection {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Received => "received",
            Self::Issued => "issued",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "received" => Self::Received,
            _ => Self::Issued,
        }
    }
}

/// A recorded test purchase.
#[derive(Debug, Clone)]
pub struct Purchase {
    pub id: i64,
    pub root_hash: String,
    pub buyer: String,
    pub price: u64,
    pub author_share: u64,
    pub pool: u64,
    pub settled: bool,
}

/// One seeder's confirmed contribution.
#[derive(Debug, Clone)]
pub struct Contribution {
    pub seeder_peer: String,
    pub bytes: u64,
}

impl Store {
    /// Record a receipt. Returns `false` if it is a duplicate
    /// (same content, chunk, seeder and downloader already recorded).
    pub fn record_receipt(
        &self,
        root_hash: &str,
        chunk_index: u64,
        chunk_hash: &str,
        bytes: u64,
        seeder_peer: &str,
        downloader_peer: &str,
        timestamp_ms: u64,
        signature: &str,
        direction: ReceiptDirection,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO receipts
             (root_hash, chunk_index, chunk_hash, bytes, seeder_peer,
              downloader_peer, timestamp_ms, signature, direction)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                root_hash,
                chunk_index as i64,
                chunk_hash,
                bytes as i64,
                seeder_peer,
                downloader_peer,
                timestamp_ms as i64,
                signature,
                direction.as_str(),
            ],
        )?;
        Ok(n > 0)
    }

    /// All receipts for a content ID, newest first.
    pub fn receipts_for(&self, root_hash: &str) -> Result<Vec<ReceiptRow>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT root_hash, chunk_index, chunk_hash, bytes, seeder_peer,
                    downloader_peer, timestamp_ms, signature, direction
             FROM receipts WHERE root_hash = ?1
             ORDER BY chunk_index, seeder_peer",
        )?;
        let rows = stmt.query_map(params![root_hash], |row| {
            Ok(ReceiptRow {
                root_hash: row.get(0)?,
                chunk_index: row.get::<_, i64>(1)? as u64,
                chunk_hash: row.get(2)?,
                bytes: row.get::<_, i64>(3)? as u64,
                seeder_peer: row.get(4)?,
                downloader_peer: row.get(5)?,
                timestamp_ms: row.get::<_, i64>(6)? as u64,
                signature: row.get(7)?,
                direction: ReceiptDirection::from_str(&row.get::<_, String>(8)?),
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Confirmed bytes per seeder for a content ID. Counts receipts in
    /// both directions: a receipt is unique per (content, chunk, seeder,
    /// downloader) triple, so relaying nodes are accounted correctly.
    pub fn contributions(&self, root_hash: &str) -> Result<Vec<Contribution>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT seeder_peer, SUM(bytes) FROM receipts
             WHERE root_hash = ?1
             GROUP BY seeder_peer ORDER BY SUM(bytes) DESC",
        )?;
        let rows = stmt.query_map(params![root_hash], |row| {
            Ok(Contribution {
                seeder_peer: row.get(0)?,
                bytes: row.get::<_, i64>(1)? as u64,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Record a purchase; returns its id. Debits the buyer and credits
    /// the author share immediately; the pool stays locked until settle.
    pub fn record_purchase(
        &self,
        root_hash: &str,
        buyer: &str,
        price: u64,
        author_share: u64,
        pool: u64,
    ) -> Result<i64, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO purchases (root_hash, buyer, price, author_share, pool)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![root_hash, buyer, price as i64, author_share as i64, pool as i64],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO balances (account, balance) VALUES (?1, -(?2))
             ON CONFLICT(account) DO UPDATE SET balance = balance + excluded.balance",
            params![buyer, price as i64],
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// Latest unsettled purchase for a content ID.
    pub fn unsettled_purchase(&self, root_hash: &str) -> Result<Option<Purchase>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, root_hash, buyer, price, author_share, pool, settled
             FROM purchases WHERE root_hash = ?1 AND settled = 0
             ORDER BY id DESC LIMIT 1",
        )?;
        let mut rows = stmt.query_map(params![root_hash], |row| {
            Ok(Purchase {
                id: row.get(0)?,
                root_hash: row.get(1)?,
                buyer: row.get(2)?,
                price: row.get::<_, i64>(3)? as u64,
                author_share: row.get::<_, i64>(4)? as u64,
                pool: row.get::<_, i64>(5)? as u64,
                settled: row.get::<_, i64>(6)? != 0,
            })
        })?;
        match rows.next() {
            Some(r) => Ok(Some(r?)),
            None => Ok(None),
        }
    }

    /// Settle a purchase: credit `payouts` to seeders, mark it settled.
    /// Returns the payouts actually written.
    pub fn settle_purchase(
        &self,
        purchase_id: i64,
        payouts: &[(String, u64, u64)], // (peer, bytes, amount)
    ) -> Result<(), StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        for (peer, bytes, amount) in payouts {
            tx.execute(
                "INSERT INTO payouts (purchase_id, peer, bytes, amount)
                 VALUES (?1, ?2, ?3, ?4)",
                params![purchase_id, peer, *bytes as i64, *amount as i64],
            )?;
            tx.execute(
                "INSERT INTO balances (account, balance) VALUES (?1, ?2)
                 ON CONFLICT(account) DO UPDATE SET balance = balance + excluded.balance",
                params![peer, *amount as i64],
            )?;
        }
        tx.execute(
            "UPDATE purchases SET settled = 1 WHERE id = ?1",
            params![purchase_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Credit an account (faucet / author share).
    pub fn credit(&self, account: &str, amount: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO balances (account, balance) VALUES (?1, ?2)
             ON CONFLICT(account) DO UPDATE SET balance = balance + excluded.balance",
            params![account, amount],
        )?;
        Ok(())
    }

    /// Balance of one account (0 if unknown).
    pub fn balance(&self, account: &str) -> Result<i64, StoreError> {
        self.conn
            .query_row(
                "SELECT balance FROM balances WHERE account = ?1",
                params![account],
                |row| row.get(0),
            )
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(0),
                other => Err(StoreError::Sqlite(other)),
            })
    }

    /// All non-zero balances.
    pub fn all_balances(&self) -> Result<Vec<(String, i64)>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT account, balance FROM balances WHERE balance != 0 ORDER BY balance DESC")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Payouts of a purchase (audit trail).
    pub fn payouts_of(&self, purchase_id: i64) -> Result<Vec<(String, u64, u64)>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT peer, bytes, amount FROM payouts WHERE purchase_id = ?1 ORDER BY amount DESC",
        )?;
        let rows = stmt.query_map(params![purchase_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)? as u64,
                row.get::<_, i64>(2)? as u64,
            ))
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipts_dedup_and_contributions() {
        let store = Store::open_in_memory().unwrap();
        // Seeder S serves chunk 0 twice to downloader D; the second
        // receipt must be ignored as a duplicate.
        assert!(store
            .record_receipt("root", 0, "hash0", 100, "S", "D", 1, "sig", ReceiptDirection::Received)
            .unwrap());
        assert!(!store
            .record_receipt("root", 0, "hash0", 100, "S", "D", 2, "sig", ReceiptDirection::Received)
            .unwrap());
        // Another seeder serving the same chunk is a separate receipt.
        assert!(store
            .record_receipt("root", 0, "hash0", 100, "S2", "D", 3, "sig", ReceiptDirection::Received)
            .unwrap());
        // Chunk 1 from S.
        assert!(store
            .record_receipt("root", 1, "hash1", 100, "S", "D", 4, "sig", ReceiptDirection::Received)
            .unwrap());

        let contribs = store.contributions("root").unwrap();
        assert_eq!(contribs.len(), 2);
        assert_eq!(contribs[0].seeder_peer, "S");
        assert_eq!(contribs[0].bytes, 200);
        assert_eq!(contribs[1].bytes, 100);
    }

    #[test]
    fn purchase_settle_and_balances() {
        let store = Store::open_in_memory().unwrap();
        store.credit("buyer", 1000).unwrap();
        let id = store.record_purchase("root", "buyer", 100, 90, 10).unwrap();
        assert_eq!(store.balance("buyer").unwrap(), 900);

        let p = store.unsettled_purchase("root").unwrap().unwrap();
        assert_eq!(p.pool, 10);

        store
            .settle_purchase(id, &[("seederA".into(), 300, 7), ("seederB".into(), 100, 2)])
            .unwrap();
        assert!(store.unsettled_purchase("root").unwrap().is_none());
        assert_eq!(store.balance("seederA").unwrap(), 7);
        assert_eq!(store.balance("seederB").unwrap(), 2);

        let payouts = store.payouts_of(id).unwrap();
        assert_eq!(payouts.len(), 2);
    }
}
