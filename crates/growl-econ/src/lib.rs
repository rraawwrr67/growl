//! Growl economy (stage 2): who transferred how much useful data and
//! what they are owed.
//!
//! ## Receipts
//!
//! After a downloader verifies a chunk's SHA-256, it issues a *receipt*:
//! an Ed25519-signed statement "peer S delivered me chunk N of content R
//! (hash H, B bytes)". Receipts are the unit of useful-transfer accounting.
//! They cannot be forged (signature), reassigned to another seeder
//! (seeder id inside the signed payload) or claimed for different content
//! (chunk hash inside the payload).
//!
//! ## Money split
//!
//! A purchase of price P is split 90/10: the author gets `P * 9 / 10`,
//! the remaining 10 % forms the distribution pool. When the purchase is
//! settled, the pool is divided among seeders proportionally to their
//! receipt-confirmed bytes. Integer remainders stay in the pool, so the
//! total payout can never exceed the budget.

mod attestation;
mod rewards;
mod reputation;

pub use attestation::TransferAttestation;
pub use reputation::{
    prioritize_candidates, score_reputation, ReputationMetrics, ReputationPolicy, ReputationScore,
};
pub use rewards::{
    calculate_reward, receipt_day, receipt_timestamp_is_valid, BonusPolicy, DailyRewardState,
    Reward, MAX_RECEIPT_AGE_MS, MAX_RECEIPT_FUTURE_SKEW_MS, MILLISECONDS_PER_DAY,
};

use libp2p_identity::{Keypair, PeerId, PublicKey};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EconError {
    #[error("invalid hex: {0}")]
    InvalidHex(String),

    #[error("signature verification failed")]
    BadSignature,

    #[error("signer public key does not match the claimed peer id")]
    PeerMismatch,

    #[error("attestation has no buyer countersignature")]
    MissingBuyerSignature,

    #[error("attestation purchase id must contain 32 bytes of hex")]
    InvalidPurchase,

    #[error("seeder payout account is empty")]
    InvalidPayoutAccount,

    #[error("serialization error: {0}")]
    Serde(String),
}

/// Domain separator so a receipt signature can never be replayed as some
/// other Growl message.
const RECEIPT_DOMAIN: &[u8] = b"GROWL-RECEIPT-v1";

/// A signed confirmation of one delivered chunk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Receipt {
    /// Content ID (hex Merkle root).
    pub root_hash: String,
    /// Chunk index within the file.
    pub chunk_index: u64,
    /// Hex SHA-256 of the chunk that was verified by the downloader.
    pub chunk_hash: String,
    /// Chunk size in bytes.
    pub bytes: u64,
    /// Peer ID of the seeder that served the chunk.
    pub seeder_peer: String,
    /// Peer ID of the downloader issuing the receipt.
    pub downloader_peer: String,
    /// Protobuf-encoded Ed25519 public key of the downloader (hex).
    pub downloader_pubkey: String,
    /// Unix time in milliseconds when the receipt was created.
    pub timestamp_ms: u64,
    /// Hex Ed25519 signature over [`Receipt::signing_bytes`].
    pub signature: String,
}

/// The unsigned payload of a receipt.
#[derive(Debug, Clone)]
pub struct ReceiptDraft {
    pub root_hash: String,
    pub chunk_index: u64,
    pub chunk_hash: String,
    pub bytes: u64,
    pub seeder_peer: String,
    pub timestamp_ms: u64,
}

impl Receipt {
    /// Create and sign a receipt with the downloader's identity.
    pub fn sign(draft: ReceiptDraft, identity: &Keypair) -> Result<Self, EconError> {
        let public = identity.public();
        let peer = PeerId::from_public_key(&public);
        let pubkey_hex = hex::encode(public.encode_protobuf());
        let downloader_peer = peer.to_string();

        let mut r = Receipt {
            root_hash: draft.root_hash,
            chunk_index: draft.chunk_index,
            chunk_hash: draft.chunk_hash,
            bytes: draft.bytes,
            seeder_peer: draft.seeder_peer,
            downloader_peer,
            downloader_pubkey: pubkey_hex,
            timestamp_ms: draft.timestamp_ms,
            signature: String::new(),
        };
        let sig = identity
            .sign(&r.signing_bytes())
            .map_err(|e| EconError::Serde(e.to_string()))?;
        r.signature = hex::encode(sig);
        Ok(r)
    }

    /// Verify signature and peer-id binding.
    pub fn verify(&self) -> Result<(), EconError> {
        let pubkey_bytes =
            hex::decode(&self.downloader_pubkey).map_err(|e| EconError::InvalidHex(e.to_string()))?;
        let public = PublicKey::try_decode_protobuf(&pubkey_bytes)
            .map_err(|e| EconError::Serde(e.to_string()))?;

        // The embedded key must actually produce the claimed peer id.
        let derived_peer = PeerId::from_public_key(&public);
        if derived_peer.to_string() != self.downloader_peer {
            return Err(EconError::PeerMismatch);
        }

        let sig =
            hex::decode(&self.signature).map_err(|e| EconError::InvalidHex(e.to_string()))?;
        if !public.verify(&self.signing_bytes(), &sig) {
            return Err(EconError::BadSignature);
        }
        Ok(())
    }

