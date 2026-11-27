//! Off-chain validation and durable batching of purchase-bound P2P transfers.
//!
//! The chain never sees file bytes. It receives only purchase ids, seeder
//! accounts and unique SHA-256 chunk hashes after both participants' signatures
//! and the Merkle inclusion proof have been checked locally.

use std::collections::BTreeMap;

use growl_core::{hash_from_hex, verify_proof, Manifest, MerkleProof};
use growl_econ::{receipt_timestamp_is_valid, TransferAttestation};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha3::{Digest, Keccak256};

use crate::evm::normalize_address;
use crate::model::{now_ms, PaymentError, PaymentNetwork, PaymentStatus};
use crate::store::{purchase_by_id, PaymentStore};
use crate::ton::normalize_ton_address;

pub const MAX_SETTLEMENT_BATCH_SIZE: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfirmationOutcome {
    pub confirmation_id: i64,
    pub duplicate: bool,
}

/// One contract call item: all newly confirmed chunks for one seeder/purchase.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettlementItem {
    pub purchase_id: String,
    pub seeder_account: String,
    pub chunk_hashes: Vec<String>,
    pub confirmation_ids: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettlementBatch {
    pub id: i64,
    pub network: PaymentNetwork,
    pub items: Vec<SettlementItem>,
    pub confirmation_count: usize,
    pub created_at_ms: i64,
}

impl PaymentStore {
    /// Bind the P2P identity that is allowed to confirm transfers for a purchase.
    /// The binding is immutable: changing it would invalidate receipt auditability.
    pub fn bind_purchase_peer(
        &self,
        purchase_id: &str,
        profile_id: &str,
        downloader_peer: &str,
    ) -> Result<(), PaymentError> {
        let purchase = purchase_by_id(&self.conn, purchase_id)?;
        if purchase.profile_id != profile_id {
            return Err(PaymentError::Unauthorized);
        }
        if downloader_peer.trim().is_empty() {
            return Err(PaymentError::InvalidRequest("downloader peer is empty".into()));
        }
        self.conn.execute(
            "INSERT INTO web3_purchase_peers (purchase_id, downloader_peer) VALUES (?1, ?2)
             ON CONFLICT(purchase_id) DO UPDATE SET downloader_peer = excluded.downloader_peer
             WHERE web3_purchase_peers.downloader_peer = excluded.downloader_peer",
            params![purchase_id, downloader_peer],
        )?;
        let stored: String = self.conn.query_row(
            "SELECT downloader_peer FROM web3_purchase_peers WHERE purchase_id = ?1",
            [purchase_id],
            |row| row.get(0),
        )?;
        if stored != downloader_peer {
            return Err(PaymentError::InvalidRequest(
                "purchase is already bound to another downloader peer".into(),
            ));
        }
        Ok(())
    }

