use libp2p::identity::{Keypair, PublicKey};
use libp2p::PeerId;
use serde::{Deserialize, Serialize};

use crate::error::VerificationError;
use crate::model::{CheckType, ScanStatus, ToolInfo, VerificationFinding, VerifiedFile};
use crate::verifier::{verifier_id_for_genesis, verifying_key, verify_signature, VerifierIdentity};
use growl_core::Manifest;

pub const LEGACY_VERIFICATION_REPORT_SCHEMA: &str = "growl.game-verification-report.v1";
pub const VERIFICATION_REPORT_SCHEMA: &str = "growl.game-verification-report.v2";
const LEGACY_REPORT_DOMAIN: &[u8] = b"growl.game-verification-report.v1\0";
const REPORT_DOMAIN: &[u8] = b"growl.game-verification-report.v2\0";
const LEGACY_REPORT_ID_DOMAIN: &[u8] = b"growl.game-verification-report-id.v1\0";
const REPORT_ID_DOMAIN: &[u8] = b"growl.game-verification-report-id.v2\0";
const MAX_REPORT_FILES: usize = 100_000;
const MAX_REPORT_FINDINGS: usize = 2_048;
pub const MAX_REPORT_BYTES: usize = 8 * 1024 * 1024;
const MAX_FUTURE_SKEW_MS: u64 = 10 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationReportPayload {
    pub schema: String,
    pub root_hash: String,
    pub release_id: Option<String>,
    pub publisher_id: Option<String>,
    pub manifest_hash: String,
    pub files: Vec<VerifiedFile>,
    pub verifier_id: String,
    pub verifier_public_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verifier_genesis_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_epoch: Option<u64>,
    pub check_type: CheckType,
    pub tool: ToolInfo,
    pub checked_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at_ms: Option<u64>,
    pub status: ScanStatus,
    pub findings: Vec<VerificationFinding>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationReport {
    pub report: VerificationReportPayload,
    pub report_id: String,
    pub algorithm: String,
    pub signature: String,
}

impl VerificationReport {
    pub fn sign(
        report: VerificationReportPayload,
        identity: &Keypair,
    ) -> Result<Self, VerificationError> {
        sign_v1(report, identity)
    }

    pub fn sign_with_verifier(
        report: VerificationReportPayload,
        identity: &VerifierIdentity,
    ) -> Result<Self, VerificationError> {
        if report.schema != VERIFICATION_REPORT_SCHEMA {
            return Err(invalid("v2 signer requires a v2 report payload"));
        }
        validate_shape(&report)?;
        let report_id = hex::encode(growl_core::sha256(&domain_bytes(
            REPORT_ID_DOMAIN,
            &report,
        )?));
        let signature = identity.sign(&domain_bytes(REPORT_DOMAIN, &report)?);
        Ok(Self {
            report,
            report_id,
            algorithm: "Ed25519".into(),
            signature: hex::encode(signature.to_bytes()),
        })
    }

    pub fn verify(&self) -> Result<(), VerificationError> {
        validate_shape(&self.report)?;
        if self.algorithm != "Ed25519" {
            return Err(invalid("unsupported report signature algorithm"));
        }
        if self.report.schema == LEGACY_VERIFICATION_REPORT_SCHEMA {
            let expected_id = hex::encode(growl_core::sha256(&domain_bytes(
                LEGACY_REPORT_ID_DOMAIN,
                &self.report,
            )?));
            if self.report_id != expected_id {
                return Err(invalid("report ID does not match the signed payload"));
            }
            let public = legacy_public_key(&self.report.verifier_public_key)?;
            if PeerId::from_public_key(&public).to_string() != self.report.verifier_id {
                return Err(invalid("verifier ID does not match the public key"));
            }
            let signature = hex::decode(&self.signature)
                .map_err(|_| invalid("report signature is not valid hex"))?;
            if !public.verify(&domain_bytes(LEGACY_REPORT_DOMAIN, &self.report)?, &signature) {
                return Err(invalid("invalid report signature"));
            }
            return Ok(());
        }
        let expected_id = hex::encode(growl_core::sha256(&domain_bytes(
            REPORT_ID_DOMAIN,
            &self.report,
        )?));
        if self.report_id != expected_id {
            return Err(invalid("report ID does not match the signed payload"));
        }
        verify_signature(
            &self.report.verifier_public_key,
            &domain_bytes(REPORT_DOMAIN, &self.report)?,
            &self.signature,
        )
    }

    pub fn is_v2(&self) -> bool {
        self.report.schema == VERIFICATION_REPORT_SCHEMA
    }

    pub fn validate_for_manifest(&self, manifest: &Manifest) -> Result<(), VerificationError> {
        self.verify()?;
        let publisher = manifest.verify_publisher()?;
        let expected_release = publisher.as_ref().map(|value| value.release_id.as_str());
        let expected_publisher = publisher.as_ref().map(|value| value.publisher_id.as_str());
        if self.report.root_hash != manifest.root_hash {
            return Err(subject_error("root hash differs"));
        }
        if self.report.release_id.as_deref() != expected_release {
            return Err(subject_error("release ID differs"));
        }
        if self.report.publisher_id.as_deref() != expected_publisher {
            return Err(subject_error("publisher ID differs"));
        }
        if self.report.manifest_hash != manifest_hash(manifest)? {
            return Err(subject_error("manifest hash differs"));
        }
        Ok(())
    }

    pub fn validate_for_payload(
        &self,
        manifest: &Manifest,
        archive_path: &std::path::Path,
    ) -> Result<(), VerificationError> {
        self.validate_for_manifest(manifest)?;
        crate::structural::verify_payload(manifest, archive_path)
    }

    pub fn record(&self) -> crate::VerificationRecord {
        crate::VerificationRecord {
            check_type: self.report.check_type,
            status: self.report.status,
            tool_name: self.report.tool.name.clone(),
            verifier_id: self.report.verifier_id.clone(),
            checked_at_ms: self.report.checked_at_ms,
        }
    }
}

fn sign_v1(
    report: VerificationReportPayload,
    identity: &Keypair,
) -> Result<VerificationReport, VerificationError> {
    if report.schema != LEGACY_VERIFICATION_REPORT_SCHEMA {
        return Err(invalid("legacy signer requires a v1 report payload"));
    }
    validate_shape(&report)?;
    let report_id = hex::encode(growl_core::sha256(&domain_bytes(
        LEGACY_REPORT_ID_DOMAIN,
        &report,
    )?));
    let signature = identity
        .sign(&domain_bytes(LEGACY_REPORT_DOMAIN, &report)?)
        .map_err(|error| VerificationError::Signing(error.to_string()))?;
    Ok(VerificationReport {
        report,
        report_id,
        algorithm: "Ed25519".into(),
        signature: hex::encode(signature),
    })
}

pub fn manifest_hash(manifest: &Manifest) -> Result<String, VerificationError> {
    Ok(hex::encode(growl_core::sha256(&serde_json::to_vec(
        manifest,
    )?)))
}

#[allow(clippy::too_many_arguments)]
pub fn subject(
    manifest: &Manifest,
    files: Vec<VerifiedFile>,
    verifier: &Keypair,
    check_type: CheckType,
    tool: ToolInfo,
    checked_at_ms: u64,
    status: ScanStatus,
    findings: Vec<VerificationFinding>,
    error: Option<String>,
) -> Result<VerificationReportPayload, VerificationError> {
    let publisher = manifest.verify_publisher()?;
    let public = verifier.public();
    Ok(VerificationReportPayload {
        schema: LEGACY_VERIFICATION_REPORT_SCHEMA.into(),
        root_hash: manifest.root_hash.clone(),
        release_id: publisher.as_ref().map(|value| value.release_id.clone()),
        publisher_id: publisher.as_ref().map(|value| value.publisher_id.clone()),
        manifest_hash: manifest_hash(manifest)?,
        files,
        verifier_id: PeerId::from_public_key(&public).to_string(),
        verifier_public_key: hex::encode(public.encode_protobuf()),
        verifier_genesis_public_key: None,
        key_epoch: None,
        check_type,
        tool,
        checked_at_ms,
        started_at_ms: None,
        completed_at_ms: None,
        status,
        findings,
        error,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn subject_v2(
    manifest: &Manifest,
    files: Vec<VerifiedFile>,
    verifier: &VerifierIdentity,
    check_type: CheckType,
    tool: ToolInfo,
    started_at_ms: u64,
    completed_at_ms: u64,
    status: ScanStatus,
    findings: Vec<VerificationFinding>,
    error: Option<String>,
) -> Result<VerificationReportPayload, VerificationError> {
    let publisher = manifest.verify_publisher()?;
    Ok(VerificationReportPayload {
        schema: VERIFICATION_REPORT_SCHEMA.into(),
        root_hash: manifest.root_hash.clone(),
        release_id: publisher.as_ref().map(|value| value.release_id.clone()),
        publisher_id: publisher.as_ref().map(|value| value.publisher_id.clone()),
        manifest_hash: manifest_hash(manifest)?,
        files,
        verifier_id: verifier.verifier_id().to_owned(),
        verifier_public_key: verifier.public_key_hex(),
        verifier_genesis_public_key: Some(verifier.genesis_public_key().to_owned()),
        key_epoch: Some(verifier.key_epoch()),
        check_type,
        tool,
        checked_at_ms: completed_at_ms,
        started_at_ms: Some(started_at_ms),
        completed_at_ms: Some(completed_at_ms),
        status,
        findings,
        error,
    })
}

fn validate_shape(report: &VerificationReportPayload) -> Result<(), VerificationError> {
    let v1 = report.schema == LEGACY_VERIFICATION_REPORT_SCHEMA;
    if !v1 && report.schema != VERIFICATION_REPORT_SCHEMA {
        return Err(invalid("unsupported report schema"));
    }
    if report.checked_at_ms == 0 || report.status == ScanStatus::Scanning {
        return Err(invalid("signed reports must have a final status and timestamp"));
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| invalid(error.to_string()))?
        .as_millis() as u64;
    if report.checked_at_ms > now.saturating_add(MAX_FUTURE_SKEW_MS) {
        return Err(invalid("report completion time is too far in the future"));
    }
    if v1 {
        if report.started_at_ms.is_some()
            || report.completed_at_ms.is_some()
            || report.verifier_genesis_public_key.is_some()
            || report.key_epoch.is_some()
        {
            return Err(invalid("v1 report contains v2-only fields"));
        }
        legacy_public_key(&report.verifier_public_key)?;
    } else {
        let started = report.started_at_ms.ok_or_else(|| invalid("missing scan start time"))?;
        let completed = report.completed_at_ms.ok_or_else(|| invalid("missing scan completion time"))?;
        if started == 0 || completed < started || completed != report.checked_at_ms {
            return Err(invalid("invalid scan start/completion times"));
        }
        if completed > now.saturating_add(MAX_FUTURE_SKEW_MS) || started > now.saturating_add(MAX_FUTURE_SKEW_MS) {
            return Err(invalid("report scan time is too far in the future"));
        }
        let genesis = report
            .verifier_genesis_public_key
            .as_deref()
            .ok_or_else(|| invalid("missing verifier genesis key"))?;
        if report.key_epoch.is_none() || report.verifier_id != verifier_id_for_genesis(genesis) {
            return Err(invalid("verifier ID does not match its genesis key"));
        }
        if report.key_epoch == Some(0) && report.verifier_public_key != genesis {
            return Err(invalid("epoch 0 verifier key differs from genesis"));
        }
        verifying_key(&report.verifier_public_key)?;
        verifying_key(genesis)?;
    }
    if report.files.len() > MAX_REPORT_FILES || report.findings.len() > MAX_REPORT_FINDINGS {
        return Err(invalid("report exceeds collection limits"));
    }
    growl_core::hash_from_hex(&report.root_hash).map_err(|_| invalid("invalid root hash"))?;
    growl_core::hash_from_hex(&report.manifest_hash).map_err(|_| invalid("invalid manifest hash"))?;
    if let Some(release_id) = &report.release_id {
        growl_core::hash_from_hex(release_id).map_err(|_| invalid("invalid release ID"))?;
    }
    if report.tool.name.trim().is_empty()
        || report.tool.name.len() > 128
        || report.tool.version.len() > 512
        || report.tool.database_version.as_ref().is_some_and(|value| value.len() > 512)
        || report.error.as_ref().is_some_and(|value| value.len() > 4096)
    {
        return Err(invalid("invalid tool metadata"));
    }
    if report.findings.iter().any(|finding| {
        finding.code.is_empty()
            || finding.code.len() > 128
            || finding.message.len() > 4096
            || finding.path.as_ref().is_some_and(|value| value.len() > 4096)
            || finding.evidence.as_ref().is_some_and(|value| value.len() > 4096)
    }) {
        return Err(invalid("invalid finding metadata"));
    }
    if report.files.iter().any(|file| {
        file.path.is_empty()
            || file.path.len() > 4096
            || file.kind.len() > 64
            || growl_core::hash_from_hex(&file.sha256).is_err()
    }) {
        return Err(invalid("invalid checked file metadata"));
    }
    Ok(())
}

fn legacy_public_key(value: &str) -> Result<PublicKey, VerificationError> {
    let bytes = hex::decode(value).map_err(|_| invalid("verifier public key is not valid hex"))?;
    PublicKey::try_decode_protobuf(&bytes)
        .map_err(|error| invalid(format!("invalid verifier public key: {error}")))
}

fn domain_bytes<T: Serialize>(domain: &[u8], value: &T) -> Result<Vec<u8>, VerificationError> {
    let mut bytes = Vec::from(domain);
    bytes.extend(serde_json::to_vec(value)?);
    Ok(bytes)
}

fn invalid(message: impl Into<String>) -> VerificationError {
    VerificationError::InvalidReport(message.into())
}

fn subject_error(message: impl Into<String>) -> VerificationError {
    VerificationError::SubjectMismatch(message.into())
}
