use std::path::Path;

use growl_auth::{Profile, WalletNetwork};
use rand::{rngs::OsRng, RngCore};
use rusqlite::{params, Connection, OptionalExtension};

use crate::evm::normalize_address;
use crate::model::*;
use crate::ton::{external_message_hash, normalize_ton_address};

const SCHEMA: &str = r#"
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS web3_purchases (
    id                     TEXT PRIMARY KEY,
    profile_id             TEXT NOT NULL,
    product_id             TEXT NOT NULL,
    product_title          TEXT NOT NULL,
    network                TEXT NOT NULL CHECK (network IN ('evm', 'ton')),
    chain_id               INTEGER NOT NULL,
    asset                  TEXT NOT NULL,
    amount                 TEXT NOT NULL,
    price_usd_micros       INTEGER NOT NULL,
    buyer_address          TEXT NOT NULL,
    seller_address         TEXT NOT NULL,
    payment_contract       TEXT NOT NULL,
    token_address          TEXT NOT NULL,
    status                 TEXT NOT NULL CHECK (status IN ('awaiting_payment', 'submitted', 'confirming', 'confirmed', 'failed', 'expired')),
    submission_ref         TEXT,
    tx_hash                TEXT,
    block_number           INTEGER,
    confirmations          INTEGER NOT NULL DEFAULT 0,
    required_confirmations INTEGER NOT NULL,
    created_at_ms          INTEGER NOT NULL,
    expires_at_ms          INTEGER NOT NULL,
    confirmed_at_ms        INTEGER,
    failure_reason         TEXT,
    UNIQUE(network, chain_id, submission_ref),
    UNIQUE(network, chain_id, tx_hash)
);
CREATE INDEX IF NOT EXISTS idx_web3_purchases_profile
    ON web3_purchases(profile_id, created_at_ms DESC);
CREATE INDEX IF NOT EXISTS idx_web3_purchases_pending
    ON web3_purchases(status, expires_at_ms);

