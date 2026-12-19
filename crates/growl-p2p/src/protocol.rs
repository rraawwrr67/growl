//! Wire protocol messages.
//!
//! Chunks travel as hex strings inside JSON — simple and debuggable.
//! The 33 % overhead of hex is acceptable for the prototype; a raw
//! binary framing (or CBOR + serde_bytes) is a planned optimization.

use serde::{Deserialize, Serialize};

use growl_core::Manifest;
use growl_econ::{Receipt, TransferAttestation};
use growl_payments::PaymentNetwork;

/// libp2p protocol name for manifest/chunk exchange.
pub const PROTOCOL_NAME: &str = "/growl/exchange/1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum GrowlRequest {
    /// Ask a peer for the manifest of a content ID.
    GetManifest { root_hash: String },
    /// Ask a peer for one chunk of a content ID.
    GetChunk { root_hash: String, index: u64 },
    /// Deliver a signed receipt for a previously received chunk.
    SubmitReceipt { receipt: Receipt },
    /// Ask the seeder to bind a verified receipt to a purchase and payout account.
    /// This separate variant keeps ordinary Receipt/Ack peers compatible.
    SubmitTransferReceipt {
        receipt: Receipt,
        purchase_id: String,
        network: PaymentNetwork,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum GrowlResponse {
    Manifest { manifest: Manifest },
    /// Hex-encoded chunk payload.
    Chunk { index: u64, data_hex: String },
    /// Receipt accepted (or rejected — the seeder simply drops invalid ones).
    Ack,
    /// Seeder-signed stage of a purchase-bound transfer attestation.
    TransferAttestation { attestation: TransferAttestation },
    /// A monetary receipt was invalid or the seeder has no payout account.
    TransferRejected { reason: String },
    /// The peer does not have this content (or this chunk).
    NotFound,
    /// The sender exceeded the per-peer request budget and should back off.
    RateLimited,
}


/// Independent product indexers use a separate protocol from file exchange.
pub const INDEX_PROTOCOL_NAME: &str = "/growl/index/1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum IndexRequest {
    /// The indexer must resolve and verify both CIDs itself before accepting.
    Publish {
        publication: crate::discovery::PublishedProduct,
    },
    Search {
        query: String,
        limit: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexedProduct {
    pub publication: crate::discovery::PublishedProduct,
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum IndexResponse {
    Indexed,
    SearchResults { products: Vec<IndexedProduct> },
    Rejected { reason: String },
    RateLimited,
}

/// Independent signed game verification exchange. Game bytes stay on /growl/exchange/1.
pub const VERIFICATION_PROTOCOL_NAME: &str = "/growl/verification/1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum VerificationRequest {
    PublishReport {
        report: growl_verification::VerificationReport,
    },
    GetReports {
        release_id: String,
        manifest_hash: String,
        limit: u32,
    },
    GetReleaseCandidates {
        since_ms: u64,
        limit: u32,
    },
    PublishVerifierEvent {
        event: growl_verification::VerifierKeyEvent,
    },
    GetVerifierEvents {
        verifier_id: String,
    },
    PublishAntiSpamEvent {
        event: growl_antispam::AntiSpamEvent,
    },
    GetAntiSpamEvents {
        subject_id: String,
        after_event_id: Option<String>,
        limit: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum VerificationResponse {
    Accepted,
    Reports {
        reports: Vec<growl_verification::VerificationReport>,
    },
    ReleaseCandidates {
        releases: Vec<growl_verification::ReleaseCandidate>,
    },
    VerifierEvents {
        events: Vec<growl_verification::VerifierKeyEvent>,
    },
    AntiSpamEvents {
        events: Vec<growl_antispam::AntiSpamEvent>,
    },
    Rejected {
        reason: String,
    },
    RateLimited,
}