    /// Canonical signed bytes: domain separator + all payload fields.
    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(256);
        v.extend_from_slice(RECEIPT_DOMAIN);
        v.extend_from_slice(self.root_hash.as_bytes());
        v.extend_from_slice(&self.chunk_index.to_be_bytes());
        v.extend_from_slice(self.chunk_hash.as_bytes());
        v.extend_from_slice(&self.bytes.to_be_bytes());
        v.extend_from_slice(self.seeder_peer.as_bytes());
        v.extend_from_slice(self.downloader_peer.as_bytes());
        v.extend_from_slice(self.downloader_pubkey.as_bytes());
        v.extend_from_slice(&self.timestamp_ms.to_be_bytes());
        v
    }
}

/// Split a price into (author share, distribution pool): 90 % / 10 %,
/// remainder goes to the author (floor on the pool side).
pub fn split_price(price: u64) -> (u64, u64) {
    let pool = price / 10;
    (price - pool, pool)
}

/// Distribute the pool among seeders proportionally to confirmed bytes.
///
/// Returns (peer, payout) pairs with zero payouts removed. The sum is
/// `<= pool` — any integer remainder stays undistributed.
pub fn distribute_pool(pool: u64, contributions: &[(String, u64)]) -> Vec<(String, u64)> {
    let total: u64 = contributions.iter().map(|(_, b)| b).sum();
    if total == 0 || pool == 0 {
        return vec![];
    }
    contributions
        .iter()
        .map(|(peer, bytes)| {
            let payout = ((pool as u128) * (*bytes as u128) / (total as u128)) as u64;
            (peer.clone(), payout)
        })
        .filter(|(_, p)| *p > 0)
        .collect()
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> Keypair {
        Keypair::generate_ed25519()
    }

    fn draft() -> ReceiptDraft {
        ReceiptDraft {
            root_hash: "ab".repeat(32),
            chunk_index: 7,
            chunk_hash: "cd".repeat(32),
            bytes: 262_144,
            seeder_peer: PeerId::from_public_key(&identity().public()).to_string(),
            timestamp_ms: 1_700_000_000_000,
        }
    }

    #[test]
    fn signed_receipt_verifies() {
        let key = identity();
        let r = Receipt::sign(draft(), &key).unwrap();
        r.verify().unwrap();
    }

    #[test]
    fn tampered_chunk_hash_fails() {
        let key = identity();
        let mut r = Receipt::sign(draft(), &key).unwrap();
        r.chunk_hash = "00".repeat(32);
        assert!(matches!(r.verify(), Err(EconError::BadSignature)));
    }

    #[test]
    fn tampered_seeder_fails() {
        let key = identity();
        let mut r = Receipt::sign(draft(), &key).unwrap();
        r.seeder_peer = PeerId::from_public_key(&identity().public()).to_string();
        assert!(matches!(r.verify(), Err(EconError::BadSignature)));
    }

    #[test]
    fn foreign_key_fails_peer_binding() {
        let key = identity();
        let mut r = Receipt::sign(draft(), &key).unwrap();
        // Replace the embedded key with somebody else's.
        let other = identity();
        r.downloader_pubkey = hex::encode(other.public().encode_protobuf());
        // Peer id no longer matches the key...
        assert!(matches!(
            r.verify(),
            Err(EconError::PeerMismatch) | Err(EconError::BadSignature)
        ));
    }

    #[test]
    fn split_is_90_10_with_floor() {
        assert_eq!(split_price(100), (90, 10));
        assert_eq!(split_price(105), (95, 10)); // 105 - floor(105/10)=10
        assert_eq!(split_price(0), (0, 0));
        assert_eq!(split_price(9), (9, 0));
    }

    #[test]
    fn pool_distributed_proportionally() {
        // 3 seeders, 1:1:2 byte ratio, pool 10.
        let payouts = distribute_pool(
            10,
            &[
                ("a".into(), 100),
                ("b".into(), 100),
                ("c".into(), 200),
            ],
        );
        let total: u64 = payouts.iter().map(|(_, p)| p).sum();
        assert!(total <= 10);
        let get = |p: &str| payouts.iter().find(|(x, _)| x == p).unwrap().1;
        assert_eq!(get("c"), 5); // 10 * 200/400
        assert_eq!(get("a"), 2); // 10 * 100/400 = 2 (floored)
        assert_eq!(get("b"), 2);
    }

    #[test]
    fn empty_contributions_pay_nothing() {
        assert!(distribute_pool(10, &[]).is_empty());
        assert!(distribute_pool(10, &[("a".into(), 0)]).is_empty());
        assert!(distribute_pool(0, &[("a".into(), 100)]).is_empty());
    }

    #[test]
    fn payouts_never_exceed_pool_even_with_rounding() {
        // Worst case: many tiny contributors.
        let contribs: Vec<(String, u64)> =
            (0..100).map(|i| (format!("peer{i}"), 1)).collect();
        let payouts = distribute_pool(10, &contribs);
        let total: u64 = payouts.iter().map(|(_, p)| p).sum();
        assert!(total <= 10, "total {total} exceeded pool");
    }
}
