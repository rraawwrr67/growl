use std::path::Path;

use crate::model::{FindingSeverity, ScanStatus, ToolInfo, VerificationFinding};
use growl_core::Manifest;

#[derive(Debug)]
pub struct SandboxScan {
    pub tool: ToolInfo,
    pub status: ScanStatus,
    pub findings: Vec<VerificationFinding>,
    pub error: Option<String>,
}

pub trait SandboxVerifier: Send + Sync {
    fn name(&self) -> &str;

    /// Implementations must run untrusted code only inside an externally managed
    /// isolation boundary, never directly on the Growl user's host system.
    fn verify(&self, manifest: &Manifest, archive_path: &Path) -> Result<SandboxScan, String>;
}

pub fn not_configured() -> SandboxScan {
    SandboxScan {
        tool: ToolInfo::new("sandbox", "no isolated provider configured"),
        status: ScanStatus::NotScanned,
        findings: vec![VerificationFinding::new(
            "SANDBOX_NOT_CONFIGURED",
            FindingSeverity::Info,
            "Sandbox verification was not performed; the game was not executed",
            None,
        )],
        error: None,
    }
}