    /// Verify and persist a dual-signed transfer. A chunk is unique per purchase,
    /// not merely per seeder, so a different seeder cannot claim it again.
    pub fn record_transfer_confirmation(
        &self,
        profile_id: &str,
        manifest: &Manifest,
        proof: &MerkleProof,
        attestation: &TransferAttestation,
        now_ms: u64,
    ) -> Result<ConfirmationOutcome, PaymentError> {
        let purchase = purchase_by_id(&self.conn, &attestation.purchase_id)?;
        if purchase.profile_id != profile_id {
            return Err(PaymentError::Unauthorized);
        }
        if purchase.status != PaymentStatus::Confirmed {
            return Err(PaymentError::InvalidTransfer(
                "purchase payment is not confirmed".into(),
            ));
        }
        attestation.verify()?;
        let receipt = &attestation.receipt;
        if receipt.seeder_peer == receipt.downloader_peer {
            return Err(PaymentError::InvalidTransfer("self-transfer is not payable".into()));
        }
        if !receipt_timestamp_is_valid(receipt.timestamp_ms, now_ms) {
            return Err(PaymentError::InvalidTransfer(
                "receipt timestamp is outside the accepted window".into(),
            ));
        }
        let downloader_peer: String = self.conn.query_row(
            "SELECT downloader_peer FROM web3_purchase_peers WHERE purchase_id = ?1",
            [&purchase.id],
            |row| row.get(0),
        ).optional()?.ok_or_else(|| PaymentError::InvalidTransfer(
            "purchase has no bound downloader peer".into(),
        ))?;
        if receipt.downloader_peer != downloader_peer {
            return Err(PaymentError::InvalidTransfer(
                "receipt signer is not the buyer peer bound to this purchase".into(),
            ));
        }
        if receipt.root_hash != purchase.product_id || manifest.root_hash != purchase.product_id {
            return Err(PaymentError::InvalidTransfer(
                "receipt or manifest belongs to another product".into(),
            ));
        }
        if proof.chunk_index != receipt.chunk_index {
            return Err(PaymentError::InvalidTransfer(
                "Merkle proof index does not match the receipt".into(),
            ));
        }
        let expected_hash = manifest.chunk_hashes.get(receipt.chunk_index as usize)
            .ok_or_else(|| PaymentError::InvalidTransfer("chunk index is outside the manifest".into()))?;
        if !expected_hash.eq_ignore_ascii_case(&receipt.chunk_hash)
            || manifest.chunk_len(receipt.chunk_index) != Some(receipt.bytes)
        {
            return Err(PaymentError::InvalidTransfer(
                "chunk hash or byte length does not match the manifest".into(),
            ));
        }
        let leaf = hash_from_hex(&receipt.chunk_hash)?;
        let root = hash_from_hex(&purchase.product_id)?;
        if !verify_proof(&leaf, proof, &root)? {
            return Err(PaymentError::InvalidTransfer(
                "chunk is not included in the product Merkle tree".into(),
            ));
        }
        if leaf.iter().all(|byte| *byte == 0) {
            return Err(PaymentError::InvalidTransfer("zero chunk hash is not payable".into()));
        }
        let seeder_account = match purchase.network {
            PaymentNetwork::Evm => normalize_address(&attestation.seeder_account)?,
            PaymentNetwork::Ton => normalize_ton_address(&attestation.seeder_account)?,
        };
        let chunk_index = i64::try_from(receipt.chunk_index)
            .map_err(|_| PaymentError::InvalidTransfer("chunk index exceeds SQLite range".into()))?;
        let bytes = i64::try_from(receipt.bytes)
            .map_err(|_| PaymentError::InvalidTransfer("chunk length exceeds SQLite range".into()))?;
        let attestation_json = serde_json::to_string(attestation)?;
        let proof_json = serde_json::to_string(proof)?;
        let created_at = crate::model::now_ms()?;
        let inserted = self.conn.execute(
            "INSERT OR IGNORE INTO web3_transfer_confirmations
             (purchase_id, chunk_index, chunk_hash, bytes, seeder_peer, seeder_account,
              attestation_json, merkle_proof_json, status, created_at_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'pending',?9)",
            params![
                purchase.id, chunk_index, receipt.chunk_hash.to_ascii_lowercase(), bytes,
                receipt.seeder_peer, seeder_account, attestation_json, proof_json, created_at,
            ],
        )?;
        if inserted == 0 {
            let existing = self.conn.query_row(
                "SELECT id FROM web3_transfer_confirmations
                 WHERE purchase_id = ?1 AND chunk_hash = ?2",
                params![purchase.id, receipt.chunk_hash.to_ascii_lowercase()],
                |row| row.get::<_, i64>(0),
            ).optional()?;
            return existing.map(|confirmation_id| ConfirmationOutcome {
                confirmation_id,
                duplicate: true,
            }).ok_or_else(|| PaymentError::InvalidTransfer(
                "chunk index was already confirmed with a different hash".into(),
            ));
        }
        Ok(ConfirmationOutcome {
            confirmation_id: self.conn.last_insert_rowid(),
            duplicate: false,
        })
    }

