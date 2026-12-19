pub mod engine;
pub mod error;
pub mod malware;
pub mod model;
pub mod report;
pub mod sandbox;
pub mod static_analysis;
pub mod structural;
pub mod trust;
pub mod verifier;

pub use engine::{VerificationEngine, VerificationRun};
pub use error::VerificationError;
pub use malware::{ClamAvEngine, MalwareEngine, MalwareOutcome, MalwareScanner};
pub use model::{
    CheckSummary, CheckType, FindingSeverity, ScanStatus, ScannedFile, ToolInfo,
    ReleaseCandidate, VerificationConflict, VerificationFinding, VerificationRecord,
    VerificationSummary, VerifiedFile,
};
pub use report::{
    manifest_hash, VerificationReport, VerificationReportPayload, LEGACY_VERIFICATION_REPORT_SCHEMA,
    MAX_REPORT_BYTES, VERIFICATION_REPORT_SCHEMA,
};
pub use verifier::{
    verifier_id_for_genesis, VerifierIdentity, VerifierKeyEvent, VerifierKeyEventKind,
    VerifierProfile, VERIFIER_KEY_EVENT_SCHEMA, VERIFIER_PROFILE_SCHEMA,
};
pub use sandbox::{SandboxScan, SandboxVerifier};
pub use trust::{LocalTrustPolicy, TrustMode, TrustedGroup};
pub use structural::{verify_payload, StructuralLimits};
