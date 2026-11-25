//! Wire protocol messages.
//!
//! Chunks travel as hex strings inside JSON — simple and debuggable.
//! The 33 % overhead of hex is acceptable for the prototype; a raw
//! binary framing (or CBOR + serde_bytes) is a planned optimization.

use serde::{Deserialize, Serialize};

use growl_core::Manifest;

/// libp2p protocol name for manifest/chunk exchange.
pub const PROTOCOL_NAME: &str = "/growl/exchange/1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum GrowlRequest {
    /// Ask a peer for the manifest of a content ID.
    GetManifest { root_hash: String },
    /// Ask a peer for one chunk of a content ID.
    GetChunk { root_hash: String, index: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum GrowlResponse {
    Manifest { manifest: Manifest },
    /// Hex-encoded chunk payload.
    Chunk { index: u64, data_hex: String },
    /// The peer does not have this content (or this chunk).
    NotFound,
}
