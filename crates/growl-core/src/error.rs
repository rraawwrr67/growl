use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid hex: {0}")]
    InvalidHex(String),

    #[error("manifest serialization error: {0}")]
    ManifestSerde(String),

    #[error("invalid manifest: {0}")]
    InvalidManifest(String),

    #[error("publisher verification failed: {0}")]
    InvalidPublisher(String),

    #[error("chunk verification failed at index {index}: expected {expected}, got {actual}")]
    ChunkMismatch {
        index: u64,
        expected: String,
        actual: String,
    },

    #[error("merkle proof verification failed")]
    ProofInvalid,

    #[error("empty input: cannot build a Merkle tree with zero leaves")]
    EmptyTree,
}

impl From<serde_json::Error> for CoreError {
    fn from(e: serde_json::Error) -> Self {
        CoreError::ManifestSerde(e.to_string())
    }
}
