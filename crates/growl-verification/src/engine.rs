use std::path::Path;
use std::sync::Arc;

use libp2p::identity::Keypair;

use crate::error::VerificationError;
use crate::malware::{MalwareScan, MalwareScanner};
use crate::model::{
    CheckType, FindingSeverity, ScanStatus, ToolInfo, VerificationFinding, VerificationSummary,
    VerifiedFile,
};
use crate::report::{subject, subject_v2, VerificationReport};
use crate::sandbox::{SandboxScan, SandboxVerifier};
use crate::structural::{scan_archive, StructuralLimits};
use crate::verifier::VerifierIdentity;
use growl_core::Manifest;

pub struct VerificationEngine {
    limits: StructuralLimits,
    malware: MalwareScanner,
    sandbox: Option<Arc<dyn SandboxVerifier>>,
}

impl Default for VerificationEngine {
    fn default() -> Self {
        Self::new(MalwareScanner::default())
    }
}

impl VerificationEngine {
    pub fn new(malware: MalwareScanner) -> Self {
        Self {
            limits: StructuralLimits::default(),
            malware,
            sandbox: None,
        }
    }

    pub fn with_clamav() -> Self {
        Self::new(MalwareScanner::with_clamav())
    }

    pub fn with_limits(mut self, limits: StructuralLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn with_sandbox(mut self, sandbox: Arc<dyn SandboxVerifier>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }

    pub fn scan(
        &self,
        manifest: &Manifest,
        archive_path: &Path,
        identity: &Keypair,
        checked_at_ms: u64,
    ) -> Result<VerificationRun, VerificationError> {
        self.scan_inner(
            manifest,
            archive_path,
            ReportSigner::Legacy(identity),
            checked_at_ms,
            checked_at_ms,
        )
    }

    pub fn scan_with_verifier(
        &self,
        manifest: &Manifest,
        archive_path: &Path,
        identity: &VerifierIdentity,
        started_at_ms: u64,
        completed_at_ms: u64,
    ) -> Result<VerificationRun, VerificationError> {
        self.scan_inner(
            manifest,
            archive_path,
            ReportSigner::Verifier(identity),
            started_at_ms,
            completed_at_ms,
        )
    }

    fn scan_inner(
        &self,
        manifest: &Manifest,
        archive_path: &Path,
        signer: ReportSigner<'_>,
        started_at_ms: u64,
        completed_at_ms: u64,
    ) -> Result<VerificationRun, VerificationError> {
        manifest.validate()?;
        let structural = scan_archive(manifest, archive_path, &self.limits);
        let files = structural
            .files
            .iter()
            .map(|file| file.info.clone())
            .collect::<Vec<_>>();
        let static_scan = if structural.payload_verified {
            crate::static_analysis::analyze(&structural.files)
        } else {
            crate::static_analysis::StaticScan {
                status: ScanStatus::ScanFailed,
                findings: vec![VerificationFinding::new(
                    "STATIC_SKIPPED",
                    FindingSeverity::Warning,
                    "Static analysis was skipped because payload integrity failed",
                    None,
                )],
            }
        };
        let malware_scans = if structural.payload_verified {
            self.malware.scan_package(archive_path)
        } else {
            vec![MalwareScan {
                tool: ToolInfo::new("malware", "not run"),
                status: ScanStatus::ScanFailed,
                findings: vec![],
                error: Some("Malware scan skipped because payload integrity failed".into()),
            }]
        };
        let sandbox_scan = match &self.sandbox {
            Some(sandbox) => sandbox.verify(manifest, archive_path).unwrap_or_else(|error| {
                SandboxScan {
                    tool: ToolInfo::new(sandbox.name(), "provider error"),
                    status: ScanStatus::ScanFailed,
                    findings: vec![],
                    error: Some(error),
                }
            }),
            None => crate::sandbox::not_configured(),
        };

        let mut reports = Vec::new();
        reports.push(signed_report(
            manifest,
            files.clone(),
            signer,
            CheckType::Structural,
            ToolInfo::new("growl-structural", "1"),
            started_at_ms,
            completed_at_ms,
            structural.status,
            structural.findings,
            (structural.status == ScanStatus::ScanFailed)
                .then(|| "Structural scan did not complete successfully".into()),
        )?);
        reports.push(signed_report(
            manifest,
            files.clone(),
            signer,
            CheckType::StaticAnalysis,
            ToolInfo::new("growl-static", "1"),
            started_at_ms,
            completed_at_ms,
            static_scan.status,
            static_scan.findings,
            (static_scan.status == ScanStatus::ScanFailed)
                .then(|| "Static analysis did not complete successfully".into()),
        )?);
        for scan in malware_scans {
            reports.push(signed_report(
                manifest,
                files.clone(),
                signer,
                CheckType::Malware,
                scan.tool,
                started_at_ms,
                completed_at_ms,
                scan.status,
                scan.findings,
                scan.error,
            )?);
        }
        reports.push(signed_report(
            manifest,
            files,
            signer,
            CheckType::Sandbox,
            sandbox_scan.tool,
            started_at_ms,
            completed_at_ms,
            sandbox_scan.status,
            sandbox_scan.findings,
            sandbox_scan.error,
        )?);
        let summary = VerificationSummary::from_records(
            reports.iter().map(VerificationReport::record).collect(),
            false,
        );
        Ok(VerificationRun { reports, summary })
    }
}

#[derive(Clone, Copy)]
enum ReportSigner<'a> {
    Legacy(&'a Keypair),
    Verifier(&'a VerifierIdentity),
}

#[allow(clippy::too_many_arguments)]
fn signed_report(
    manifest: &Manifest,
    files: Vec<VerifiedFile>,
    signer: ReportSigner<'_>,
    check_type: CheckType,
    tool: ToolInfo,
    started_at_ms: u64,
    completed_at_ms: u64,
    status: ScanStatus,
    findings: Vec<VerificationFinding>,
    error: Option<String>,
) -> Result<VerificationReport, VerificationError> {
    match signer {
        ReportSigner::Legacy(identity) => VerificationReport::sign(
            subject(
                manifest,
                files,
                identity,
                check_type,
                tool,
                completed_at_ms,
                status,
                findings,
                error,
            )?,
            identity,
        ),
        ReportSigner::Verifier(identity) => VerificationReport::sign_with_verifier(
            subject_v2(
                manifest,
                files,
                identity,
                check_type,
                tool,
                started_at_ms,
                completed_at_ms,
                status,
                findings,
                error,
            )?,
            identity,
        ),
    }
}

#[derive(Debug)]
pub struct VerificationRun {
    pub reports: Vec<VerificationReport>,
    pub summary: VerificationSummary,
}
