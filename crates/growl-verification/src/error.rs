#[derive(Debug, thiserror::Error)]
pub enum VerificationError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("core validation failed: {0}")]
    Core(#[from] growl_core::CoreError),
    #[error("invalid verification report: {0}")]
    InvalidReport(String),
    #[error("invalid verifier identity: {0}")]
    InvalidVerifier(String),
    #[error("verification report does not match the release: {0}")]
    SubjectMismatch(String),
    #[error("payload integrity verification failed: {0}")]
    PayloadMismatch(String),
    #[error("signing failed: {0}")]
    Signing(String),
}