    /// Atomically reserve up to `max_confirmations` pending rows for one network.
    /// Reserved rows are invisible to later batches until explicitly released.
    pub fn prepare_settlement_batch(
        &self,
        network: PaymentNetwork,
        max_confirmations: usize,
    ) -> Result<Option<SettlementBatch>, PaymentError> {
        if max_confirmations == 0 || max_confirmations > MAX_SETTLEMENT_BATCH_SIZE {
            return Err(PaymentError::InvalidRequest(format!(
                "settlement batch size must be between 1 and {MAX_SETTLEMENT_BATCH_SIZE}"
            )));
        }
        let tx = self.conn.unchecked_transaction()?;
        let mut statement = tx.prepare(
            "SELECT c.id, c.purchase_id, c.seeder_account, c.chunk_hash
             FROM web3_transfer_confirmations c
             JOIN web3_purchases p ON p.id = c.purchase_id
             WHERE c.status = 'pending' AND c.batch_id IS NULL AND p.network = ?1
             ORDER BY c.id LIMIT ?2",
        )?;
        let rows = statement.query_map(params![network.as_str(), max_confirmations as i64], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?.collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        if rows.is_empty() {
            return Ok(None);
        }
        let created_at_ms = now_ms()?;
        tx.execute(
            "INSERT INTO web3_settlement_batches (network, status, created_at_ms)
             VALUES (?1, 'pending', ?2)",
            params![network.as_str(), created_at_ms],
        )?;
        let batch_id = tx.last_insert_rowid();
        let mut groups: BTreeMap<(String, String), SettlementItem> = BTreeMap::new();
        for (confirmation_id, purchase_id, seeder_account, chunk_hash) in rows {
            tx.execute(
                "UPDATE web3_transfer_confirmations SET batch_id = ?2 WHERE id = ?1",
                params![confirmation_id, batch_id],
            )?;
            let item = groups.entry((purchase_id.clone(), seeder_account.clone())).or_insert_with(|| {
                SettlementItem {
                    purchase_id,
                    seeder_account,
                    chunk_hashes: vec![],
                    confirmation_ids: vec![],
                }
            });
            item.chunk_hashes.push(chunk_hash);
            item.confirmation_ids.push(confirmation_id);
        }
        let confirmation_count = groups.values().map(|item| item.chunk_hashes.len()).sum();
        tx.commit()?;
        Ok(Some(SettlementBatch {
            id: batch_id,
            network,
            items: groups.into_values().collect(),
            confirmation_count,
            created_at_ms,
        }))
    }

    pub fn mark_settlement_submitted(&self, batch_id: i64, transaction_ref: &str) -> Result<(), PaymentError> {
        if transaction_ref.trim().is_empty() {
            return Err(PaymentError::InvalidRequest("settlement transaction reference is empty".into()));
        }
        let tx = self.conn.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE web3_settlement_batches SET status = 'submitted', transaction_ref = ?2,
             submitted_at_ms = ?3 WHERE id = ?1 AND status = 'pending'",
            params![batch_id, transaction_ref, now_ms()?],
        )?;
        if changed == 0 {
            return Err(PaymentError::InvalidRequest("settlement batch cannot be submitted".into()));
        }
        tx.execute(
            "UPDATE web3_transfer_confirmations SET status = 'submitted' WHERE batch_id = ?1",
            [batch_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn mark_settlement_confirmed(&self, batch_id: i64) -> Result<(), PaymentError> {
        let tx = self.conn.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE web3_settlement_batches SET status = 'confirmed', confirmed_at_ms = ?2
             WHERE id = ?1 AND status = 'submitted'",
            params![batch_id, now_ms()?],
        )?;
        if changed == 0 {
            return Err(PaymentError::InvalidRequest("settlement batch cannot be confirmed".into()));
        }
        tx.execute(
            "UPDATE web3_transfer_confirmations SET status = 'confirmed' WHERE batch_id = ?1",
            [batch_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Return all items to the pending queue after a failed or dropped transaction.
    pub fn release_settlement_batch(&self, batch_id: i64, reason: &str) -> Result<(), PaymentError> {
        let tx = self.conn.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE web3_settlement_batches SET status = 'failed', failure_reason = ?2
             WHERE id = ?1 AND status IN ('pending', 'submitted')",
            params![batch_id, reason],
        )?;
        if changed == 0 {
            return Err(PaymentError::InvalidRequest("settlement batch cannot be released".into()));
        }
        tx.execute(
            "UPDATE web3_transfer_confirmations SET status = 'pending', batch_id = NULL
             WHERE batch_id = ?1",
            [batch_id],
        )?;
        tx.commit()?;
        Ok(())
    }
}

/// ABI calldata for `confirmTransfersBatch((bytes32,address,bytes32[])[])`.
/// The returned bytes can be passed to a verifier wallet without trusting the UI.
pub fn encode_evm_settlement_batch(batch: &SettlementBatch) -> Result<Vec<u8>, PaymentError> {
    if batch.network != PaymentNetwork::Evm {
        return Err(PaymentError::InvalidRequest("EVM calldata requested for a TON batch".into()));
    }
    let mut encoded_items = Vec::with_capacity(batch.items.len());
    for item in &batch.items {
        let purchase = decode_32(&item.purchase_id)?;
        let seeder = normalize_address(&item.seeder_account)?;
        let seeder = hex::decode(&seeder[2..]).map_err(|error| PaymentError::InvalidRequest(error.to_string()))?;
        let mut encoded = Vec::new();
        encoded.extend_from_slice(&purchase);
        encoded.extend_from_slice(&[0u8; 12]);
        encoded.extend_from_slice(&seeder);
        encoded.extend_from_slice(&word(96));
        encoded.extend_from_slice(&word(item.chunk_hashes.len()));
        for hash in &item.chunk_hashes {
            encoded.extend_from_slice(&decode_32(hash)?);
        }
        encoded_items.push(encoded);
    }

    let selector = &Keccak256::digest(
        b"confirmTransfersBatch((bytes32,address,bytes32[])[])",
    )[..4];
    let mut result = Vec::new();
    result.extend_from_slice(selector);
    result.extend_from_slice(&word(32));
    result.extend_from_slice(&word(encoded_items.len()));
    let mut offset = encoded_items.len() * 32;
    for encoded in &encoded_items {
        result.extend_from_slice(&word(offset));
        offset += encoded.len();
    }
    for encoded in encoded_items {
        result.extend_from_slice(&encoded);
    }
    Ok(result)
}

fn decode_32(value: &str) -> Result<[u8; 32], PaymentError> {
    let bytes = hex::decode(value).map_err(|error| PaymentError::InvalidRequest(error.to_string()))?;
    bytes.try_into().map_err(|_| PaymentError::InvalidRequest("expected 32 bytes of hex".into()))
}

fn word(value: usize) -> [u8; 32] {
    let mut result = [0u8; 32];
    result[32 - std::mem::size_of::<usize>()..].copy_from_slice(&value.to_be_bytes());
    result
}

#[cfg(test)]
mod tests {
    use growl_auth::{Profile, WalletIdentity, WalletNetwork};
    use growl_core::merkle::build_proof;
    use growl_core::{merkle_root, sha256};
    use growl_econ::{Receipt, ReceiptDraft};
    use libp2p_identity::{Keypair, PeerId};
    use sha3::{Digest, Keccak256};

    use crate::{PaymentConfig, PaymentProduct, Verification};
    use super::*;

    struct Fixture {
        store: PaymentStore,
        profile_id: String,
        purchase_id: String,
        manifest: Manifest,
        buyer: Keypair,
        seeder: Keypair,
    }

    fn fixture() -> Fixture {
        let store = PaymentStore::open_in_memory().unwrap();
        let buyer = Keypair::generate_ed25519();
        let seeder = Keypair::generate_ed25519();
        let profile = Profile {
            id: "profile-a".into(), created_at_ms: 1, settings: serde_json::json!({}),
            wallets: vec![WalletIdentity {
                network: WalletNetwork::Evm,
                address: format!("0x{}", "11".repeat(20)), chain_id: 8453,
                created_at_ms: 1, last_verified_ms: 1,
            }],
        };
        let leaves: Vec<_> = (0..3u64).map(|index| sha256(&index.to_be_bytes())).collect();
        let root = growl_core::hash_to_hex(&merkle_root(&leaves).unwrap());
        let manifest = Manifest {
            version: 1, name: "product.bin".into(), size: 12, chunk_size: 4,
            chunk_hashes: leaves.iter().map(growl_core::hash_to_hex).collect(),
            root_hash: root.clone(), algo: "fixed".into(), product: None,
            content_version: None, chunk_lengths: vec![],
        };
        let config = PaymentConfig {
            evm_payment_contract: Some(format!("0x{}", "33".repeat(20))),
            evm_seller_address: Some(format!("0x{}", "55".repeat(20))),
            ..PaymentConfig::default()
        };
        let product = PaymentProduct {
            root_hash: root, title: "Product".into(), price_usd_micros: 100_000_000,
        };
        let purchase = store.create_purchase(
            &profile, &product, PaymentNetwork::Evm, &profile.wallets[0].address, &config,
        ).unwrap();
        store.bind_purchase_peer(
            &purchase.id, &profile.id, &PeerId::from_public_key(&buyer.public()).to_string(),
        ).unwrap();
        let transaction = format!("0x{}", "77".repeat(32));
        store.record_submission(&purchase.id, &profile.id, &transaction).unwrap();
        store.apply_verification(&purchase.id, &profile.id, Verification::Confirmed {
            tx_hash: transaction, block_number: Some(100), confirmations: 5,
        }).unwrap();
        Fixture {
            store, profile_id: profile.id, purchase_id: purchase.id,
            manifest, buyer, seeder,
        }
    }

    fn attestation(fixture: &Fixture, seeder: &Keypair, index: u64, account: &str) -> TransferAttestation {
        let receipt = Receipt::sign(ReceiptDraft {
            root_hash: fixture.manifest.root_hash.clone(), chunk_index: index,
            chunk_hash: fixture.manifest.chunk_hashes[index as usize].clone(), bytes: 4,
            seeder_peer: PeerId::from_public_key(&seeder.public()).to_string(),
            timestamp_ms: growl_econ::now_ms(),
        }, &fixture.buyer).unwrap();
        let mut value = TransferAttestation::co_sign(
            fixture.purchase_id.clone(), receipt, account.into(), seeder,
        ).unwrap();
        value.countersign(&fixture.buyer).unwrap();
        value
    }

    fn proof(fixture: &Fixture, index: u64) -> MerkleProof {
        let leaves = fixture.manifest.chunk_hashes.iter()
            .map(|hash| hash_from_hex(hash).unwrap()).collect::<Vec<_>>();
        build_proof(&leaves, index).unwrap()
    }

    #[test]
    fn validates_and_deduplicates_a_chunk_across_different_seeders() {
        let fixture = fixture();
        let first = attestation(&fixture, &fixture.seeder, 0, &format!("0x{}", "88".repeat(20)));
        let outcome = fixture.store.record_transfer_confirmation(
            &fixture.profile_id, &fixture.manifest, &proof(&fixture, 0), &first,
            growl_econ::now_ms(),
        ).unwrap();
        assert!(!outcome.duplicate);

        let other = Keypair::generate_ed25519();
        let second = attestation(&fixture, &other, 0, &format!("0x{}", "99".repeat(20)));
        let duplicate = fixture.store.record_transfer_confirmation(
            &fixture.profile_id, &fixture.manifest, &proof(&fixture, 0), &second,
            growl_econ::now_ms(),
        ).unwrap();
        assert!(duplicate.duplicate);
        assert_eq!(duplicate.confirmation_id, outcome.confirmation_id);
        let batch = fixture.store.prepare_settlement_batch(PaymentNetwork::Evm, 100).unwrap().unwrap();
        assert_eq!(batch.confirmation_count, 1);
        assert_eq!(batch.items[0].chunk_hashes.len(), 1);
    }

    #[test]
    fn rejects_invalid_merkle_proof_and_unbound_buyer() {
        let fixture = fixture();
        let value = attestation(&fixture, &fixture.seeder, 0, &format!("0x{}", "88".repeat(20)));
        let mut bad_proof = proof(&fixture, 0);
        bad_proof.steps[0].sibling = "00".repeat(32);
        assert!(fixture.store.record_transfer_confirmation(
            &fixture.profile_id, &fixture.manifest, &bad_proof, &value, growl_econ::now_ms(),
        ).is_err());
        assert!(fixture.store.record_transfer_confirmation(
            "another-profile", &fixture.manifest, &proof(&fixture, 0), &value, growl_econ::now_ms(),
        ).is_err());
    }

    #[test]
    fn batches_group_chunks_and_encode_evm_calldata() {
        let fixture = fixture();
        let account = format!("0x{}", "88".repeat(20));
        for index in 0..2 {
            let value = attestation(&fixture, &fixture.seeder, index, &account);
            fixture.store.record_transfer_confirmation(
                &fixture.profile_id, &fixture.manifest, &proof(&fixture, index), &value,
                growl_econ::now_ms(),
            ).unwrap();
        }
        let batch = fixture.store.prepare_settlement_batch(PaymentNetwork::Evm, 100).unwrap().unwrap();
        assert_eq!(batch.items.len(), 1);
        assert_eq!(batch.items[0].chunk_hashes.len(), 2);
        assert!(fixture.store.prepare_settlement_batch(PaymentNetwork::Evm, 100).unwrap().is_none());

        let calldata = encode_evm_settlement_batch(&batch).unwrap();
        assert_eq!(&calldata[..4], &Keccak256::digest(
            b"confirmTransfersBatch((bytes32,address,bytes32[])[])",
        )[..4]);
        assert_eq!(calldata.len(), 292);
        fixture.store.mark_settlement_submitted(batch.id, "0xabc").unwrap();
        fixture.store.mark_settlement_confirmed(batch.id).unwrap();
    }

    #[test]
    fn failed_submission_returns_confirmations_to_a_new_batch() {
        let fixture = fixture();
        let value = attestation(&fixture, &fixture.seeder, 0, &format!("0x{}", "88".repeat(20)));
        fixture.store.record_transfer_confirmation(
            &fixture.profile_id, &fixture.manifest, &proof(&fixture, 0), &value,
            growl_econ::now_ms(),
        ).unwrap();
        let first = fixture.store.prepare_settlement_batch(PaymentNetwork::Evm, 100).unwrap().unwrap();
        fixture.store.release_settlement_batch(first.id, "RPC unavailable").unwrap();
        let retry = fixture.store.prepare_settlement_batch(PaymentNetwork::Evm, 100).unwrap().unwrap();
        assert_ne!(retry.id, first.id);
        assert_eq!(retry.items[0].confirmation_ids, first.items[0].confirmation_ids);
    }
}
