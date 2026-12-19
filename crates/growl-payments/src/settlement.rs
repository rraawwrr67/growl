//! Verified off-chain transfer receipts and one final report per purchase.
//!
//! Buyer signatures are evidence of receipt, not proof that a physical network
//! transfer occurred. An independent verifier must review the report and fraud
//! signals before authorizing the immutable on-chain settlement.

use std::collections::{BTreeMap, BTreeSet};

use growl_core::{hash_from_hex, hash_to_hex, merkle_root, sha256, verify_proof, Manifest, MerkleProof};
use growl_econ::{receipt_timestamp_is_valid, TransferAttestation};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha3::{Digest, Keccak256};

use crate::evm::normalize_address;
use crate::model::{now_ms, PaymentError, PaymentNetwork, PaymentStatus};
use crate::store::{purchase_by_id, PaymentStore};
use crate::ton::normalize_ton_address;

pub const MAX_SETTLEMENT_RECIPIENTS: usize = 16;
pub const DOWNLOAD_SETTLEMENT_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const REPORT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfirmationOutcome {
    pub confirmation_id: i64,
    pub duplicate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadCompletion {
    Completed,
    ExpiredPartial,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptCommitment {
    pub receipt_id: String,
    pub chunk_index: u64,
    pub chunk_hash: String,
    pub bytes: u64,
    pub seeder_peer: String,
    pub seeder_account: String,
    pub attestation_hash: String,
    pub merkle_proof_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeederSettlement {
    pub seeder_account: String,
    pub seeder_peers: Vec<String>,
    pub confirmed_unique_bytes: u64,
    pub amount: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettlementReport {
    pub schema_version: u32,
    pub purchase_id: String,
    pub product_id: String,
    pub content_version: Option<u64>,
    pub network: PaymentNetwork,
    pub buyer_address: String,
    pub buyer_peer: String,
    pub distribution_budget: String,
    pub product_size: u64,
    pub total_unique_bytes: u64,
    pub status: DownloadCompletion,
    pub seeders: Vec<SeederSettlement>,
    pub receipts: Vec<ReceiptCommitment>,
    pub receipt_root: String,
    pub report_root: String,
    pub fraud_findings: Vec<String>,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferEvidence {
    pub attestation: TransferAttestation,
    pub merkle_proof: MerkleProof,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettlementEvidence {
    pub report: SettlementReport,
    pub transfers: Vec<TransferEvidence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettlementStatus {
    Prepared,
    Submitted,
    Confirmed,
}

impl SettlementStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Submitted => "submitted",
            Self::Confirmed => "confirmed",
        }
    }
}

impl PaymentStore {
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

    /// Verify both signatures and the content proof before durable off-chain storage.
    /// A chunk index can be credited only once within a purchase, across all seeders.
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
            return Err(PaymentError::InvalidTransfer("purchase payment is not confirmed".into()));
        }
        if self.settlement_status(&attestation.purchase_id)?.is_some() {
            return Err(PaymentError::InvalidTransfer("purchase report is already prepared".into()));
        }
        validate_attestation(&purchase.product_id, manifest, proof, attestation, Some(now_ms))?;
        let receipt = &attestation.receipt;
        let seeder_account = normalize_seeder_account(purchase.network, &attestation.seeder_account)?;
        if seeder_account == purchase.buyer_address {
            return Err(PaymentError::InvalidTransfer("buyer cannot be paid as a seeder".into()));
        }
        let chunk_index = i64::try_from(receipt.chunk_index)
            .map_err(|_| PaymentError::InvalidTransfer("chunk index exceeds SQLite range".into()))?;
        let bytes = i64::try_from(receipt.bytes)
            .map_err(|_| PaymentError::InvalidTransfer("chunk length exceeds SQLite range".into()))?;
        let attestation_json = serde_json::to_string(attestation)?;
        let proof_json = serde_json::to_string(proof)?;
        let inserted = self.conn.execute(
            "INSERT OR IGNORE INTO web3_transfer_confirmations
             (purchase_id, chunk_index, chunk_hash, bytes, seeder_peer, seeder_account,
              attestation_json, merkle_proof_json, status, created_at_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'pending',?9)",
            params![
                purchase.id, chunk_index, receipt.chunk_hash.to_ascii_lowercase(), bytes,
                receipt.seeder_peer, seeder_account, attestation_json, proof_json, crate::model::now_ms()?,
            ],
        )?;
        if inserted == 0 {
            let existing = self.conn.query_row(
                "SELECT id, chunk_hash FROM web3_transfer_confirmations
                 WHERE purchase_id = ?1 AND chunk_index = ?2",
                params![purchase.id, chunk_index],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            ).optional()?;
            return match existing {
                Some((confirmation_id, hash)) if hash.eq_ignore_ascii_case(&receipt.chunk_hash) => {
                    Ok(ConfirmationOutcome { confirmation_id, duplicate: true })
                }
                _ => Err(PaymentError::InvalidTransfer(
                    "chunk index was already confirmed with a different hash".into(),
                )),
            };
        }
        Ok(ConfirmationOutcome { confirmation_id: self.conn.last_insert_rowid(), duplicate: false })
    }

    /// Reverify every stored receipt and construct the immutable final report.
    /// Partial settlement is available only after the seven-day download window.
    pub fn prepare_settlement_report(
        &self,
        profile_id: &str,
        purchase_id: &str,
        manifest: &Manifest,
        completion: DownloadCompletion,
        accept_reviewed_findings: bool,
        created_at_ms: i64,
    ) -> Result<SettlementReport, PaymentError> {
        let purchase = purchase_by_id(&self.conn, purchase_id)?;
        if purchase.profile_id != profile_id {
            return Err(PaymentError::Unauthorized);
        }
        if let Some(report) = self.settlement_report(purchase_id)? {
            if report.status != completion || report.product_id != manifest.root_hash {
                return Err(PaymentError::InvalidRequest("purchase report is already immutable".into()));
            }
            return Ok(report);
        }
        if purchase.status != PaymentStatus::Confirmed {
            return Err(PaymentError::InvalidRequest("purchase payment is not confirmed".into()));
        }
        manifest.validate()?;
        if manifest.root_hash != purchase.product_id {
            return Err(PaymentError::InvalidRequest("manifest belongs to another product".into()));
        }
        if completion == DownloadCompletion::ExpiredPartial {
            let confirmed_at = purchase.confirmed_at_ms.ok_or_else(|| {
                PaymentError::InvalidRequest("purchase has no confirmation timestamp".into())
            })?;
            if created_at_ms < confirmed_at.saturating_add(DOWNLOAD_SETTLEMENT_WINDOW_MS) {
                return Err(PaymentError::InvalidRequest(
                    "partial settlement is locked until the download deadline".into(),
                ));
            }
        }

        let mut statement = self.conn.prepare(
            "SELECT attestation_json, merkle_proof_json FROM web3_transfer_confirmations
             WHERE purchase_id = ?1 ORDER BY chunk_index, id",
        )?;
        let stored = statement.query_map([purchase_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?.collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        if stored.is_empty() {
            return Err(PaymentError::InvalidRequest("no verified transfers for this purchase".into()));
        }

        let mut receipts = Vec::with_capacity(stored.len());
        let mut indexes = BTreeSet::new();
        let mut total_unique_bytes = 0_u64;
        let mut by_account: BTreeMap<String, (BTreeSet<String>, u64)> = BTreeMap::new();
        for (attestation_json, proof_json) in stored {
            let attestation: TransferAttestation = serde_json::from_str(&attestation_json)?;
            let proof: MerkleProof = serde_json::from_str(&proof_json)?;
            validate_attestation(&purchase.product_id, manifest, &proof, &attestation, None)?;
            if !indexes.insert(attestation.receipt.chunk_index) {
                return Err(PaymentError::InvalidTransfer("duplicate chunk index in report".into()));
            }
            let account = normalize_seeder_account(purchase.network, &attestation.seeder_account)?;
            if account == purchase.buyer_address {
                return Err(PaymentError::InvalidTransfer("buyer payout is forbidden".into()));
            }
            total_unique_bytes = total_unique_bytes.checked_add(attestation.receipt.bytes)
                .ok_or_else(|| PaymentError::InvalidTransfer("confirmed byte total overflow".into()))?;
            let entry = by_account.entry(account.clone()).or_default();
            entry.0.insert(attestation.receipt.seeder_peer.clone());
            entry.1 = entry.1.checked_add(attestation.receipt.bytes)
                .ok_or_else(|| PaymentError::InvalidTransfer("seeder byte total overflow".into()))?;
            let attestation_hash = hash_to_hex(&sha256(&domain_bytes(
                b"GROWL-TRANSFER-ATTESTATION-v1", attestation_json.as_bytes(),
            )));
            let merkle_proof_hash = hash_to_hex(&sha256(&domain_bytes(
                b"GROWL-TRANSFER-PROOF-v1", proof_json.as_bytes(),
            )));
            receipts.push(ReceiptCommitment {
                receipt_id: attestation_hash.clone(),
                chunk_index: attestation.receipt.chunk_index,
                chunk_hash: attestation.receipt.chunk_hash.to_ascii_lowercase(),
                bytes: attestation.receipt.bytes,
                seeder_peer: attestation.receipt.seeder_peer,
                seeder_account: account,
                attestation_hash,
                merkle_proof_hash,
            });
        }
        if completion == DownloadCompletion::Completed
            && (indexes.len() != manifest.chunk_hashes.len() || total_unique_bytes != manifest.size)
        {
            return Err(PaymentError::InvalidRequest(
                "completed report does not contain every unique manifest chunk".into(),
            ));
        }
        if total_unique_bytes == 0 || total_unique_bytes > manifest.size {
            return Err(PaymentError::InvalidTransfer("invalid unique byte total".into()));
        }

        let budget = distribution_budget(&purchase)?;
        let distributable = match completion {
            DownloadCompletion::Completed => budget,
            DownloadCompletion::ExpiredPartial => mul_div_floor(
                budget, total_unique_bytes, manifest.size,
            )?,
        };
        let mut seeders = Vec::with_capacity(by_account.len());
        for (account, (peers, bytes)) in by_account {
            seeders.push(SeederSettlement {
                seeder_account: account,
                seeder_peers: peers.into_iter().collect(),
                confirmed_unique_bytes: bytes,
                amount: mul_div_floor(distributable, bytes, total_unique_bytes)?.to_string(),
            });
        }
        if seeders.len() > MAX_SETTLEMENT_RECIPIENTS {
            return Err(PaymentError::InvalidRequest(format!(
                "one settlement supports at most {MAX_SETTLEMENT_RECIPIENTS} payout addresses"
            )));
        }
        if seeders.iter().any(|seeder| seeder.amount == "0") {
            return Err(PaymentError::InvalidRequest(
                "a seeder share rounds to zero; remove that payout or use a larger budget".into(),
            ));
        }

        let leaves = receipts.iter().map(receipt_leaf).collect::<Result<Vec<_>, _>>()?;
        let receipt_root = hash_to_hex(&merkle_root(&leaves)?);
        let fraud_findings = detect_related_nodes(&self.conn, &purchase, &receipts)?;
        if !fraud_findings.is_empty() && !accept_reviewed_findings {
            return Err(PaymentError::InvalidRequest(format!(
                "report requires independent verifier review: {}", fraud_findings.join(", ")
            )));
        }
        let buyer_peer = self.conn.query_row(
            "SELECT downloader_peer FROM web3_purchase_peers WHERE purchase_id = ?1",
            [&purchase.id], |row| row.get::<_, String>(0),
        ).optional()?.ok_or_else(|| PaymentError::InvalidRequest("purchase buyer peer is not bound".into()))?;
        let mut report = SettlementReport {
            schema_version: REPORT_SCHEMA_VERSION,
            purchase_id: purchase.id,
            product_id: purchase.product_id,
            content_version: manifest.content_version,
            network: purchase.network,
            buyer_address: purchase.buyer_address,
            buyer_peer,
            distribution_budget: budget.to_string(),
            product_size: manifest.size,
            total_unique_bytes,
            status: completion,
            seeders,
            receipts,
            receipt_root,
            report_root: String::new(),
            fraud_findings,
            created_at_ms,
        };
        report.report_root = compute_report_root(&report)?;
        let json = serde_json::to_string(&report)?;
        self.conn.execute(
            "INSERT INTO web3_settlement_reports
             (purchase_id, report_root, report_json, status, created_at_ms)
             VALUES (?1, ?2, ?3, 'prepared', ?4)",
            params![purchase_id, report.report_root, json, created_at_ms],
        )?;
        Ok(report)
    }

    /// Export all evidence for independent verification or direct P2P transfer.
    pub fn export_settlement_evidence(
        &self,
        profile_id: &str,
        purchase_id: &str,
    ) -> Result<SettlementEvidence, PaymentError> {
        let purchase = purchase_by_id(&self.conn, purchase_id)?;
        if purchase.profile_id != profile_id {
            return Err(PaymentError::Unauthorized);
        }
        let report = self.settlement_report(purchase_id)?
            .ok_or_else(|| PaymentError::InvalidRequest("settlement report is not prepared".into()))?;
        let mut statement = self.conn.prepare(
            "SELECT attestation_json, merkle_proof_json FROM web3_transfer_confirmations
             WHERE purchase_id = ?1 ORDER BY chunk_index, id",
        )?;
        let transfers = statement.query_map([purchase_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?.map(|row| {
            let (attestation, proof) = row?;
            Ok(TransferEvidence {
                attestation: serde_json::from_str(&attestation)?,
                merkle_proof: serde_json::from_str(&proof)?,
            })
        }).collect::<Result<Vec<_>, PaymentError>>()?;
        Ok(SettlementEvidence { report, transfers })
    }

    pub fn settlement_report(&self, purchase_id: &str) -> Result<Option<SettlementReport>, PaymentError> {
        let json: Option<String> = self.conn.query_row(
            "SELECT report_json FROM web3_settlement_reports WHERE purchase_id = ?1",
            [purchase_id], |row| row.get(0),
        ).optional()?;
        json.map(|json| {
            let report: SettlementReport = serde_json::from_str(&json)?;
            if compute_report_root(&report)? != report.report_root {
                return Err(PaymentError::InvalidRequest("stored settlement report was modified".into()));
            }
            Ok(report)
        }).transpose()
    }

    pub fn settlement_status(&self, purchase_id: &str) -> Result<Option<SettlementStatus>, PaymentError> {
        self.conn.query_row(
            "SELECT status FROM web3_settlement_reports WHERE purchase_id = ?1",
            [purchase_id], |row| row.get::<_, String>(0),
        ).optional()?.map(|status| match status.as_str() {
            "prepared" => Ok(Some(SettlementStatus::Prepared)),
            "submitted" => Ok(Some(SettlementStatus::Submitted)),
            "confirmed" => Ok(Some(SettlementStatus::Confirmed)),
            _ => Err(PaymentError::InvalidRequest("unknown settlement status".into())),
        }).transpose().map(Option::flatten)
    }

    pub fn mark_settlement_submitted(&self, purchase_id: &str, transaction_ref: &str) -> Result<(), PaymentError> {
        if transaction_ref.trim().is_empty() {
            return Err(PaymentError::InvalidRequest("settlement transaction reference is empty".into()));
        }
        let tx = self.conn.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE web3_settlement_reports SET status = 'submitted', transaction_ref = ?2,
             submitted_at_ms = ?3 WHERE purchase_id = ?1 AND status IN ('prepared', 'submitted')",
            params![purchase_id, transaction_ref, now_ms()?],
        )?;
        if changed == 0 {
            return Err(PaymentError::InvalidRequest("settlement report cannot be submitted".into()));
        }
        tx.execute(
            "UPDATE web3_transfer_confirmations SET status = 'submitted' WHERE purchase_id = ?1",
            [purchase_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn mark_settlement_confirmed(&self, purchase_id: &str) -> Result<(), PaymentError> {
        let tx = self.conn.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE web3_settlement_reports SET status = 'confirmed', confirmed_at_ms = ?2
             WHERE purchase_id = ?1 AND status IN ('submitted', 'confirmed')",
            params![purchase_id, now_ms()?],
        )?;
        if changed == 0 {
            return Err(PaymentError::InvalidRequest("settlement report cannot be confirmed".into()));
        }
        tx.execute(
            "UPDATE web3_transfer_confirmations SET status = 'confirmed' WHERE purchase_id = ?1",
            [purchase_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// A dropped wallet request can be retried only with the exact same report.
    pub fn release_settlement_submission(&self, purchase_id: &str, reason: &str) -> Result<(), PaymentError> {
        let changed = self.conn.execute(
            "UPDATE web3_settlement_reports SET status = 'prepared', failure_reason = ?2,
             transaction_ref = NULL, submitted_at_ms = NULL
             WHERE purchase_id = ?1 AND status = 'submitted'",
            params![purchase_id, reason],
        )?;
        if changed == 0 {
            return Err(PaymentError::InvalidRequest("submitted settlement cannot be released".into()));
        }
        self.conn.execute(
            "UPDATE web3_transfer_confirmations SET status = 'pending' WHERE purchase_id = ?1",
            [purchase_id],
        )?;
        Ok(())
    }
}

/// Verify an exported report and every original signature/proof without a database.
/// This establishes internal consistency and receipt authenticity, not physical transfer.
pub fn verify_settlement_evidence(
    manifest: &Manifest,
    evidence: &SettlementEvidence,
) -> Result<(), PaymentError> {
    let report = &evidence.report;
    manifest.validate()?;
    if manifest.root_hash != report.product_id || report.receipts.is_empty() {
        return Err(PaymentError::InvalidRequest("settlement evidence product mismatch".into()));
    }
    if evidence.transfers.len() != report.receipts.len()
        || compute_report_root(report)? != report.report_root
    {
        return Err(PaymentError::InvalidRequest("settlement evidence count or root mismatch".into()));
    }
    let mut total = 0_u64;
    let mut indexes = BTreeSet::new();
    let mut shares: BTreeMap<String, u64> = BTreeMap::new();
    let mut peers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (transfer, commitment) in evidence.transfers.iter().zip(&report.receipts) {
        let attestation = &transfer.attestation;
        if attestation.purchase_id != report.purchase_id
            || attestation.receipt.downloader_peer != report.buyer_peer
        {
            return Err(PaymentError::InvalidTransfer("evidence purchase or buyer mismatch".into()));
        }
        validate_attestation(&report.product_id, manifest, &transfer.merkle_proof, attestation, None)?;
        let account = normalize_seeder_account(report.network, &attestation.seeder_account)?;
        if account == report.buyer_address || !indexes.insert(attestation.receipt.chunk_index) {
            return Err(PaymentError::InvalidTransfer("duplicate chunk or buyer payout in evidence".into()));
        }
        let attestation_json = serde_json::to_string(attestation)?;
        let proof_json = serde_json::to_string(&transfer.merkle_proof)?;
        let attestation_hash = hash_to_hex(&sha256(&domain_bytes(
            b"GROWL-TRANSFER-ATTESTATION-v1", attestation_json.as_bytes(),
        )));
        let merkle_proof_hash = hash_to_hex(&sha256(&domain_bytes(
            b"GROWL-TRANSFER-PROOF-v1", proof_json.as_bytes(),
        )));
        let expected = ReceiptCommitment {
            receipt_id: attestation_hash.clone(),
            chunk_index: attestation.receipt.chunk_index,
            chunk_hash: attestation.receipt.chunk_hash.to_ascii_lowercase(),
            bytes: attestation.receipt.bytes,
            seeder_peer: attestation.receipt.seeder_peer.clone(),
            seeder_account: account.clone(),
            attestation_hash,
            merkle_proof_hash,
        };
        if &expected != commitment {
            return Err(PaymentError::InvalidTransfer("receipt commitment mismatch".into()));
        }
        total = total.checked_add(attestation.receipt.bytes)
            .ok_or_else(|| PaymentError::InvalidTransfer("evidence byte overflow".into()))?;
        *shares.entry(account.clone()).or_default() += attestation.receipt.bytes;
        peers.entry(account).or_default().insert(attestation.receipt.seeder_peer.clone());
    }
    if total != report.total_unique_bytes || total > manifest.size {
        return Err(PaymentError::InvalidTransfer("evidence total mismatch".into()));
    }
    let budget = report.distribution_budget.parse::<u64>()
        .map_err(|_| PaymentError::InvalidRequest("invalid report budget".into()))?;
    let distributable = match report.status {
        DownloadCompletion::Completed => {
            if total != manifest.size { return Err(PaymentError::InvalidRequest("incomplete final report".into())); }
            budget
        }
        DownloadCompletion::ExpiredPartial => mul_div_floor(budget, total, manifest.size)?,
    };
    for seeder in &report.seeders {
        let expected_peers = peers.remove(&seeder.seeder_account)
            .map(|values| values.into_iter().collect::<Vec<_>>());
        if shares.remove(&seeder.seeder_account) != Some(seeder.confirmed_unique_bytes)
            || expected_peers.as_ref() != Some(&seeder.seeder_peers)
            || seeder.amount != mul_div_floor(distributable, seeder.confirmed_unique_bytes, total)?.to_string()
        {
            return Err(PaymentError::InvalidTransfer("seeder share mismatch".into()));
        }
        if seeder.seeder_peers.len() > 1 && !report.fraud_findings.contains(
            &format!("shared_payout_account:{}", seeder.seeder_account)
        ) {
            return Err(PaymentError::InvalidRequest("missing shared-account fraud finding".into()));
        }
    }
    if !shares.is_empty() {
        return Err(PaymentError::InvalidTransfer("missing seeder share".into()));
    }
    Ok(())
}

fn validate_attestation(
    product_id: &str,
    manifest: &Manifest,
    proof: &MerkleProof,
    attestation: &TransferAttestation,
    freshness_now_ms: Option<u64>,
) -> Result<(), PaymentError> {
    attestation.verify()?;
    let receipt = &attestation.receipt;
    if receipt.seeder_peer == receipt.downloader_peer {
        return Err(PaymentError::InvalidTransfer("self-transfer is not payable".into()));
    }
    if let Some(now) = freshness_now_ms {
        if !receipt_timestamp_is_valid(receipt.timestamp_ms, now) {
            return Err(PaymentError::InvalidTransfer("receipt timestamp is outside the accepted window".into()));
        }
    }
    if proof.chunk_index != receipt.chunk_index {
        return Err(PaymentError::InvalidTransfer("Merkle proof index does not match the receipt".into()));
    }
    if receipt.root_hash != product_id || manifest.root_hash != product_id {
        return Err(PaymentError::InvalidTransfer("receipt or manifest belongs to another product".into()));
    }
    let expected_hash = manifest.chunk_hashes.get(receipt.chunk_index as usize)
        .ok_or_else(|| PaymentError::InvalidTransfer("chunk index is outside the manifest".into()))?;
    if !expected_hash.eq_ignore_ascii_case(&receipt.chunk_hash)
        || manifest.chunk_len(receipt.chunk_index) != Some(receipt.bytes)
    {
        return Err(PaymentError::InvalidTransfer("chunk hash or byte length does not match the manifest".into()));
    }
    let leaf = hash_from_hex(&receipt.chunk_hash)?;
    let root = hash_from_hex(product_id)?;
    if !verify_proof(&leaf, proof, &root)? {
        return Err(PaymentError::InvalidTransfer("chunk is not included in the product Merkle tree".into()));
    }
    if leaf.iter().all(|byte| *byte == 0) {
        return Err(PaymentError::InvalidTransfer("zero chunk hash is not payable".into()));
    }
    Ok(())
}

fn normalize_seeder_account(network: PaymentNetwork, account: &str) -> Result<String, PaymentError> {
    match network {
        PaymentNetwork::Evm => normalize_address(account),
        PaymentNetwork::Ton => normalize_ton_address(account),
    }
}

fn distribution_budget(purchase: &crate::Purchase) -> Result<u64, PaymentError> {
    let amount = purchase.amount.parse::<u64>()
        .map_err(|_| PaymentError::InvalidRequest("purchase amount exceeds supported range".into()))?;
    let author = mul_div_floor(amount, 9_000, 10_000)?;
    amount.checked_sub(author).ok_or_else(|| PaymentError::InvalidRequest("invalid purchase split".into()))
}

fn mul_div_floor(value: u64, numerator: u64, denominator: u64) -> Result<u64, PaymentError> {
    if denominator == 0 {
        return Err(PaymentError::InvalidRequest("zero settlement denominator".into()));
    }
    let result = (value as u128).checked_mul(numerator as u128)
        .ok_or_else(|| PaymentError::InvalidRequest("settlement arithmetic overflow".into()))? / denominator as u128;
    u64::try_from(result).map_err(|_| PaymentError::InvalidRequest("settlement amount overflow".into()))
}

fn receipt_leaf(receipt: &ReceiptCommitment) -> Result<[u8; 32], PaymentError> {
    let mut bytes = b"GROWL-RECEIPT-LEAF-v1\0".to_vec();
    push_text(&mut bytes, &receipt.receipt_id);
    push_text(&mut bytes, &receipt.chunk_hash);
    push_text(&mut bytes, &receipt.seeder_peer);
    push_text(&mut bytes, &receipt.seeder_account);
    push_text(&mut bytes, &receipt.attestation_hash);
    push_text(&mut bytes, &receipt.merkle_proof_hash);
    bytes.extend_from_slice(&receipt.chunk_index.to_be_bytes());
    bytes.extend_from_slice(&receipt.bytes.to_be_bytes());
    Ok(sha256(&bytes))
}

fn compute_report_root(report: &SettlementReport) -> Result<String, PaymentError> {
    if report.schema_version != REPORT_SCHEMA_VERSION || report.receipts.is_empty() {
        return Err(PaymentError::InvalidRequest("invalid settlement report shape".into()));
    }
    let leaves = report.receipts.iter().map(receipt_leaf).collect::<Result<Vec<_>, _>>()?;
    if hash_to_hex(&merkle_root(&leaves)?) != report.receipt_root {
        return Err(PaymentError::InvalidRequest("receipt root mismatch".into()));
    }
    let mut bytes = b"GROWL-SETTLEMENT-REPORT-v1\0".to_vec();
    for value in [
        &report.purchase_id, &report.product_id, &report.buyer_address, &report.buyer_peer,
        &report.distribution_budget, &report.receipt_root,
    ] {
        push_text(&mut bytes, value);
    }
    push_text(&mut bytes, report.network.as_str());
    bytes.extend_from_slice(&report.schema_version.to_be_bytes());
    bytes.extend_from_slice(&report.content_version.unwrap_or(0).to_be_bytes());
    bytes.extend_from_slice(&report.product_size.to_be_bytes());
    bytes.extend_from_slice(&report.total_unique_bytes.to_be_bytes());
    bytes.push(match report.status { DownloadCompletion::Completed => 1, DownloadCompletion::ExpiredPartial => 2 });
    for seeder in &report.seeders {
        push_text(&mut bytes, &seeder.seeder_account);
        push_text(&mut bytes, &seeder.amount);
        bytes.extend_from_slice(&seeder.confirmed_unique_bytes.to_be_bytes());
        for peer in &seeder.seeder_peers { push_text(&mut bytes, peer); }
    }
    for finding in &report.fraud_findings { push_text(&mut bytes, finding); }
    Ok(hash_to_hex(&sha256(&bytes)))
}

fn push_text(bytes: &mut Vec<u8>, value: &str) {
    bytes.extend_from_slice(&(value.len() as u64).to_be_bytes());
    bytes.extend_from_slice(value.as_bytes());
}

fn domain_bytes(domain: &[u8], value: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(domain.len() + 9 + value.len());
    bytes.extend_from_slice(domain);
    bytes.push(0);
    bytes.extend_from_slice(&(value.len() as u64).to_be_bytes());
    bytes.extend_from_slice(value);
    bytes
}

fn detect_related_nodes(
    conn: &rusqlite::Connection,
    purchase: &crate::Purchase,
    receipts: &[ReceiptCommitment],
) -> Result<Vec<String>, PaymentError> {
    let buyer_peer: Option<String> = conn.query_row(
        "SELECT downloader_peer FROM web3_purchase_peers WHERE purchase_id = ?1",
        [&purchase.id], |row| row.get(0),
    ).optional()?;
    let mut findings = BTreeSet::new();
    let mut accounts: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for receipt in receipts {
        accounts.entry(&receipt.seeder_account).or_default().insert(&receipt.seeder_peer);
        if receipt.seeder_account == purchase.buyer_address {
            findings.insert("buyer_payout_address".to_owned());
        }
        if let Some(buyer_peer) = &buyer_peer {
            let reciprocal: Option<i64> = conn.query_row(
                "SELECT 1 FROM web3_transfer_confirmations
                 WHERE purchase_id <> ?1 AND seeder_peer = ?2
                   AND json_extract(attestation_json, '$.receipt.downloader_peer') = ?3 LIMIT 1",
                params![purchase.id, buyer_peer, receipt.seeder_peer], |row| row.get(0),
            ).optional()?;
            if reciprocal.is_some() {
                findings.insert(format!("reciprocal_transfers:{}", receipt.seeder_peer));
            }
        }
    }
    for (account, peers) in accounts {
        if peers.len() > 1 {
            findings.insert(format!("shared_payout_account:{account}"));
        }
    }
    Ok(findings.into_iter().collect())
}

/// ABI for `settlePurchase(bytes32,bytes32,uint64,uint64,bool,(address,uint64)[])`.
/// Amounts are deliberately absent: the contract recomputes them from byte shares.
pub fn encode_evm_settlement_report(report: &SettlementReport) -> Result<Vec<u8>, PaymentError> {
    if report.seeders.len() > MAX_SETTLEMENT_RECIPIENTS {
        return Err(PaymentError::InvalidRequest("too many settlement recipients".into()));
    }
    let selector = &Keccak256::digest(
        b"settlePurchase(bytes32,bytes32,uint64,uint64,bool,(address,uint64)[])",
    )[..4];
    let purchase = decode_32(&report.purchase_id)?;
    let report_root = decode_32(&report.report_root)?;
    let total = word_u64(report.total_unique_bytes);
    let version = word_u64(report.content_version.unwrap_or(0));
    let complete = word_u64(u64::from(report.status == DownloadCompletion::Completed));
    let offset = word(6 * 32);
    let count = word(report.seeders.len());
    let mut result = Vec::new();
    result.extend_from_slice(selector);
    result.extend_from_slice(&purchase);
    result.extend_from_slice(&report_root);
    result.extend_from_slice(&version);
    result.extend_from_slice(&total);
    result.extend_from_slice(&complete);
    result.extend_from_slice(&offset);
    result.extend_from_slice(&count);
    for seeder in &report.seeders {
        let account = normalize_address(&seeder.seeder_account)?;
        let account = hex::decode(&account[2..])
            .map_err(|error| PaymentError::InvalidRequest(error.to_string()))?;
        result.extend_from_slice(&[0_u8; 12]);
        result.extend_from_slice(&account);
        result.extend_from_slice(&word_u64(seeder.confirmed_unique_bytes));
    }
    Ok(result)
}

fn decode_32(value: &str) -> Result<[u8; 32], PaymentError> {
    let bytes = hex::decode(value).map_err(|error| PaymentError::InvalidRequest(error.to_string()))?;
    bytes.try_into().map_err(|_| PaymentError::InvalidRequest("expected 32 bytes of hex".into()))
}

fn word(value: usize) -> [u8; 32] {
    let mut result = [0_u8; 32];
    result[32 - std::mem::size_of::<usize>()..].copy_from_slice(&value.to_be_bytes());
    result
}

fn word_u64(value: u64) -> [u8; 32] {
    let mut result = [0_u8; 32];
    result[24..].copy_from_slice(&value.to_be_bytes());
    result
}

#[cfg(test)]
mod tests {
    use growl_auth::{Profile, WalletIdentity, WalletNetwork};
    use growl_core::merkle::build_proof;
    use growl_econ::{Receipt, ReceiptDraft};
    use libp2p_identity::{Keypair, PeerId};

    use crate::{PaymentConfig, PaymentProduct, Verification};
    use super::*;

    struct Fixture {
        store: PaymentStore,
        profile_id: String,
        purchase_id: String,
        manifest: Manifest,
        buyer: Keypair,
    }

    fn fixture(chunk_count: u64) -> Fixture {
        let store = PaymentStore::open_in_memory().unwrap();
        let buyer = Keypair::generate_ed25519();
        let profile = Profile {
            id: "profile-a".into(), created_at_ms: 1, settings: serde_json::json!({}),
            wallets: vec![WalletIdentity {
                network: WalletNetwork::Evm,
                address: format!("0x{}", "11".repeat(20)), chain_id: 8453,
                created_at_ms: 1, last_verified_ms: 1,
            }],
        };
        let leaves: Vec<_> = (0..chunk_count).map(|index| sha256(&index.to_be_bytes())).collect();
        let root = hash_to_hex(&merkle_root(&leaves).unwrap());
        let manifest = Manifest {
            version: 1, name: "product.bin".into(), size: chunk_count * 4, chunk_size: 4,
            chunk_hashes: leaves.iter().map(hash_to_hex).collect(), root_hash: root.clone(),
            algo: "fixed".into(), product: Some("game".into()), content_version: Some(7),
            price_usd_micros: None, cover: None, entry_path: None, chunk_lengths: vec![], product_type: None, platforms: vec![], publisher: None,
        };
        let config = PaymentConfig {
            evm_payment_contract: Some(format!("0x{}", "33".repeat(20))),
            evm_seller_address: Some(format!("0x{}", "55".repeat(20))),
            ..PaymentConfig::default()
        };
        let product = PaymentProduct { root_hash: root, title: "Product".into(), price_usd_micros: 100_000_000 };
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
        Fixture { store, profile_id: profile.id, purchase_id: purchase.id, manifest, buyer }
    }

    fn attest(fixture: &Fixture, seeder: &Keypair, index: u64, account_byte: u8) {
        let receipt = Receipt::sign(ReceiptDraft {
            root_hash: fixture.manifest.root_hash.clone(), chunk_index: index,
            chunk_hash: fixture.manifest.chunk_hashes[index as usize].clone(), bytes: 4,
            seeder_peer: PeerId::from_public_key(&seeder.public()).to_string(),
            timestamp_ms: growl_econ::now_ms(),
        }, &fixture.buyer).unwrap();
        let mut value = TransferAttestation::co_sign(
            fixture.purchase_id.clone(), receipt,
            format!("0x{}", hex::encode([account_byte; 20])), seeder,
        ).unwrap();
        value.countersign(&fixture.buyer).unwrap();
        let leaves = fixture.manifest.chunk_hashes.iter()
            .map(|hash| hash_from_hex(hash).unwrap()).collect::<Vec<_>>();
        let proof = build_proof(&leaves, index).unwrap();
        fixture.store.record_transfer_confirmation(
            &fixture.profile_id, &fixture.manifest, &proof, &value, growl_econ::now_ms(),
        ).unwrap();
    }

    #[test]
    fn aggregates_899_receipts_into_one_report_and_three_payouts() {
        let fixture = fixture(899);
        let seeders = [Keypair::generate_ed25519(), Keypair::generate_ed25519(), Keypair::generate_ed25519()];
        for index in 0..899 {
            attest(&fixture, &seeders[index as usize % 3], index, 0x88 + (index % 3) as u8);
        }
        let report = fixture.store.prepare_settlement_report(
            &fixture.profile_id, &fixture.purchase_id, &fixture.manifest,
            DownloadCompletion::Completed, false, now_ms().unwrap(),
        ).unwrap();
        assert_eq!(report.receipts.len(), 899);
        assert_eq!(report.total_unique_bytes, 3_596);
        assert_eq!(report.distribution_budget, "10000000");
        assert_eq!(report.seeders.len(), 3);
        assert_eq!(report.seeders.iter().map(|s| s.amount.parse::<u64>().unwrap()).sum::<u64>(), 9_999_999);
        let evidence = fixture.store.export_settlement_evidence(&fixture.profile_id, &fixture.purchase_id).unwrap();
        verify_settlement_evidence(&fixture.manifest, &evidence).unwrap();
        let mut invalid = evidence;
        invalid.transfers[0].attestation.seeder_account = format!("0x{}", "01".repeat(20));
        assert!(verify_settlement_evidence(&fixture.manifest, &invalid).is_err());
        let calldata = encode_evm_settlement_report(&report).unwrap();
        assert_eq!(calldata.len(), 4 + 6 * 32 + 32 + 3 * 64);
        let again = fixture.store.prepare_settlement_report(
            &fixture.profile_id, &fixture.purchase_id, &fixture.manifest,
            DownloadCompletion::Completed, false, now_ms().unwrap() + 1,
        ).unwrap();
        assert_eq!(again.report_root, report.report_root);
    }

    #[test]
    fn rejects_tampering_reuse_and_early_partial_settlement() {
        let fixture = fixture(3);
        let seeder = Keypair::generate_ed25519();
        attest(&fixture, &seeder, 0, 0x88);
        attest(&fixture, &seeder, 0, 0x88);
        assert!(fixture.store.prepare_settlement_report(
            &fixture.profile_id, &fixture.purchase_id, &fixture.manifest,
            DownloadCompletion::Completed, false, now_ms().unwrap(),
        ).is_err());
        assert!(fixture.store.prepare_settlement_report(
            &fixture.profile_id, &fixture.purchase_id, &fixture.manifest,
            DownloadCompletion::ExpiredPartial, false, now_ms().unwrap(),
        ).is_err());
        let future = now_ms().unwrap() + DOWNLOAD_SETTLEMENT_WINDOW_MS;
        let report = fixture.store.prepare_settlement_report(
            &fixture.profile_id, &fixture.purchase_id, &fixture.manifest,
            DownloadCompletion::ExpiredPartial, false, future,
        ).unwrap();
        assert_eq!(report.total_unique_bytes, 4);
        assert_eq!(report.seeders[0].amount, "3333333");
        let mut tampered = report.clone();
        tampered.seeders[0].amount = "9999999".into();
        assert_ne!(compute_report_root(&tampered).unwrap(), report.report_root);
    }

    #[test]
    fn related_payout_accounts_require_explicit_review() {
        let fixture = fixture(2);
        let first = Keypair::generate_ed25519();
        let second = Keypair::generate_ed25519();
        attest(&fixture, &first, 0, 0x88);
        attest(&fixture, &second, 1, 0x88);
        assert!(fixture.store.prepare_settlement_report(
            &fixture.profile_id, &fixture.purchase_id, &fixture.manifest,
            DownloadCompletion::Completed, false, now_ms().unwrap(),
        ).is_err());
        let report = fixture.store.prepare_settlement_report(
            &fixture.profile_id, &fixture.purchase_id, &fixture.manifest,
            DownloadCompletion::Completed, true, now_ms().unwrap(),
        ).unwrap();
        assert!(report.fraud_findings[0].starts_with("shared_payout_account:"));
        assert_eq!(report.seeders.len(), 1);
        assert_eq!(report.seeders[0].seeder_peers.len(), 2);
    }
}
