//! Local, non-custodial wallet authentication.
//!
//! Authentication consumes a single-use SQLite challenge and never sends a
//! blockchain transaction. A session token is returned to the UI; only its
//! SHA-256 hash is persisted.

mod erc1271;
mod evm;
mod ton;

pub use erc1271::verify_erc1271;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rand::{rngs::OsRng, RngCore};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use thiserror::Error;

const CHALLENGE_TTL_MS: i64 = 5 * 60 * 1000;
const TON_CHALLENGE_TTL_MS: i64 = 10 * 60 * 1000;
const TON_CHALLENGE_TTL: Duration = Duration::from_millis(TON_CHALLENGE_TTL_MS as u64);
const SESSION_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const EVM_DOMAIN_SUFFIX: &str = " wants you to sign in with your Ethereum account:";

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS profiles (
    id            TEXT PRIMARY KEY,
    settings_json TEXT NOT NULL DEFAULT '{}',
    created_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS wallets (
    wallet_key        TEXT PRIMARY KEY,
    profile_id        TEXT NOT NULL REFERENCES profiles(id) ON DELETE CASCADE,
    network           TEXT NOT NULL CHECK (network IN ('evm', 'ton')),
    address           TEXT NOT NULL,
    chain_id          INTEGER NOT NULL,
    public_key        TEXT,
    created_at_ms     INTEGER NOT NULL,
    last_verified_ms  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_wallets_profile ON wallets(profile_id);

CREATE TABLE IF NOT EXISTS auth_challenges (
    id            TEXT PRIMARY KEY,
    network       TEXT NOT NULL CHECK (network IN ('evm', 'ton')),
    address       TEXT,
    chain_id      INTEGER,
    nonce         TEXT NOT NULL,
    message       TEXT,
    payload       TEXT,
    domain        TEXT NOT NULL,
    uri           TEXT NOT NULL,
    issued_at_ms  INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_auth_challenges_expiry
    ON auth_challenges(expires_at_ms);

CREATE TABLE IF NOT EXISTS auth_sessions (
    token_hash    TEXT PRIMARY KEY,
    profile_id    TEXT NOT NULL REFERENCES profiles(id) ON DELETE CASCADE,
    created_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_auth_sessions_profile ON auth_sessions(profile_id);
"#;

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("EVM RPC transport error: {0}")]
    EvmTransport(#[from] reqwest::Error),
    #[error("EVM RPC error: {0}")]
    EvmProvider(String),
    #[error("no ERC-1271 RPC configured for EVM chain {0}")]
    ContractVerificationUnavailable(i64),
    #[error("invalid wallet address: {0}")]
    InvalidAddress(String),
    #[error("invalid chain id")]
    InvalidChain,
    #[error("authentication challenge is unknown or already used")]
    InvalidChallenge,
    #[error("authentication challenge expired")]
    ChallengeExpired,
    #[error("invalid SIWE message")]
    InvalidMessage,
    #[error("invalid wallet signature")]
    InvalidSignature,
    #[error("invalid TON proof")]
    InvalidProof,
    #[error("invalid TON wallet state init: {0}")]
    InvalidStateInit(&'static str),
    #[error("session is unknown or expired")]
    InvalidSession,
    #[error("wallet is already linked to another profile")]
    WalletAlreadyLinked,
    #[error("system clock is before the Unix epoch")]
    InvalidClock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WalletNetwork {
    Evm,
    Ton,
}

impl WalletNetwork {
    fn as_str(self) -> &'static str {
        match self {
            Self::Evm => "evm",
            Self::Ton => "ton",
        }
    }

    fn from_str(value: &str) -> Result<Self, AuthError> {
        match value {
            "evm" => Ok(Self::Evm),
            "ton" => Ok(Self::Ton),
            _ => Err(AuthError::InvalidChallenge),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthChallenge {
    pub id: String,
    pub network: WalletNetwork,
    pub address: Option<String>,
    pub chain_id: Option<i64>,
    pub nonce: String,
    pub message: Option<String>,
    pub payload: Option<String>,
    pub domain: String,
    pub uri: String,
    pub issued_at: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TonDomain {
    pub length_bytes: u32,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TonProof {
    pub timestamp: u64,
    pub domain: TonDomain,
    pub payload: String,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TonAccount {
    pub address: String,
    pub chain: String,
    pub public_key: Option<String>,
    pub wallet_state_init: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalletIdentity {
    pub network: WalletNetwork,
    pub address: String,
    pub chain_id: i64,
    pub created_at_ms: i64,
    pub last_verified_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: String,
    pub created_at_ms: i64,
    pub wallets: Vec<WalletIdentity>,
    pub settings: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthOutcome {
    pub token: String,
    pub expires_at_ms: i64,
    pub profile: Profile,
    pub linked_existing_profile: bool,
}

/// SIWE checks completed while the local auth database was locked. The value
/// can leave the lock for ERC-1271 RPC without exposing mutable challenge data.
pub struct PreparedEvmAuth {
    pub(crate) challenge_id: String,
    pub(crate) address: String,
    pub(crate) message: String,
    pub(crate) signature: String,
    chain_id: i64,
    expires_at_ms: i64,
    link_token: Option<String>,
    eoa_valid: bool,
}

impl PreparedEvmAuth {
    pub fn chain_id(&self) -> i64 {
        self.chain_id
    }

    pub fn is_eoa_valid(&self) -> bool {
        self.eoa_valid
    }
}

/// Proof returned only by a successful independent ERC-1271 RPC check.
pub struct EvmContractProof {
    challenge_id: String,
}

struct ChallengeRecord {
    network: WalletNetwork,
    address: Option<String>,
    chain_id: Option<i64>,
    nonce: String,
    message: Option<String>,
    payload: Option<String>,
    domain: String,
    issued_at_ms: i64,
    expires_at_ms: i64,
}

pub struct AuthStore {
    conn: Connection,
    domain: String,
    uri: String,
    ton_attempt_deadlines: Mutex<HashMap<String, Instant>>,
}

impl AuthStore {
    pub fn open(path: &Path) -> Result<Self, AuthError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::from_connection(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self, AuthError> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    pub fn with_origin(mut self, domain: impl Into<String>, uri: impl Into<String>) -> Self {
        self.domain = domain.into();
        self.uri = uri.into();
        self
    }

    fn from_connection(conn: Connection) -> Result<Self, AuthError> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(SCHEMA)?;
        // A monotonic deadline belongs to one process. Pending attempts from
        // an earlier process must never become valid after an application restart.
        conn.execute("DELETE FROM auth_challenges", [])?;
        Ok(Self {
            conn,
            domain: "growl.app".to_owned(),
            uri: "https://growl.app".to_owned(),
            ton_attempt_deadlines: Mutex::new(HashMap::new()),
        })
    }

    pub fn create_evm_challenge(
        &self,
        address: &str,
        chain_id: i64,
    ) -> Result<AuthChallenge, AuthError> {
        self.create_evm_challenge_with_origin(address, chain_id, &self.domain, &self.uri)
    }

    /// Create SIWE for the actual browser origin when a local loopback bridge
    /// is required. The default application origin remains unchanged for an
    /// EIP-1193 provider discovered directly inside Growl.
    pub fn create_evm_challenge_with_origin(
        &self,
        address: &str,
        chain_id: i64,
        domain: &str,
        uri: &str,
    ) -> Result<AuthChallenge, AuthError> {
        if !matches!(chain_id, 1 | 10 | 56 | 137 | 8453 | 42161) {
            return Err(AuthError::InvalidChain);
        }
        if domain.trim().is_empty()
            || domain.chars().any(char::is_whitespace)
            || uri.chars().any(char::is_whitespace)
            || !(uri.starts_with("https://") || uri.starts_with("http://"))
        {
            return Err(AuthError::InvalidMessage);
        }
        let address = evm::normalize_address(address)?;
        let now = now_ms()?;
        self.conn.execute("DELETE FROM auth_challenges WHERE expires_at_ms <= ?1", [now])?;
        let issued = OffsetDateTime::from_unix_timestamp(now / 1000)
            .map_err(|_| AuthError::InvalidClock)?;
        let expires = issued + time::Duration::milliseconds(CHALLENGE_TTL_MS);
        let issued_at = issued.format(&Rfc3339).map_err(|_| AuthError::InvalidClock)?;
        let expires_at = expires.format(&Rfc3339).map_err(|_| AuthError::InvalidClock)?;
        let id = random_hex(16);
        let nonce = random_hex(16);
        let message = format!(
            "{domain} wants you to sign in with your Ethereum account:\n{address}\n\nGrowl authenticates your wallet without a transaction.\n\nURI: {uri}\nVersion: 1\nChain ID: {chain_id}\nNonce: {nonce}\nIssued At: {issued_at}\nExpiration Time: {expires_at}",
        );
        self.conn.execute(
            "INSERT INTO auth_challenges
             (id, network, address, chain_id, nonce, message, domain, uri, issued_at_ms, expires_at_ms)
             VALUES (?1, 'evm', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                address,
                chain_id,
                nonce,
                message,
                domain,
                uri,
                now,
                now + CHALLENGE_TTL_MS
            ],
        )?;
        Ok(AuthChallenge {
            id,
            network: WalletNetwork::Evm,
            address: Some(address),
            chain_id: Some(chain_id),
            nonce,
            message: Some(message),
            payload: None,
            domain: domain.to_owned(),
            uri: uri.to_owned(),
            issued_at,
            expires_at,
        })
    }

    pub fn create_ton_challenge(&self) -> Result<AuthChallenge, AuthError> {
        let now = now_ms()?;
        let monotonic_now = Instant::now();
        let issued = OffsetDateTime::from_unix_timestamp(now / 1000)
            .map_err(|_| AuthError::InvalidClock)?;
        let expires = issued + time::Duration::milliseconds(TON_CHALLENGE_TTL_MS);
        let id = random_hex(16);
        let nonce = random_hex(32);
        let mut deadlines = self
            .ton_attempt_deadlines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let expired_ids = deadlines
            .iter()
            .filter(|(_, deadline)| **deadline <= monotonic_now)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for expired_id in expired_ids {
            self.conn.execute(
                "DELETE FROM auth_challenges WHERE id = ?1 AND network = 'ton'",
                [&expired_id],
            )?;
            deadlines.remove(&expired_id);
        }
        self.conn.execute(
            "INSERT INTO auth_challenges
             (id, network, nonce, payload, domain, uri, issued_at_ms, expires_at_ms)
             VALUES (?1, 'ton', ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                nonce,
                nonce,
                self.domain,
                self.uri,
                now,
                now + TON_CHALLENGE_TTL_MS
            ],
        )?;
        deadlines.insert(id.clone(), monotonic_now + TON_CHALLENGE_TTL);
        drop(deadlines);
        Ok(AuthChallenge {
            id,
            network: WalletNetwork::Ton,
            address: None,
            chain_id: None,
            nonce: nonce.clone(),
            message: None,
            payload: Some(nonce),
            domain: self.domain.clone(),
            uri: self.uri.clone(),
            issued_at: issued.format(&Rfc3339).map_err(|_| AuthError::InvalidClock)?,
            expires_at: expires.format(&Rfc3339).map_err(|_| AuthError::InvalidClock)?,
        })
    }

    pub fn prepare_evm_auth(
        &self,
        challenge_id: &str,
        message: &str,
        signature: &str,
        link_token: Option<&str>,
    ) -> Result<PreparedEvmAuth, AuthError> {
        let challenge = self.challenge(challenge_id, WalletNetwork::Evm)?;
        let now = now_ms()?;
        ensure_fresh(&challenge, now)?;
        let expected_message = challenge.message.as_deref().ok_or(AuthError::InvalidMessage)?;
        if message != expected_message {
            return Err(AuthError::InvalidMessage);
        }
        let parsed = evm::parse_siwe(message)?;
        let expected_address = challenge.address.as_deref().ok_or(AuthError::InvalidChallenge)?;
        if parsed.address != expected_address
            || parsed.chain_id != challenge.chain_id.ok_or(AuthError::InvalidChallenge)?
            || parsed.nonce != challenge.nonce
            || parsed.issued_at.unix_timestamp() != challenge.issued_at_ms / 1000
            || parsed.expiration.is_none()
        {
            return Err(AuthError::InvalidMessage);
        }
        let eoa_valid = evm::recover_address(message, signature)
            .map(|recovered| recovered == expected_address)
            .unwrap_or(false);
        Ok(PreparedEvmAuth {
            challenge_id: challenge_id.to_owned(),
            address: expected_address.to_owned(),
            message: message.to_owned(),
            signature: signature.to_owned(),
            chain_id: parsed.chain_id,
            expires_at_ms: challenge.expires_at_ms,
            link_token: link_token.map(str::to_owned),
            eoa_valid,
        })
    }

    /// Complete an EOA login without network access. Smart-account callers must
    /// use `verify_erc1271` followed by `complete_evm_contract` instead.
    pub fn verify_evm(
        &self,
        challenge_id: &str,
        message: &str,
        signature: &str,
        link_token: Option<&str>,
    ) -> Result<AuthOutcome, AuthError> {
        let prepared = self.prepare_evm_auth(challenge_id, message, signature, link_token)?;
        self.complete_evm(prepared)
    }

    pub fn complete_evm(&self, prepared: PreparedEvmAuth) -> Result<AuthOutcome, AuthError> {
        if !prepared.eoa_valid {
            return Err(AuthError::InvalidSignature);
        }
        self.complete_prepared_evm(prepared)
    }

    pub fn complete_evm_contract(
        &self,
        prepared: PreparedEvmAuth,
        proof: EvmContractProof,
    ) -> Result<AuthOutcome, AuthError> {
        if proof.challenge_id != prepared.challenge_id {
            return Err(AuthError::InvalidChallenge);
        }
        self.complete_prepared_evm(prepared)
    }

    fn complete_prepared_evm(&self, prepared: PreparedEvmAuth) -> Result<AuthOutcome, AuthError> {
        let now = now_ms()?;
        if prepared.expires_at_ms <= now {
            return Err(AuthError::ChallengeExpired);
        }
        let wallet_key = format!("evm:{}", prepared.address);
        self.complete_auth(
            &prepared.challenge_id,
            wallet_key,
            WalletNetwork::Evm,
            prepared.address,
            prepared.chain_id,
            None,
            prepared.link_token.as_deref(),
            now,
        )
    }

    pub fn verify_ton(
        &self,
        challenge_id: &str,
        account: &TonAccount,
        proof: &TonProof,
        link_token: Option<&str>,
    ) -> Result<AuthOutcome, AuthError> {
        let monotonic_now = Instant::now();
        let expired = {
            let deadlines = self
                .ton_attempt_deadlines
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let deadline = deadlines.get(challenge_id).ok_or(AuthError::InvalidChallenge)?;
            monotonic_now >= *deadline
        };
        if expired {
            self.conn.execute(
                "DELETE FROM auth_challenges WHERE id = ?1 AND network = 'ton'",
                [challenge_id],
            )?;
            self.ton_attempt_deadlines
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(challenge_id);
            return Err(AuthError::ChallengeExpired);
        }

        let challenge = self.challenge(challenge_id, WalletNetwork::Ton)?;
        let now = now_ms()?;
        if !matches!(account.chain.as_str(), "-239" | "-3") {
            return Err(AuthError::InvalidChain);
        }
        // The signed timestamp is verified as part of the message, but wallet
        // and desktop clocks can differ by hours. Freshness comes from the
        // random single-use payload and this process's monotonic deadline.
        let payload = challenge.payload.as_deref().ok_or(AuthError::InvalidProof)?;
        let (address, public_key) =
            ton::verify_proof(account, &challenge.domain, payload, proof)?;
        let normalized_address = format!("{}:{}", address.workchain, hex::encode(address.hash));
        let chain_id = account.chain.parse::<i64>().map_err(|_| AuthError::InvalidChain)?;
        let wallet_key = format!("ton:{chain_id}:{normalized_address}");
        let outcome = self.complete_auth(
            challenge_id,
            wallet_key,
            WalletNetwork::Ton,
            normalized_address,
            chain_id,
            Some(public_key),
            link_token,
            now,
        )?;
        self.ton_attempt_deadlines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(challenge_id);
        Ok(outcome)
    }

    #[allow(clippy::too_many_arguments)]
    fn complete_auth(
        &self,
        challenge_id: &str,
        wallet_key: String,
        network: WalletNetwork,
        address: String,
        chain_id: i64,
        public_key: Option<String>,
        link_token: Option<&str>,
        now: i64,
    ) -> Result<AuthOutcome, AuthError> {
        let tx = self.conn.unchecked_transaction()?;
        // Consuming the nonce is the replay guard and remains atomic. TON does
        // not consult wall-clock expiry here: its deadline is monotonic and was
        // checked before verifying the wallet's signature.
        let consumed = match network {
            WalletNetwork::Ton => tx.execute(
                "DELETE FROM auth_challenges WHERE id = ?1 AND network = 'ton'",
                [challenge_id],
            )?,
            WalletNetwork::Evm => tx.execute(
                "DELETE FROM auth_challenges WHERE id = ?1 AND expires_at_ms > ?2",
                params![challenge_id, now],
            )?,
        };
        if consumed != 1 {
            return Err(AuthError::InvalidChallenge);
        }
        tx.execute(
            "DELETE FROM auth_challenges WHERE network = 'evm' AND expires_at_ms <= ?1",
            [now],
        )?;
        tx.execute("DELETE FROM auth_sessions WHERE expires_at_ms <= ?1", [now])?;

        let linked_existing_profile = link_token.is_some();
        let profile_id = if let Some(token) = link_token {
            profile_id_for_session(&tx, token, now)?.ok_or(AuthError::InvalidSession)?
        } else if let Some(profile_id) = profile_id_for_wallet(&tx, &wallet_key)? {
            profile_id
        } else {
            let profile_id = random_hex(16);
            tx.execute(
                "INSERT INTO profiles (id, created_at_ms) VALUES (?1, ?2)",
                params![profile_id, now],
            )?;
            profile_id
        };

        if let Some(owner) = profile_id_for_wallet(&tx, &wallet_key)? {
            if owner != profile_id {
                return Err(AuthError::WalletAlreadyLinked);
            }
        }
        tx.execute(
            "INSERT INTO wallets
             (wallet_key, profile_id, network, address, chain_id, public_key, created_at_ms, last_verified_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
             ON CONFLICT(wallet_key) DO UPDATE SET
                chain_id = excluded.chain_id,
                public_key = COALESCE(excluded.public_key, wallets.public_key),
                last_verified_ms = excluded.last_verified_ms",
            params![
                wallet_key,
                profile_id,
                network.as_str(),
                address,
                chain_id,
                public_key,
                now
            ],
        )?;

        let (token, expires_at_ms) = if let Some(token) = link_token {
            let expires = session_expiry(&tx, token)?.ok_or(AuthError::InvalidSession)?;
            (token.to_owned(), expires)
        } else {
            let token = random_hex(32);
            let expires = now + SESSION_TTL_MS;
            tx.execute(
                "INSERT INTO auth_sessions (token_hash, profile_id, created_at_ms, expires_at_ms)
                 VALUES (?1, ?2, ?3, ?4)",
                params![token_hash(&token), profile_id, now, expires],
            )?;
            (token, expires)
        };
        tx.commit()?;
        let profile = self.profile(&profile_id)?;
        Ok(AuthOutcome {
            token,
            expires_at_ms,
            profile,
            linked_existing_profile,
        })
    }

    pub fn resume_session(&self, token: &str) -> Result<Profile, AuthError> {
        let now = now_ms()?;
        let profile_id = profile_id_for_session(&self.conn, token, now)?
            .ok_or(AuthError::InvalidSession)?;
        self.profile(&profile_id)
    }

    pub fn resume_auth_session(&self, token: &str) -> Result<AuthOutcome, AuthError> {
        let now = now_ms()?;
        let profile_id = profile_id_for_session(&self.conn, token, now)?
            .ok_or(AuthError::InvalidSession)?;
        let expires_at_ms = session_expiry(&self.conn, token)?
            .filter(|expires| *expires > now)
            .ok_or(AuthError::InvalidSession)?;
        Ok(AuthOutcome {
            token: token.to_owned(),
            expires_at_ms,
            profile: self.profile(&profile_id)?,
            linked_existing_profile: false,
        })
    }

    pub fn logout(&self, token: &str) -> Result<(), AuthError> {
        self.conn.execute(
            "DELETE FROM auth_sessions WHERE token_hash = ?1",
            [token_hash(token)],
        )?;
        Ok(())
    }

    pub fn logout_other_sessions(&self, current_token: &str) -> Result<(), AuthError> {
        self.conn.execute(
            "DELETE FROM auth_sessions WHERE token_hash <> ?1",
            [token_hash(current_token)],
        )?;
        Ok(())
    }

    pub fn save_settings(
        &self,
        token: &str,
        settings: serde_json::Value,
    ) -> Result<Profile, AuthError> {
        if !settings.is_object() {
            return Err(AuthError::InvalidMessage);
        }
        let now = now_ms()?;
        let profile_id = profile_id_for_session(&self.conn, token, now)?
            .ok_or(AuthError::InvalidSession)?;
        self.conn.execute(
            "UPDATE profiles SET settings_json = ?2 WHERE id = ?1",
            params![profile_id, settings.to_string()],
        )?;
        self.profile(&profile_id)
    }

    fn challenge(
        &self,
        challenge_id: &str,
        expected_network: WalletNetwork,
    ) -> Result<ChallengeRecord, AuthError> {
        self.conn
            .query_row(
                "SELECT network, address, chain_id, nonce, message, payload, domain,
                        issued_at_ms, expires_at_ms
                 FROM auth_challenges WHERE id = ?1",
                [challenge_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, i64>(7)?,
                        row.get::<_, i64>(8)?,
                    ))
                },
            )
            .optional()?
            .ok_or(AuthError::InvalidChallenge)
            .and_then(
                |(network, address, chain_id, nonce, message, payload, domain, issued_at_ms, expires_at_ms)| {
                    let network = WalletNetwork::from_str(&network)?;
                    if network != expected_network {
                        return Err(AuthError::InvalidChallenge);
                    }
                    Ok(ChallengeRecord {
                        network,
                        address,
                        chain_id,
                        nonce,
                        message,
                        payload,
                        domain,
                        issued_at_ms,
                        expires_at_ms,
                    })
                },
            )
    }

    fn profile(&self, profile_id: &str) -> Result<Profile, AuthError> {
        let (created_at_ms, settings_json) = self
            .conn
            .query_row(
                "SELECT created_at_ms, settings_json FROM profiles WHERE id = ?1",
                [profile_id],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?
            .ok_or(AuthError::InvalidSession)?;
        let mut statement = self.conn.prepare(
            "SELECT network, address, chain_id, created_at_ms, last_verified_ms
             FROM wallets WHERE profile_id = ?1 ORDER BY created_at_ms, address",
        )?;
        let wallets = statement
            .query_map([profile_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })?
            .map(|row| {
                let (network, address, chain_id, created_at_ms, last_verified_ms) = row?;
                Ok(WalletIdentity {
                    network: WalletNetwork::from_str(&network)?,
                    address,
                    chain_id,
                    created_at_ms,
                    last_verified_ms,
                })
            })
            .collect::<Result<Vec<_>, AuthError>>()?;
        let settings = serde_json::from_str(&settings_json).unwrap_or(serde_json::json!({}));
        Ok(Profile {
            id: profile_id.to_owned(),
            created_at_ms,
            wallets,
            settings,
        })
    }
}

fn ensure_fresh(challenge: &ChallengeRecord, now: i64) -> Result<(), AuthError> {
    let _network = challenge.network;
    if challenge.expires_at_ms <= now {
        return Err(AuthError::ChallengeExpired);
    }
    Ok(())
}

fn profile_id_for_wallet(
    conn: &Connection,
    wallet_key: &str,
) -> Result<Option<String>, AuthError> {
    Ok(conn
        .query_row(
            "SELECT profile_id FROM wallets WHERE wallet_key = ?1",
            [wallet_key],
            |row| row.get(0),
        )
        .optional()?)
}

fn profile_id_for_session(
    conn: &Connection,
    token: &str,
    now: i64,
) -> Result<Option<String>, AuthError> {
    Ok(conn
        .query_row(
            "SELECT profile_id FROM auth_sessions
             WHERE token_hash = ?1 AND expires_at_ms > ?2",
            params![token_hash(token), now],
            |row| row.get(0),
        )
        .optional()?)
}

fn session_expiry(conn: &Connection, token: &str) -> Result<Option<i64>, AuthError> {
    Ok(conn
        .query_row(
            "SELECT expires_at_ms FROM auth_sessions WHERE token_hash = ?1",
            [token_hash(token)],
            |row| row.get(0),
        )
        .optional()?)
}

fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn random_hex(bytes: usize) -> String {
    let mut value = vec![0_u8; bytes];
    OsRng.fill_bytes(&mut value);
    hex::encode(value)
}

fn now_ms() -> Result<i64, AuthError> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| AuthError::InvalidClock)?;
    i64::try_from(duration.as_millis()).map_err(|_| AuthError::InvalidClock)
}

#[cfg(test)]
mod tests {
    use base64::{engine::general_purpose, Engine as _};
    use ed25519_dalek::Signer;
    use k256::ecdsa::SigningKey;
    use sha3::{Digest, Keccak256};
    use tonlib_core::cell::{BagOfCells, CellBuilder};
    use tonlib_core::wallet::version_helper::VersionHelper;
    use tonlib_core::wallet::wallet_version::WalletVersion;

    use super::*;

    fn evm_key(byte: u8) -> (SigningKey, String) {
        let key = SigningKey::from_bytes((&[byte; 32]).into()).unwrap();
        let point = key.verifying_key().to_encoded_point(false);
        let hash = Keccak256::digest(&point.as_bytes()[1..]);
        (key, format!("0x{}", hex::encode(&hash[12..])))
    }

    fn sign_evm(key: &SigningKey, message: &str) -> String {
        let prefix = format!("\x19Ethereum Signed Message:\n{}", message.len());
        let hash = Keccak256::new()
            .chain_update(prefix)
            .chain_update(message)
            .finalize();
        let (signature, recovery) = key.sign_prehash_recoverable(&hash).unwrap();
        let mut bytes = signature.to_bytes().to_vec();
        bytes.push(recovery.to_byte() + 27);
        format!("0x{}", hex::encode(bytes))
    }

    fn ton_state_init(public_key: [u8; 32]) -> (String, String) {
        let mut data = CellBuilder::new();
        data.store_u32(32, 0).unwrap()
            .store_u32(32, 0).unwrap()
            .store_slice(&public_key).unwrap()
            .store_bit(false).unwrap();
        let code = VersionHelper::get_code(WalletVersion::V4R2).unwrap();
        let mut state = CellBuilder::new();
        state.store_bit(false).unwrap()
            .store_bit(false).unwrap()
            .store_bit(true).unwrap()
            .store_reference(code).unwrap()
            .store_bit(true).unwrap()
            .store_child(data.build().unwrap()).unwrap()
            .store_bit(false).unwrap();
        let root = state.build().unwrap();
        let address = format!("0:{}", hex::encode(root.cell_hash().as_slice()));
        let boc = BagOfCells::from_root(root).serialize(true).unwrap();
        (address, general_purpose::STANDARD.encode(boc))
    }

    fn signed_ton_attempt(
        store: &AuthStore,
        seed: [u8; 32],
    ) -> (AuthChallenge, TonAccount, TonProof) {
        signed_ton_attempt_with_clock_offset(store, seed, 0)
    }

    fn signed_ton_attempt_with_clock_offset(
        store: &AuthStore,
        seed: [u8; 32],
        clock_offset_seconds: i64,
    ) -> (AuthChallenge, TonAccount, TonProof) {
        let challenge = store.create_ton_challenge().unwrap();
        let signing = ed25519_dalek::SigningKey::from_bytes(&seed);
        let public_key = signing.verifying_key().to_bytes();
        let (raw_address, wallet_state_init) = ton_state_init(public_key);
        let address_hash = hex::decode(raw_address.split(':').nth(1).unwrap()).unwrap();
        let timestamp = (now_ms().unwrap() / 1000 + clock_offset_seconds).max(0) as u64;
        let domain = TonDomain {
            length_bytes: "growl.app".len() as u32,
            value: "growl.app".to_owned(),
        };
        let payload = challenge.payload.clone().unwrap();
        let mut message = b"ton-proof-item-v2/".to_vec();
        message.extend_from_slice(&0_i32.to_be_bytes());
        message.extend_from_slice(&address_hash);
        message.extend_from_slice(&domain.length_bytes.to_le_bytes());
        message.extend_from_slice(domain.value.as_bytes());
        message.extend_from_slice(&timestamp.to_le_bytes());
        message.extend_from_slice(payload.as_bytes());
        let mut signed = vec![0xff, 0xff];
        signed.extend_from_slice(b"ton-connect");
        signed.extend_from_slice(&Sha256::digest(&message));
        let signature = signing.sign(&Sha256::digest(&signed));
        (
            challenge,
            TonAccount {
                address: raw_address,
                chain: "-239".to_owned(),
                public_key: Some(hex::encode(public_key)),
                wallet_state_init,
            },
            TonProof {
                timestamp,
                domain,
                payload,
                signature: general_purpose::STANDARD.encode(signature.to_bytes()),
            },
        )
    }

    fn ton_login_with_seed(
        store: &AuthStore,
        token: Option<&str>,
        seed: [u8; 32],
    ) -> AuthOutcome {
        let (challenge, account, proof) = signed_ton_attempt(store, seed);
        store
            .verify_ton(&challenge.id, &account, &proof, token)
            .unwrap()
    }

    fn ton_login(store: &AuthStore, token: Option<&str>) -> AuthOutcome {
        ton_login_with_seed(store, token, [9; 32])
    }

    #[test]
    fn evm_login_resume_logout_and_replay_protection() {
        let store = AuthStore::open_in_memory().unwrap();
        let (key, address) = evm_key(7);
        let challenge = store.create_evm_challenge(&address, 1).unwrap();
        let message = challenge.message.clone().unwrap();
        let signature = sign_evm(&key, &message);
        let outcome = store
            .verify_evm(&challenge.id, &message, &signature, None)
            .unwrap();
        assert_eq!(outcome.profile.wallets.len(), 1);
        assert_eq!(outcome.profile.wallets[0].address, address);
        assert_eq!(
            store.resume_session(&outcome.token).unwrap().id,
            outcome.profile.id
        );
        assert!(matches!(
            store.verify_evm(&challenge.id, &message, &signature, None),
            Err(AuthError::InvalidChallenge)
        ));
        store.logout(&outcome.token).unwrap();
        assert!(matches!(
            store.resume_session(&outcome.token),
            Err(AuthError::InvalidSession)
        ));
    }

    #[test]
    fn invalid_signature_does_not_consume_challenge() {
        let store = AuthStore::open_in_memory().unwrap();
        let (key, address) = evm_key(3);
        let (other, _) = evm_key(4);
        let challenge = store.create_evm_challenge(&address, 1).unwrap();
        let message = challenge.message.clone().unwrap();
        let wrong = sign_evm(&other, &message);
        assert!(matches!(
            store.verify_evm(&challenge.id, &message, &wrong, None),
            Err(AuthError::InvalidSignature)
        ));
        let signature = sign_evm(&key, &message);
        assert!(store
            .verify_evm(&challenge.id, &message, &signature, None)
            .is_ok());
    }

    #[test]
    fn same_evm_wallet_survives_chain_change_and_settings_persist() {
        let store = AuthStore::open_in_memory().unwrap();
        let (key, address) = evm_key(5);
        let first = store.create_evm_challenge(&address, 1).unwrap();
        let first_message = first.message.clone().unwrap();
        let first_signature = sign_evm(&key, &first_message);
        let outcome = store
            .verify_evm(&first.id, &first_message, &first_signature, None)
            .unwrap();
        let second = store.create_evm_challenge(&address, 137).unwrap();
        let second_message = second.message.clone().unwrap();
        let second_signature = sign_evm(&key, &second_message);
        let second_outcome = store
            .verify_evm(&second.id, &second_message, &second_signature, None)
            .unwrap();
        assert_eq!(second_outcome.profile.id, outcome.profile.id);
        assert_eq!(second_outcome.profile.wallets[0].chain_id, 137);
        let profile = store
            .save_settings(&outcome.token, serde_json::json!({"theme": "dark"}))
            .unwrap();
        assert_eq!(profile.settings["theme"], "dark");
    }

    #[test]
    fn additional_wallet_requires_separate_proof() {
        let store = AuthStore::open_in_memory().unwrap();
        let (key, address) = evm_key(11);
        let challenge = store.create_evm_challenge(&address, 1).unwrap();
        let message = challenge.message.clone().unwrap();
        let signature = sign_evm(&key, &message);
        let first = store
            .verify_evm(&challenge.id, &message, &signature, None)
            .unwrap();
        let ton = ton_login(&store, Some(&first.token));
        assert!(ton.linked_existing_profile);
        assert_eq!(ton.profile.id, first.profile.id);
        assert_eq!(ton.profile.wallets.len(), 2);
    }

    #[test]
    fn ton_proof_works_and_rejects_tampering() {
        let store = AuthStore::open_in_memory().unwrap();
        let outcome = ton_login(&store, None);
        assert_eq!(outcome.profile.wallets[0].network, WalletNetwork::Ton);

        let challenge = store.create_ton_challenge().unwrap();
        let account = TonAccount {
            address: format!("0:{}", "42".repeat(32)),
            chain: "-239".to_owned(),
            public_key: Some(hex::encode([0; 32])),
            wallet_state_init: String::new(),
        };
        let proof = TonProof {
            timestamp: now_ms().unwrap() as u64 / 1000,
            domain: TonDomain {
                length_bytes: 9,
                value: "evil.app".to_owned(),
            },
            payload: challenge.payload.clone().unwrap(),
            signature: general_purpose::STANDARD.encode([0; 64]),
        };
        assert!(matches!(
            store.verify_ton(&challenge.id, &account, &proof, None),
            Err(AuthError::InvalidProof)
        ));
    }

    #[test]
    fn ton_rejects_invalid_signature_without_consuming_challenge() {
        let store = AuthStore::open_in_memory().unwrap();
        let (challenge, account, mut proof) = signed_ton_attempt(&store, [31; 32]);
        let valid_signature = proof.signature.clone();
        proof.signature = general_purpose::STANDARD.encode([0; 64]);
        assert!(matches!(
            store.verify_ton(&challenge.id, &account, &proof, None),
            Err(AuthError::InvalidSignature)
        ));

        proof.signature = valid_signature;
        assert!(store.verify_ton(&challenge.id, &account, &proof, None).is_ok());
    }

    #[test]
    fn ton_rejects_wrong_domain() {
        let store = AuthStore::open_in_memory().unwrap();
        let (challenge, account, mut proof) = signed_ton_attempt(&store, [32; 32]);
        proof.domain.value = "evil.app".to_owned();
        proof.domain.length_bytes = proof.domain.value.len() as u32;
        assert!(matches!(
            store.verify_ton(&challenge.id, &account, &proof, None),
            Err(AuthError::InvalidProof)
        ));
    }

    #[test]
    fn ton_rejects_proof_from_another_challenge() {
        let store = AuthStore::open_in_memory().unwrap();
        let (_, account, proof) = signed_ton_attempt(&store, [33; 32]);
        let other_challenge = store.create_ton_challenge().unwrap();
        assert_ne!(proof.payload, other_challenge.payload.clone().unwrap());
        assert!(matches!(
            store.verify_ton(&other_challenge.id, &account, &proof, None),
            Err(AuthError::InvalidProof)
        ));
    }

    #[test]
    fn ton_accepts_signed_wallet_clock_skew() {
        let store = AuthStore::open_in_memory().unwrap();
        let (past_challenge, past_account, past_proof) =
            signed_ton_attempt_with_clock_offset(&store, [34; 32], -39_581);
        assert!(store.verify_ton(&past_challenge.id, &past_account, &past_proof, None).is_ok());

        let (future_challenge, future_account, future_proof) =
            signed_ton_attempt_with_clock_offset(&store, [45; 32], 39_581);
        assert!(store.verify_ton(&future_challenge.id, &future_account, &future_proof, None).is_ok());
    }

    #[test]
    fn ton_timestamp_remains_signature_checked() {
        let store = AuthStore::open_in_memory().unwrap();
        let (challenge, account, mut proof) = signed_ton_attempt(&store, [46; 32]);
        proof.timestamp += 1;
        assert!(matches!(
            store.verify_ton(&challenge.id, &account, &proof, None),
            Err(AuthError::InvalidSignature)
        ));
    }

    #[test]
    fn ton_wall_clock_expiry_does_not_override_active_monotonic_attempt() {
        let store = AuthStore::open_in_memory().unwrap();
        let (challenge, account, proof) = signed_ton_attempt(&store, [35; 32]);
        store
            .conn
            .execute(
                "UPDATE auth_challenges SET expires_at_ms = 0 WHERE id = ?1",
                [&challenge.id],
            )
            .unwrap();
        assert!(store.verify_ton(&challenge.id, &account, &proof, None).is_ok());
    }

    #[test]
    fn ton_rejects_expired_monotonic_challenge() {
        let store = AuthStore::open_in_memory().unwrap();
        let (challenge, account, proof) = signed_ton_attempt(&store, [47; 32]);
        store
            .ton_attempt_deadlines
            .lock()
            .unwrap()
            .insert(challenge.id.clone(), Instant::now() - Duration::from_secs(1));
        assert!(matches!(
            store.verify_ton(&challenge.id, &account, &proof, None),
            Err(AuthError::ChallengeExpired)
        ));
    }

    #[test]
    fn ton_session_restores_logout_revokes_and_proof_cannot_be_replayed() {
        let store = AuthStore::open_in_memory().unwrap();
        let (challenge, account, proof) = signed_ton_attempt(&store, [36; 32]);
        let outcome = store.verify_ton(&challenge.id, &account, &proof, None).unwrap();
        let restored = store.resume_auth_session(&outcome.token).unwrap();
        assert_eq!(restored.profile.id, outcome.profile.id);
        assert_eq!(restored.profile.wallets[0].address, account.address);
        assert!(matches!(
            store.verify_ton(&challenge.id, &account, &proof, None),
            Err(AuthError::InvalidChallenge)
        ));

        store.logout(&outcome.token).unwrap();
        assert!(matches!(
            store.resume_auth_session(&outcome.token),
            Err(AuthError::InvalidSession)
        ));
    }

    #[test]
    fn replacing_saved_session_revokes_previous_backend_token() {
        let store = AuthStore::open_in_memory().unwrap();
        let first = ton_login_with_seed(&store, None, [49; 32]);
        let second = ton_login_with_seed(&store, None, [50; 32]);
        assert_ne!(first.profile.id, second.profile.id);
        assert!(store.resume_auth_session(&first.token).is_ok());

        store.logout_other_sessions(&second.token).unwrap();

        assert!(matches!(
            store.resume_auth_session(&first.token),
            Err(AuthError::InvalidSession)
        ));
        let restored = store.resume_auth_session(&second.token).unwrap();
        assert_eq!(restored.token, second.token);
        assert_eq!(restored.profile.id, second.profile.id);
    }

    #[test]
    fn ton_proof_of_other_users_wallet_cannot_be_linked() {
        let store = AuthStore::open_in_memory().unwrap();
        let first = ton_login_with_seed(&store, None, [37; 32]);
        let second = ton_login_with_seed(&store, None, [38; 32]);
        assert_ne!(first.profile.id, second.profile.id);

        let (challenge, account, proof) = signed_ton_attempt(&store, [37; 32]);
        assert!(matches!(
            store.verify_ton(&challenge.id, &account, &proof, Some(&second.token)),
            Err(AuthError::WalletAlreadyLinked)
        ));
        assert_eq!(store.resume_session(&second.token).unwrap().wallets.len(), 1);
    }

    #[test]
    fn ton_rejects_advertised_key_and_address_substitution() {
        let store = AuthStore::open_in_memory().unwrap();
        let signing = ed25519_dalek::SigningKey::from_bytes(&[19; 32]);
        let public_key = signing.verifying_key().to_bytes();
        let (address, wallet_state_init) = ton_state_init(public_key);
        let proof = TonProof {
            timestamp: now_ms().unwrap() as u64 / 1000,
            domain: TonDomain {
                length_bytes: 9,
                value: "growl.app".to_owned(),
            },
            payload: String::new(),
            signature: general_purpose::STANDARD.encode([0; 64]),
        };

        let challenge = store.create_ton_challenge().unwrap();
        let mut proof = TonProof {
            payload: challenge.payload.clone().unwrap(),
            ..proof.clone()
        };
        let wrong_key = TonAccount {
            address: address.clone(),
            chain: "-239".to_owned(),
            public_key: Some(hex::encode([0; 32])),
            wallet_state_init: wallet_state_init.clone(),
        };
        assert!(matches!(
            store.verify_ton(&challenge.id, &wrong_key, &proof, None),
            Err(AuthError::InvalidStateInit("public key mismatch"))
        ));

        let challenge = store.create_ton_challenge().unwrap();
        proof.payload = challenge.payload.clone().unwrap();
        let wrong_address = TonAccount {
            address: format!("0:{}", "42".repeat(32)),
            chain: "-239".to_owned(),
            public_key: Some(hex::encode(public_key)),
            wallet_state_init,
        };
        assert!(matches!(
            store.verify_ton(&challenge.id, &wrong_address, &proof, None),
            Err(AuthError::InvalidStateInit("address hash mismatch"))
        ));
    }

    #[test]
    fn wallet_cannot_be_linked_to_a_second_profile() {
        let store = AuthStore::open_in_memory().unwrap();
        let (key, address) = evm_key(21);
        let first_challenge = store.create_evm_challenge(&address, 1).unwrap();
        let first_message = first_challenge.message.clone().unwrap();
        let first_signature = sign_evm(&key, &first_message);
        let first = store
            .verify_evm(&first_challenge.id, &first_message, &first_signature, None)
            .unwrap();
        let second = ton_login(&store, None);
        assert_ne!(first.profile.id, second.profile.id);

        let challenge = store.create_evm_challenge(&address, 1).unwrap();
        let message = challenge.message.clone().unwrap();
        let signature = sign_evm(&key, &message);
        assert!(matches!(
            store.verify_evm(&challenge.id, &message, &signature, Some(&second.token)),
            Err(AuthError::WalletAlreadyLinked)
        ));
        let retry = store.create_evm_challenge(&address, 1).unwrap();
        let retry_message = retry.message.clone().unwrap();
        let retry_signature = sign_evm(&key, &retry_message);
        assert!(store
            .verify_evm(&retry.id, &retry_message, &retry_signature, Some(&first.token))
            .is_ok());
    }

    #[test]
    fn expired_challenge_is_rejected() {
        let store = AuthStore::open_in_memory().unwrap();
        let (key, address) = evm_key(12);
        let challenge = store.create_evm_challenge(&address, 1).unwrap();
        store
            .conn
            .execute(
                "UPDATE auth_challenges SET expires_at_ms = 0 WHERE id = ?1",
                [&challenge.id],
            )
            .unwrap();
        let message = challenge.message.clone().unwrap();
        let signature = sign_evm(&key, &message);
        assert!(matches!(
            store.verify_evm(&challenge.id, &message, &signature, None),
            Err(AuthError::ChallengeExpired)
        ));
    }

    #[test]
    fn unsupported_evm_chain_is_rejected_before_signing() {
        let store = AuthStore::open_in_memory().unwrap();
        let (_, address) = evm_key(40);
        assert!(matches!(
            store.create_evm_challenge(&address, 999_999),
            Err(AuthError::InvalidChain)
        ));
    }

    #[test]
    fn restored_session_contains_token_and_expires() {
        let store = AuthStore::open_in_memory().unwrap();
        let (key, address) = evm_key(41);
        let challenge = store.create_evm_challenge(&address, 1).unwrap();
        let message = challenge.message.clone().unwrap();
        let signature = sign_evm(&key, &message);
        let login = store.verify_evm(&challenge.id, &message, &signature, None).unwrap();
        let restored = store.resume_auth_session(&login.token).unwrap();
        assert_eq!(restored.token, login.token);
        assert_eq!(restored.profile.id, login.profile.id);
        assert_eq!(restored.expires_at_ms, login.expires_at_ms);
        store.conn.execute(
            "UPDATE auth_sessions SET expires_at_ms = 0 WHERE token_hash = ?1",
            [token_hash(&login.token)],
        ).unwrap();
        assert!(matches!(
            store.resume_auth_session(&login.token),
            Err(AuthError::InvalidSession)
        ));
    }

    #[test]
    fn pending_ton_attempt_is_invalidated_on_database_reopen() {
        let path = std::env::temp_dir().join(format!("growl-auth-{}.db", random_hex(8)));
        let (challenge, account, proof) = {
            let store = AuthStore::open(&path).unwrap();
            signed_ton_attempt(&store, [48; 32])
        };

        let reopened = AuthStore::open(&path).unwrap();
        assert!(matches!(
            reopened.verify_ton(&challenge.id, &account, &proof, None),
            Err(AuthError::InvalidChallenge)
        ));
        let pending = reopened.conn.query_row(
            "SELECT COUNT(*) FROM auth_challenges WHERE id = ?1",
            [&challenge.id],
            |row| row.get::<_, i64>(0),
        ).unwrap();
        assert_eq!(pending, 0);
        drop(reopened);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", path.display(), suffix));
        }
    }

    #[test]
    fn session_survives_database_reopen() {
        let path = std::env::temp_dir().join(format!("growl-auth-{}.db", random_hex(8)));
        let (token, profile_id) = {
            let store = AuthStore::open(&path).unwrap();
            let (key, address) = evm_key(43);
            let challenge = store.create_evm_challenge(&address, 1).unwrap();
            let message = challenge.message.clone().unwrap();
            let signature = sign_evm(&key, &message);
            let login = store.verify_evm(&challenge.id, &message, &signature, None).unwrap();
            (login.token, login.profile.id)
        };

        let reopened = AuthStore::open(&path).unwrap();
        let restored = reopened.resume_auth_session(&token).unwrap();
        assert_eq!(restored.token, token);
        assert_eq!(restored.profile.id, profile_id);
        drop(reopened);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", path.display(), suffix));
        }
    }

    #[test]
    fn loopback_siwe_binds_the_actual_browser_authority() {
        let store = AuthStore::open_in_memory().unwrap();
        let (key, address) = evm_key(44);
        let domain = "127.0.0.1:32123";
        let uri = "http://127.0.0.1:32123/random-secret";
        let challenge = store
            .create_evm_challenge_with_origin(&address, 1, domain, uri)
            .unwrap();
        let message = challenge.message.clone().unwrap();
        assert!(message.starts_with("127.0.0.1:32123 wants you to sign in"));
        assert!(message.contains(&format!("URI: {uri}")));
        let signature = sign_evm(&key, &message);
        assert!(store.verify_evm(&challenge.id, &message, &signature, None).is_ok());

        let challenge = store
            .create_evm_challenge_with_origin(&address, 1, domain, uri)
            .unwrap();
        let substituted = challenge.message.unwrap().replace(domain, "evil.app");
        let signature = sign_evm(&key, &substituted);
        assert!(matches!(
            store.verify_evm(&challenge.id, &substituted, &signature, None),
            Err(AuthError::InvalidMessage)
        ));
    }

    #[test]
    fn siwe_domain_substitution_is_rejected() {
        let store = AuthStore::open_in_memory().unwrap();
        let (key, address) = evm_key(42);
        let challenge = store.create_evm_challenge(&address, 1).unwrap();
        let message = challenge.message.unwrap().replacen("growl.app", "evil.app", 1);
        let signature = sign_evm(&key, &message);
        assert!(matches!(
            store.verify_evm(&challenge.id, &message, &signature, None),
            Err(AuthError::InvalidMessage)
        ));
    }
}
