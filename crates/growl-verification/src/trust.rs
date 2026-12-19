use serde::{Deserialize, Serialize};

use crate::VerificationRecord;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TrustMode {
    OwnOnly,
    All,
    Trusted,
    Groups,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedGroup {
    pub name: String,
    pub verifier_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalTrustPolicy {
    pub mode: TrustMode,
    pub own_verifier_ids: Vec<String>,
    pub trusted_verifier_ids: Vec<String>,
    pub blocked_verifier_ids: Vec<String>,
    pub groups: Vec<TrustedGroup>,
}

impl Default for LocalTrustPolicy {
    fn default() -> Self {
        Self {
            mode: TrustMode::All,
            own_verifier_ids: vec![],
            trusted_verifier_ids: vec![],
            blocked_verifier_ids: vec![],
            groups: vec![],
        }
    }
}

impl LocalTrustPolicy {
    pub fn allows(&self, verifier_id: &str) -> bool {
        if self.blocked_verifier_ids.iter().any(|value| value == verifier_id) {
            return false;
        }
        if self.own_verifier_ids.iter().any(|value| value == verifier_id) {
            return true;
        }
        match self.mode {
            TrustMode::OwnOnly => false,
            TrustMode::All => true,
            TrustMode::Trusted => self.trusted_verifier_ids.iter().any(|value| value == verifier_id),
            TrustMode::Groups => self
                .groups
                .iter()
                .any(|group| group.verifier_ids.iter().any(|value| value == verifier_id)),
        }
    }

    pub fn filter_records(&self, records: Vec<VerificationRecord>) -> Vec<VerificationRecord> {
        records
            .into_iter()
            .filter(|record| self.allows(&record.verifier_id))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::{CheckType, ScanStatus};

    use super::*;

    fn record(verifier: &str) -> VerificationRecord {
        VerificationRecord {
            check_type: CheckType::Malware,
            status: ScanStatus::Verified,
            tool_name: "test".into(),
            verifier_id: verifier.into(),
            checked_at_ms: 1,
        }
    }

    #[test]
    fn local_policy_never_uses_verifier_count_as_a_vote() {
        let policy = LocalTrustPolicy {
            mode: TrustMode::Trusted,
            own_verifier_ids: vec!["own".into()],
            trusted_verifier_ids: vec!["independent".into()],
            blocked_verifier_ids: vec!["sybil-1".into()],
            ..LocalTrustPolicy::default()
        };
        let records = policy.filter_records(vec![
            record("own"),
            record("independent"),
            record("sybil-1"),
            record("sybil-2"),
        ]);
        assert_eq!(records.len(), 2);
        assert!(records.iter().all(|record| !record.verifier_id.starts_with("sybil")));
    }
}