CREATE TABLE IF NOT EXISTS web3_licenses (
    id            TEXT PRIMARY KEY,
    purchase_id   TEXT NOT NULL UNIQUE REFERENCES web3_purchases(id),
    profile_id    TEXT NOT NULL,
    product_id    TEXT NOT NULL,
    network       TEXT NOT NULL,
    chain_id      INTEGER NOT NULL,
    tx_hash       TEXT NOT NULL,
    issued_at_ms  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_web3_licenses_profile
    ON web3_licenses(profile_id, product_id);

CREATE TABLE IF NOT EXISTS web3_purchase_peers (
    purchase_id     TEXT PRIMARY KEY REFERENCES web3_purchases(id),
    downloader_peer TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS web3_settlement_batches (
    id              INTEGER PRIMARY KEY,
    network         TEXT NOT NULL CHECK (network IN ('evm', 'ton')),
    status          TEXT NOT NULL CHECK (status IN ('pending', 'submitted', 'confirmed', 'failed')),
    transaction_ref TEXT,
    failure_reason  TEXT,
    created_at_ms   INTEGER NOT NULL,
    submitted_at_ms INTEGER,
    confirmed_at_ms INTEGER
);

CREATE TABLE IF NOT EXISTS web3_transfer_confirmations (
    id                INTEGER PRIMARY KEY,
    purchase_id       TEXT NOT NULL REFERENCES web3_purchases(id),
    chunk_index       INTEGER NOT NULL,
    chunk_hash        TEXT NOT NULL,
    bytes             INTEGER NOT NULL,
    seeder_peer       TEXT NOT NULL,
    seeder_account    TEXT NOT NULL,
    attestation_json  TEXT NOT NULL,
    merkle_proof_json TEXT NOT NULL,
    status            TEXT NOT NULL CHECK (status IN ('pending', 'submitted', 'confirmed')),
    batch_id          INTEGER REFERENCES web3_settlement_batches(id),
    created_at_ms     INTEGER NOT NULL,
    UNIQUE(purchase_id, chunk_index)
);
CREATE INDEX IF NOT EXISTS idx_web3_confirmations_pending
    ON web3_transfer_confirmations(status, batch_id, id);
CREATE INDEX IF NOT EXISTS idx_web3_confirmations_batch
    ON web3_transfer_confirmations(batch_id);

CREATE TABLE IF NOT EXISTS web3_settlement_reports (
    purchase_id     TEXT PRIMARY KEY REFERENCES web3_purchases(id),
    report_root     TEXT NOT NULL UNIQUE,
    report_json     TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN ('prepared', 'submitted', 'confirmed')),
    transaction_ref TEXT,
    failure_reason  TEXT,
    created_at_ms   INTEGER NOT NULL,
    submitted_at_ms INTEGER,
    confirmed_at_ms INTEGER
);
CREATE INDEX IF NOT EXISTS idx_web3_settlement_reports_status
    ON web3_settlement_reports(status, created_at_ms);
"#;

pub struct PaymentStore {
    pub(crate) conn: Connection,
}

impl PaymentStore {
    pub fn open(path: &Path) -> Result<Self, PaymentError> {
        if let Some(parent) = path.parent() { std::fs::create_dir_all(parent)?; }
        Self::from_connection(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self, PaymentError> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(conn: Connection) -> Result<Self, PaymentError> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(SCHEMA)?;
        migrate_chunk_uniqueness(&conn)?;
        Ok(Self { conn })
    }

    pub fn create_purchase(
        &self,
        profile: &Profile,
        product: &PaymentProduct,
        network: PaymentNetwork,
        buyer_address: &str,
        config: &PaymentConfig,
    ) -> Result<Purchase, PaymentError> {
        if product.price_usd_micros == 0 || product.root_hash.len() != 64
            || hex::decode(&product.root_hash).is_err() || product.title.trim().is_empty()
        {
            return Err(PaymentError::InvalidRequest("invalid product or price".to_owned()));
        }
        let product_id = product.root_hash.to_lowercase();
        let owned: Option<i64> = self.conn.query_row(
            "SELECT 1 FROM web3_licenses WHERE profile_id = ?1 AND product_id = ?2 LIMIT 1",
            params![profile.id, product_id],
            |row| row.get(0),
        ).optional()?;
        if owned.is_some() {
            return Err(PaymentError::InvalidRequest("product is already owned by this profile".to_owned()));
        }
        let chain_id = match network {
            PaymentNetwork::Evm => BASE_CHAIN_ID,
            PaymentNetwork::Ton => config.ton_chain_id,
        };
        let amount = match network {
            PaymentNetwork::Evm => product.price_usd_micros.to_string(),
            PaymentNetwork::Ton => config.ton_amount(product.price_usd_micros)?.to_string(),
        };
        let buyer_address = match network {
            PaymentNetwork::Evm => normalize_address(buyer_address)?,
            PaymentNetwork::Ton => normalize_ton_address(buyer_address)?,
        };
        profile.wallets.iter().find(|wallet| {
            let network_matches = match (network, wallet.network) {
                (PaymentNetwork::Evm, WalletNetwork::Evm) => true,
                (PaymentNetwork::Ton, WalletNetwork::Ton) => wallet.chain_id == chain_id,
                _ => false,
            };
            network_matches && match network {
                PaymentNetwork::Evm => normalize_address(&wallet.address)
                    .map(|address| address == buyer_address),
                PaymentNetwork::Ton => normalize_ton_address(&wallet.address)
                    .map(|address| address == buyer_address),
            }.unwrap_or(false)
        }).ok_or_else(|| PaymentError::InvalidRequest(format!(
            "selected {} address is not linked to this profile", network.as_str()
        )))?;
        let seller_address = match network {
            PaymentNetwork::Evm => normalize_address(&config.seller(network)?)?,
            PaymentNetwork::Ton => normalize_ton_address(&config.seller(network)?)?,
        };
        let payment_contract = match network {
            PaymentNetwork::Evm => normalize_address(&config.contract(network)?)?,
            PaymentNetwork::Ton => normalize_ton_address(&config.contract(network)?)?,
        };
        let token_address = match network {
            PaymentNetwork::Evm => normalize_address(&config.evm_usdc_address)?,
            PaymentNetwork::Ton if config.ton_asset == TonAsset::NativeTon => String::new(),
            PaymentNetwork::Ton => normalize_ton_address(&config.ton_usdt_master)?,
        };
        let now = now_ms()?;
        let purchase = Purchase {
            id: random_hex(32),
            profile_id: profile.id.clone(),
            product_id,
            product_title: product.title.trim().to_owned(),
            network,
            chain_id,
            asset: match network {
                PaymentNetwork::Evm => "USDC",
                PaymentNetwork::Ton if config.ton_asset == TonAsset::NativeTon => "TON",
                PaymentNetwork::Ton if chain_id == -3 => "USDTT",
                PaymentNetwork::Ton => "USDT",
            }.to_owned(),
            amount,
            price_usd_micros: product.price_usd_micros,
            buyer_address,
            seller_address,
            payment_contract,
            token_address,
            status: PaymentStatus::AwaitingPayment,
            submission_ref: None,
            tx_hash: None,
            block_number: None,
            confirmations: 0,
            required_confirmations: match network {
                PaymentNetwork::Evm => config.evm_required_confirmations.max(1),
                PaymentNetwork::Ton => 1,
            },
            created_at_ms: now,
            expires_at_ms: now.saturating_add(config.quote_ttl_ms),
            confirmed_at_ms: None,
            failure_reason: None,
            license: None,
        };
        self.conn.execute(
            "INSERT INTO web3_purchases (
                id, profile_id, product_id, product_title, network, chain_id, asset, amount,
                price_usd_micros, buyer_address, seller_address, payment_contract, token_address,
                status, required_confirmations, created_at_ms, expires_at_ms
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,'awaiting_payment',?14,?15,?16)",
            params![
                purchase.id, purchase.profile_id, purchase.product_id, purchase.product_title,
                purchase.network.as_str(), purchase.chain_id, purchase.asset, purchase.amount,
                purchase.price_usd_micros, purchase.buyer_address, purchase.seller_address,
                purchase.payment_contract, purchase.token_address, purchase.required_confirmations,
                purchase.created_at_ms, purchase.expires_at_ms,
            ],
        )?;
        Ok(purchase)
    }

    pub fn get_purchase(&self, id: &str, profile_id: &str) -> Result<Purchase, PaymentError> {
        let mut purchase = purchase_by_id(&self.conn, id)?;
        if purchase.profile_id != profile_id { return Err(PaymentError::Unauthorized); }
        if purchase.status == PaymentStatus::AwaitingPayment && purchase.expires_at_ms <= now_ms()? {
            self.conn.execute(
                "UPDATE web3_purchases SET status = 'expired' WHERE id = ?1 AND status = 'awaiting_payment'",
                [id],
            )?;
            purchase.status = PaymentStatus::Expired;
        }
        purchase.license = license_for_purchase(&self.conn, id)?;
        Ok(purchase)
    }

    pub fn list_purchases(&self, profile_id: &str) -> Result<Vec<Purchase>, PaymentError> {
        let now = now_ms()?;
        self.conn.execute(
            "UPDATE web3_purchases SET status = 'expired'
             WHERE profile_id = ?1 AND status = 'awaiting_payment' AND expires_at_ms <= ?2",
            params![profile_id, now],
        )?;
        let mut statement = self.conn.prepare(
            "SELECT id FROM web3_purchases WHERE profile_id = ?1 ORDER BY created_at_ms DESC LIMIT 100",
        )?;
        let ids = statement.query_map([profile_id], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        ids.into_iter().map(|id| self.get_purchase(&id, profile_id)).collect()
    }

    pub fn record_submission(
        &self,
        id: &str,
        profile_id: &str,
        transaction: &str,
    ) -> Result<Purchase, PaymentError> {
        let purchase = self.get_purchase(id, profile_id)?;
        let submission_ref = match purchase.network {
            PaymentNetwork::Evm => normalize_tx_hash(transaction)?,
            PaymentNetwork::Ton => external_message_hash(transaction)?,
        };
        if purchase.status == PaymentStatus::Confirmed {
            if purchase.submission_ref.as_deref() == Some(&submission_ref) { return Ok(purchase); }
            return Err(PaymentError::InvalidRequest("purchase is already confirmed".to_owned()));
        }
        if !matches!(purchase.status, PaymentStatus::AwaitingPayment | PaymentStatus::Submitted | PaymentStatus::Confirming) {
            return Err(PaymentError::InvalidRequest("purchase no longer accepts a transaction".to_owned()));
        }
        if purchase.expires_at_ms <= now_ms()? { return Err(PaymentError::QuoteExpired); }
        if let Some(existing) = &purchase.submission_ref {
            if existing != &submission_ref {
                return Err(PaymentError::InvalidRequest("a different transaction is already attached".to_owned()));
            }
        }
        let result = self.conn.execute(
            "UPDATE web3_purchases SET submission_ref = ?3, status = 'submitted', confirmations = 0,
             failure_reason = NULL WHERE id = ?1 AND profile_id = ?2",
            params![id, profile_id, submission_ref],
        );
        match result {
            Ok(_) => self.get_purchase(id, profile_id),
            Err(rusqlite::Error::SqliteFailure(error, _)) if error.code == rusqlite::ErrorCode::ConstraintViolation => {
                Err(PaymentError::TransactionAlreadyUsed)
            }
            Err(error) => Err(error.into()),
        }
    }

    pub fn apply_verification(
        &self,
        id: &str,
        profile_id: &str,
        verification: Verification,
    ) -> Result<Purchase, PaymentError> {
        let purchase = self.get_purchase(id, profile_id)?;
        if purchase.status == PaymentStatus::Confirmed { return Ok(purchase); }
        if purchase.submission_ref.is_none() {
            return Err(PaymentError::InvalidRequest("transaction has not been submitted".to_owned()));
        }
        match verification {
            Verification::Pending { confirmations } => {
                let status = if confirmations > 0 { PaymentStatus::Confirming } else { PaymentStatus::Submitted };
                self.conn.execute(
                    "UPDATE web3_purchases SET status = ?3, confirmations = ?4 WHERE id = ?1 AND profile_id = ?2",
                    params![id, profile_id, status.as_str(), confirmations as i64],
                )?;
            }
            Verification::Failed(reason) => {
                self.conn.execute(
                    "UPDATE web3_purchases SET status = 'failed', failure_reason = ?3 WHERE id = ?1 AND profile_id = ?2",
                    params![id, profile_id, reason],
                )?;
            }
            Verification::Confirmed { tx_hash, block_number, confirmations } => {
                let now = now_ms()?;
                let license_id = random_hex(16);
                let tx = self.conn.unchecked_transaction()?;
                let changed = tx.execute(
                    "UPDATE web3_purchases SET status = 'confirmed', tx_hash = ?3, block_number = ?4,
                     confirmations = ?5, confirmed_at_ms = ?6, failure_reason = NULL
                     WHERE id = ?1 AND profile_id = ?2 AND status IN ('submitted', 'confirming')",
                    params![id, profile_id, tx_hash, block_number.map(|v| v as i64), confirmations as i64, now],
                );
                if let Err(rusqlite::Error::SqliteFailure(error, _)) = &changed {
                    if error.code == rusqlite::ErrorCode::ConstraintViolation {
                        return Err(PaymentError::TransactionAlreadyUsed);
                    }
                }
                let changed = changed?;
                if changed == 0 {
                    return Err(PaymentError::InvalidRequest("purchase cannot be confirmed in its current state".to_owned()));
                }
                tx.execute(
                    "INSERT INTO web3_licenses
                     (id, purchase_id, profile_id, product_id, network, chain_id, tx_hash, issued_at_ms)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
                     ON CONFLICT(purchase_id) DO NOTHING",
                    params![license_id, purchase.id, purchase.profile_id, purchase.product_id,
                        purchase.network.as_str(), purchase.chain_id, tx_hash, now],
                )?;
                tx.commit()?;
            }
        }
        self.get_purchase(id, profile_id)
    }
}

fn migrate_chunk_uniqueness(conn: &Connection) -> Result<(), PaymentError> {
    let mut indexes = conn.prepare("PRAGMA index_list('web3_transfer_confirmations')")?;
    let unique_indexes = indexes.query_map([], |row| {
        Ok((row.get::<_, String>(1)?, row.get::<_, String>(3)?))
    })?.collect::<Result<Vec<_>, _>>()?;
    let mut legacy_hash_unique = false;
    for (name, origin) in unique_indexes {
        if origin != "u" { continue; }
        let mut columns = conn.prepare(&format!("PRAGMA index_info('{name}')"))?;
        let names = columns.query_map([], |row| row.get::<_, String>(2))?
            .collect::<Result<Vec<_>, _>>()?;
        if names == ["purchase_id", "chunk_hash"] {
            legacy_hash_unique = true;
        }
    }
    if !legacy_hash_unique { return Ok(()); }
    conn.execute_batch(r#"
        BEGIN IMMEDIATE;
        ALTER TABLE web3_transfer_confirmations RENAME TO web3_transfer_confirmations_hash_unique;
        CREATE TABLE web3_transfer_confirmations (
            id                INTEGER PRIMARY KEY,
            purchase_id       TEXT NOT NULL REFERENCES web3_purchases(id),
            chunk_index       INTEGER NOT NULL,
            chunk_hash        TEXT NOT NULL,
            bytes             INTEGER NOT NULL,
            seeder_peer       TEXT NOT NULL,
            seeder_account    TEXT NOT NULL,
            attestation_json  TEXT NOT NULL,
            merkle_proof_json TEXT NOT NULL,
            status            TEXT NOT NULL CHECK (status IN ('pending', 'submitted', 'confirmed')),
            batch_id          INTEGER REFERENCES web3_settlement_batches(id),
            created_at_ms     INTEGER NOT NULL,
            UNIQUE(purchase_id, chunk_index)
        );
        INSERT INTO web3_transfer_confirmations
            SELECT * FROM web3_transfer_confirmations_hash_unique;
        DROP TABLE web3_transfer_confirmations_hash_unique;
        CREATE INDEX IF NOT EXISTS idx_web3_confirmations_pending
            ON web3_transfer_confirmations(status, batch_id, id);
        CREATE INDEX IF NOT EXISTS idx_web3_confirmations_batch
            ON web3_transfer_confirmations(batch_id);
        COMMIT;
    "#)?;
    Ok(())
}

pub(crate) fn purchase_by_id(conn: &Connection, id: &str) -> Result<Purchase, PaymentError> {
    conn.query_row(
        "SELECT id, profile_id, product_id, product_title, network, chain_id, asset, amount,
                price_usd_micros, buyer_address, seller_address, payment_contract, token_address,
                status, submission_ref, tx_hash, block_number, confirmations, required_confirmations,
                created_at_ms, expires_at_ms, confirmed_at_ms, failure_reason
         FROM web3_purchases WHERE id = ?1",
        [id],
        |row| {
            Ok(Purchase {
                id: row.get(0)?, profile_id: row.get(1)?, product_id: row.get(2)?,
                product_title: row.get(3)?, network: PaymentNetwork::from_str(&row.get::<_, String>(4)?)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
                chain_id: row.get(5)?, asset: row.get(6)?, amount: row.get(7)?,
                price_usd_micros: row.get(8)?, buyer_address: row.get(9)?, seller_address: row.get(10)?,
                payment_contract: row.get(11)?, token_address: row.get(12)?,
                status: PaymentStatus::from_str(&row.get::<_, String>(13)?)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
                submission_ref: row.get(14)?, tx_hash: row.get(15)?,
                block_number: row.get::<_, Option<i64>>(16)?.map(|v| v as u64),
                confirmations: row.get::<_, i64>(17)? as u64,
                required_confirmations: row.get::<_, i64>(18)? as u64,
                created_at_ms: row.get(19)?, expires_at_ms: row.get(20)?,
                confirmed_at_ms: row.get(21)?, failure_reason: row.get(22)?, license: None,
            })
        },
    ).optional()?.ok_or(PaymentError::NotFound)
}

fn license_for_purchase(conn: &Connection, purchase_id: &str) -> Result<Option<License>, PaymentError> {
    conn.query_row(
        "SELECT id, purchase_id, profile_id, product_id, network, chain_id, tx_hash, issued_at_ms
         FROM web3_licenses WHERE purchase_id = ?1",
        [purchase_id],
        |row| Ok(License {
            id: row.get(0)?, purchase_id: row.get(1)?, profile_id: row.get(2)?, product_id: row.get(3)?,
            network: PaymentNetwork::from_str(&row.get::<_, String>(4)?)
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
            chain_id: row.get(5)?, tx_hash: row.get(6)?, issued_at_ms: row.get(7)?,
        }),
    ).optional().map_err(Into::into)
}

fn normalize_tx_hash(value: &str) -> Result<String, PaymentError> {
    let value = value.trim();
    if value.len() != 66 || !value.starts_with("0x") || hex::decode(&value[2..]).is_err() {
        return Err(PaymentError::InvalidRequest("EVM transaction hash must contain 32 bytes".to_owned()));
    }
    Ok(value.to_lowercase())
}

fn random_hex(bytes: usize) -> String {
    let mut value = vec![0_u8; bytes];
    OsRng.fill_bytes(&mut value);
    hex::encode(value)
}

#[cfg(test)]
mod tests {
    use growl_auth::{Profile, WalletIdentity};
    use super::*;

    fn profile() -> Profile {
        Profile {
            id: "profile-a".to_owned(), created_at_ms: 1, settings: serde_json::json!({}),
            wallets: vec![
                WalletIdentity { network: WalletNetwork::Evm, address: format!("0x{}", "11".repeat(20)), chain_id: 1, created_at_ms: 1, last_verified_ms: 1 },
                WalletIdentity { network: WalletNetwork::Ton, address: format!("0:{}", "22".repeat(32)), chain_id: -239, created_at_ms: 1, last_verified_ms: 1 },
            ],
        }
    }

    fn config() -> PaymentConfig {
        PaymentConfig {
            evm_payment_contract: Some(format!("0x{}", "33".repeat(20))),
            ton_payment_contract: Some(format!("0:{}", "44".repeat(32))),
            evm_seller_address: Some(format!("0x{}", "55".repeat(20))),
            ton_seller_address: Some(format!("0:{}", "66".repeat(32))),
            ..PaymentConfig::default()
        }
    }

    fn product() -> PaymentProduct {
        PaymentProduct { root_hash: "ab".repeat(32), title: "Growl product".to_owned(), price_usd_micros: 4_990_000 }
    }

    #[test]
    fn purchases_and_licenses_are_independent_and_idempotent() {
        let store = PaymentStore::open_in_memory().unwrap();
        let profile = profile();
        let first = store.create_purchase(
            &profile, &product(), PaymentNetwork::Evm, &profile.wallets[0].address, &config(),
        ).unwrap();
        let second = store.create_purchase(
            &profile, &product(), PaymentNetwork::Evm, &profile.wallets[0].address, &config(),
        ).unwrap();
        assert_ne!(first.id, second.id);
        assert_eq!(first.amount, "4990000");
        let hash = format!("0x{}", "77".repeat(32));
        store.record_submission(&first.id, &profile.id, &hash).unwrap();
        let confirmed = store.apply_verification(&first.id, &profile.id, Verification::Confirmed {
            tx_hash: hash.clone(), block_number: Some(100), confirmations: 5,
        }).unwrap();
        assert_eq!(confirmed.status, PaymentStatus::Confirmed);
        assert!(store.create_purchase(
            &profile, &product(), PaymentNetwork::Evm, &profile.wallets[0].address, &config(),
        ).is_err());
        let license = confirmed.license.unwrap();
        let again = store.apply_verification(&first.id, &profile.id, Verification::Confirmed {
            tx_hash: hash, block_number: Some(100), confirmations: 6,
        }).unwrap();
        assert_eq!(again.license.unwrap().id, license.id);
        assert_eq!(store.get_purchase(&second.id, &profile.id).unwrap().status, PaymentStatus::AwaitingPayment);
        assert!(matches!(
            store.record_submission(&second.id, &profile.id, &again.tx_hash.unwrap()),
            Err(PaymentError::TransactionAlreadyUsed)
        ));
    }

    #[test]
    fn buyer_authorization_and_quote_expiry_are_enforced() {
        let store = PaymentStore::open_in_memory().unwrap();
        let profile = profile();
        let purchase = store.create_purchase(
            &profile, &product(), PaymentNetwork::Ton, &profile.wallets[1].address,
            &PaymentConfig { quote_ttl_ms: 0, ..config() },
        ).unwrap();
        assert!(matches!(store.get_purchase(&purchase.id, "other"), Err(PaymentError::Unauthorized)));
        assert_eq!(store.get_purchase(&purchase.id, &profile.id).unwrap().status, PaymentStatus::Expired);
    }

    #[test]
    fn ton_testnet_requires_a_testnet_wallet_and_records_chain_id() {
        let store = PaymentStore::open_in_memory().unwrap();
        let mut profile = profile();
        let config = PaymentConfig { ton_chain_id: -3, ..config() };
        assert!(store.create_purchase(
            &profile, &product(), PaymentNetwork::Ton, &profile.wallets[1].address, &config,
        ).is_err());

        profile.wallets[1].chain_id = -3;
        let purchase = store.create_purchase(
            &profile, &product(), PaymentNetwork::Ton, &profile.wallets[1].address, &config,
        ).unwrap();
        assert_eq!(purchase.chain_id, -3);
    }

    #[test]
    fn purchase_uses_only_the_selected_linked_address() {
        let store = PaymentStore::open_in_memory().unwrap();
        let mut profile = profile();
        let second_evm = WalletIdentity {
            network: WalletNetwork::Evm,
            address: format!("0x{}", "99".repeat(20)),
            chain_id: 8453,
            created_at_ms: 2,
            last_verified_ms: 2,
        };
        profile.wallets.push(second_evm.clone());
        let purchase = store.create_purchase(
            &profile, &product(), PaymentNetwork::Evm, &second_evm.address, &config(),
        ).unwrap();
        assert_eq!(purchase.buyer_address, second_evm.address);
        assert!(store.create_purchase(
            &profile, &product(), PaymentNetwork::Evm,
            &format!("0x{}", "aa".repeat(20)), &config(),
        ).is_err());
    }
}
