use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ScanStatus {
    NotScanned,
    Scanning,
    Verified,
    Warning,
    Suspicious,
    Malicious,
    ScanFailed,
}

impl ScanStatus {
    pub fn is_clean(self) -> bool {
        matches!(self, Self::Verified | Self::Warning)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CheckType {
    Structural,
    Malware,
    StaticAnalysis,
    Sandbox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FindingSeverity {
    Info,
    Warning,
    Suspicious,
    Malicious,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationFinding {
    pub code: String,
    pub severity: FindingSeverity,
    pub message: String,
    pub path: Option<String>,
    pub evidence: Option<String>,
}

impl VerificationFinding {
    pub fn new(
        code: impl Into<String>,
        severity: FindingSeverity,
        message: impl Into<String>,
        path: Option<String>,
    ) -> Self {
        Self {
            code: code.into(),
            severity,
            message: message.into(),
            path,
            evidence: None,
        }
    }

    pub fn with_evidence(mut self, evidence: impl Into<String>) -> Self {
        self.evidence = Some(evidence.into());
        self
    }

    pub fn status(&self) -> Option<ScanStatus> {
        match self.severity {
            FindingSeverity::Info => None,
            FindingSeverity::Warning => Some(ScanStatus::Warning),
            FindingSeverity::Suspicious => Some(ScanStatus::Suspicious),
            FindingSeverity::Malicious => Some(ScanStatus::Malicious),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolInfo {
    pub name: String,
    pub version: String,
    pub database_version: Option<String>,
}

impl ToolInfo {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            database_version: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedFile {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub kind: String,
    pub executable: bool,
}

#[derive(Debug, Clone)]
pub struct ScannedFile {
    pub info: VerifiedFile,
    pub content_prefix: Vec<u8>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckSummary {
    pub status: ScanStatus,
    pub last_checked_ms: Option<u64>,
    pub report_count: usize,
    pub tools: Vec<String>,
}

impl Default for CheckSummary {
    fn default() -> Self {
        Self {
            status: ScanStatus::NotScanned,
            last_checked_ms: None,
            report_count: 0,
            tools: vec![],
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationConflict {
    pub check_type: CheckType,
    pub message: String,
    pub verifier_ids: Vec<String>,
    pub statuses: Vec<ScanStatus>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationSummary {
    pub overall: ScanStatus,
    pub structural: CheckSummary,
    pub malware: CheckSummary,
    pub static_analysis: CheckSummary,
    pub sandbox: CheckSummary,
    pub last_checked_ms: Option<u64>,
    pub report_count: usize,
    pub scanning: bool,
    pub independent_verifiers: usize,
    pub stale_report_count: usize,
    pub conflicts: Vec<VerificationConflict>,
}

impl Default for VerificationSummary {
    fn default() -> Self {
        Self {
            overall: ScanStatus::NotScanned,
            structural: CheckSummary::default(),
            malware: CheckSummary::default(),
            static_analysis: CheckSummary::default(),
            sandbox: CheckSummary::default(),
            last_checked_ms: None,
            report_count: 0,
            scanning: false,
            independent_verifiers: 0,
            stale_report_count: 0,
            conflicts: vec![],
        }
    }
}

#[derive(Debug, Clone)]
pub struct VerificationRecord {
    pub check_type: CheckType,
    pub status: ScanStatus,
    pub tool_name: String,
    pub verifier_id: String,
    pub checked_at_ms: u64,
}

impl VerificationSummary {
    pub fn from_records(records: Vec<VerificationRecord>, scanning: bool) -> Self {
        let report_count = records.len();
        let last_checked_ms = records.iter().map(|record| record.checked_at_ms).max();
        let mut latest: HashMap<(CheckType, String, String), VerificationRecord> = HashMap::new();
        for record in records {
            let key = (
                record.check_type,
                record.tool_name.clone(),
                record.verifier_id.clone(),
            );
            let replace = latest
                .get(&key)
                .is_none_or(|current| record.checked_at_ms >= current.checked_at_ms);
            if replace {
                latest.insert(key, record);
            }
        }
        let independent_verifiers = latest
            .values()
            .map(|record| record.verifier_id.clone())
            .collect::<std::collections::HashSet<_>>()
            .len();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0);
        let stale_report_count = latest
            .values()
            .filter(|record| now_ms.saturating_sub(record.checked_at_ms) > 90 * 24 * 60 * 60 * 1000)
            .count();
        let mut conflicts = Vec::new();
        for check_type in [CheckType::Structural, CheckType::Malware, CheckType::StaticAnalysis, CheckType::Sandbox] {
            let mut records = latest
                .values()
                .filter(|record| record.check_type == check_type)
                .collect::<Vec<_>>();
            records.sort_by(|left, right| left.verifier_id.cmp(&right.verifier_id));
            let mut statuses = records.iter().map(|record| record.status).collect::<Vec<_>>();
            statuses.sort_by_key(|status| format!("{status:?}"));
            statuses.dedup();
            if statuses.len() > 1 {
                conflicts.push(VerificationConflict {
                    check_type,
                    message: "Independent reports disagree; additional verification is required".into(),
                    verifier_ids: records.iter().map(|record| record.verifier_id.clone()).collect(),
                    statuses,
                });
            }
        }
        let mut summary = Self {
            report_count,
            last_checked_ms,
            scanning,
            independent_verifiers,
            stale_report_count,
            conflicts,
            ..Self::default()
        };
        for record in latest.values() {
            let target = match record.check_type {
                CheckType::Structural => &mut summary.structural,
                CheckType::Malware => &mut summary.malware,
                CheckType::StaticAnalysis => &mut summary.static_analysis,
                CheckType::Sandbox => &mut summary.sandbox,
            };
            target.status = worst(target.status, record.status);
            target.last_checked_ms = target.last_checked_ms.max(Some(record.checked_at_ms));
            if !target.tools.contains(&record.tool_name) {
                target.tools.push(record.tool_name.clone());
            }
        }
        for check in [
            &mut summary.structural,
            &mut summary.malware,
            &mut summary.static_analysis,
            &mut summary.sandbox,
        ] {
            check.tools.sort();
        }
        summary.structural.report_count = count_latest(&latest, CheckType::Structural);
        summary.malware.report_count = count_latest(&latest, CheckType::Malware);
        summary.static_analysis.report_count = count_latest(&latest, CheckType::StaticAnalysis);
        summary.sandbox.report_count = count_latest(&latest, CheckType::Sandbox);

        summary.overall = if scanning {
            ScanStatus::Scanning
        } else if report_count == 0 {
            ScanStatus::NotScanned
        } else {
            let required = [
                summary.structural.status,
                summary.malware.status,
                summary.static_analysis.status,
            ];
            if required.contains(&ScanStatus::Malicious) {
                ScanStatus::Malicious
            } else if required.contains(&ScanStatus::Suspicious) {
                ScanStatus::Suspicious
            } else if required.contains(&ScanStatus::NotScanned)
                || required.contains(&ScanStatus::ScanFailed)
            {
                ScanStatus::ScanFailed
            } else if required.contains(&ScanStatus::Warning) {
                ScanStatus::Warning
            } else if required.contains(&ScanStatus::Scanning) {
                ScanStatus::Scanning
            } else {
                ScanStatus::Verified
            }
        };
        summary
    }

    pub fn allows_install(&self) -> bool {
        !self.scanning
            && self.structural.status.is_clean()
            && !matches!(self.overall, ScanStatus::Malicious | ScanStatus::Suspicious)
    }
}

fn count_latest(
    records: &HashMap<(CheckType, String, String), VerificationRecord>,
    check_type: CheckType,
) -> usize {
    records.keys().filter(|(kind, _, _)| *kind == check_type).count()
}

fn worst(left: ScanStatus, right: ScanStatus) -> ScanStatus {
    fn rank(status: ScanStatus) -> u8 {
        match status {
            ScanStatus::NotScanned => 0,
            ScanStatus::Verified => 1,
            ScanStatus::Warning => 2,
            ScanStatus::Scanning => 3,
            ScanStatus::ScanFailed => 4,
            ScanStatus::Suspicious => 5,
            ScanStatus::Malicious => 6,
        }
    }
    if rank(right) > rank(left) { right } else { left }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseCandidate {
    pub root_hash: String,
    pub release_id: String,
    pub publisher_id: String,
    pub manifest_hash: String,
    pub name: String,
    pub size: u64,
    pub content_version: u64,
    pub published_at_ms: u64,
}

pub fn status_from_findings(findings: &[VerificationFinding]) -> ScanStatus {
    findings
        .iter()
        .filter_map(VerificationFinding::status)
        .fold(ScanStatus::Verified, worst)
}
