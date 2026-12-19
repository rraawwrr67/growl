//! Growl core: content addressing for the stage-1 P2P prototype.
//!
//! A file is split into fixed-size chunks, each chunk is hashed with
//! SHA-256, and the chunk hashes form a Merkle tree whose root is the
//! content identifier of the whole file (the `root_hash` in the manifest).

pub mod cdc;
pub mod chunker;
pub mod error;
pub mod manifest;
pub mod merkle;
pub mod publisher;

pub use cdc::{chunk_bytes_cdc, chunk_file_cdc, CdcParams};

pub use chunker::{chunk_file, chunk_hashes, ChunkInfo, DEFAULT_CHUNK_SIZE};
pub use error::CoreError;
pub use manifest::Manifest;
pub use merkle::{merkle_root, verify_proof, MerkleProof, ProofStep, Side};
pub use publisher::{
    ProfileDraft, PublisherKeypair, PublisherProfile, PublisherVerification, SignedPublisherProfile,
    SignedRelease, PUBLISHER_KEY_STORE_SCHEMA, PUBLISHER_PROFILE_SCHEMA, RELEASE_SIGNATURE_SCHEMA,
};

/// 32-byte SHA-256 digest used everywhere in the protocol.
pub type Hash = [u8; 32];

/// Hex-encode a hash for display, logs and file names.
pub fn hash_to_hex(hash: &Hash) -> String {
    hex::encode(hash)
}

/// Decode a hex string back into a [`Hash`].
pub fn hash_from_hex(s: &str) -> Result<Hash, CoreError> {
    let bytes = hex::decode(s).map_err(|e| CoreError::InvalidHex(e.to_string()))?;
    let arr: Hash = bytes
        .try_into()
        .map_err(|_| CoreError::InvalidHex("expected 32 bytes".into()))?;
    Ok(arr)
}

/// SHA-256 of a byte slice.
pub fn sha256(data: &[u8]) -> Hash {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().into()
}
