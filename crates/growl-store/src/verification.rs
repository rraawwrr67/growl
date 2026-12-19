use std::path::PathBuf;

use growl_verification::{
    ReleaseCandidate, VerificationRecord, VerificationReport, VerificationSummary,
    VerifierKeyEvent, VerifierKeyEventKind,
};
use rusqlite::params;
use serde::{de::DeserializeOwned, Serialize};

use crate::{Store, StoreError};

#[derive(Debug, Clone)]
pub struct QuarantineEntry {
    pub reason: String,
    pub quarantined_at_ms: u64,
    pub quarantine_path: Option<PathBuf>,
}

impl Store {
    pub fn verification_report_exists(&self, report_id: &str) -> Result<bool, StoreError> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM verification_reports WHERE report_id = ?1",
            params![report_id],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn save_verification_report(&self, report: &VerificationReport) -> Result<(), StoreError> {
        if let Ok(entry) = self.get_file(&report.report.root_hash) {
            let manifest = growl_core::Manifest::from_json(&entry.manifest_json)?;
            report.validate_for_manifest(&manifest)?;
        } else {
            report.verify()?;
        }
        self.validate_verifier_report_key(report)?;
        if report.is_v2() && self.is_verifier_key_revoked(&report.report.verifier_public_key)? {
            return Err(growl_verification::VerificationError::InvalidReport(
                "verifier key is revoked".into(),
            )
            .into());
        }
        self.conn.execute(
            "INSERT INTO verification_reports (
                report_id, root_hash, release_id, publisher_id, manifest_hash,
                check_type, verifier_id, tool_name, status, checked_at_ms, report_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(report_id) DO NOTHING",
            params![
                report.report_id,
                report.report.root_hash,
                report.report.release_id,
                report.report.publisher_id,
                report.report.manifest_hash,
                enum_text(&report.report.check_type)?,
                report.report.verifier_id,
                report.report.tool.name,
                enum_text(&report.report.status)?,
                report.report.checked_at_ms as i64,
                serde_json::to_string(report)?,
            ],
        )?;
        Ok(())
    }

    pub fn list_verification_reports(
        &self,
        root_hash: &str,
    ) -> Result<Vec<VerificationReport>, StoreError> {
        let entry = self.get_file(root_hash)?;
        let manifest = growl_core::Manifest::from_json(&entry.manifest_json)?;
        let mut statement = self.conn.prepare(
            "SELECT report_json FROM verification_reports
             WHERE root_hash = ?1 AND manifest_hash = ?2
             ORDER BY checked_at_ms DESC, report_id ASC",
        )?;
        let rows = statement.query_map(
            params![root_hash, growl_verification::manifest_hash(&manifest)?],
            |row| row.get::<_, String>(0),
        )?;
        let mut reports = Vec::new();
        for row in rows {
            let Ok(report) = serde_json::from_str::<VerificationReport>(&row?) else {
                continue;
            };
            if report.validate_for_manifest(&manifest).is_ok()
                && self.validate_verifier_report_key(&report).is_ok()
            {
                reports.push(report);
            }
        }
        Ok(reports)
    }

    pub fn verification_summary(
        &self,
        root_hash: &str,
        scanning: bool,
    ) -> Result<VerificationSummary, StoreError> {
        self.verification_summary_with_policy(
            root_hash,
            scanning,
            &growl_verification::LocalTrustPolicy::default(),
        )
    }

    pub fn verification_summary_with_policy(
        &self,
        root_hash: &str,
        scanning: bool,
        policy: &growl_verification::LocalTrustPolicy,
    ) -> Result<VerificationSummary, StoreError> {
        let entry = self.get_file(root_hash)?;
        let manifest = growl_core::Manifest::from_json(&entry.manifest_json)?;
        let mut statement = self.conn.prepare(
            "SELECT check_type, status, tool_name, verifier_id, checked_at_ms
             FROM verification_reports
             WHERE root_hash = ?1 AND manifest_hash = ?2",
        )?;
        let rows = statement.query_map(
            params![root_hash, growl_verification::manifest_hash(&manifest)?],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )?;
        let mut records = Vec::new();
        for row in rows {
            let (check_type, status, tool_name, verifier_id, checked_at_ms) = row?;
            records.push(VerificationRecord {
                check_type: parse_enum(&check_type)?,
                status: parse_enum(&status)?,
                tool_name,
                verifier_id,
                checked_at_ms: checked_at_ms as u64,
            });
        }
        Ok(VerificationSummary::from_records(
            policy.filter_records(records),
            scanning,
        ))
    }

    pub fn reports_for_subject(
        &self,
        release_id: &str,
        manifest_hash: &str,
        limit: usize,
    ) -> Result<Vec<VerificationReport>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT root_hash, report_json FROM verification_reports
             WHERE release_id = ?1 AND manifest_hash = ?2
             ORDER BY checked_at_ms DESC, report_id ASC LIMIT ?3",
        )?;
        let rows = statement.query_map(params![release_id, manifest_hash, limit.clamp(1, 64) as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let current = rows
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        let mut reports = Vec::new();
        let mut per_verifier = std::collections::HashMap::<String, usize>::new();
        for (root_hash, json) in current {
            let Ok(report) = serde_json::from_str::<VerificationReport>(&json) else { continue };
            if !report.is_v2()
                || report.verify().is_err()
                || self.validate_verifier_report_key(&report).is_err()
            {
                continue;
            }
            if let Ok(entry) = self.get_file(&root_hash) {
                if let Ok(manifest) = growl_core::Manifest::from_json(&entry.manifest_json) {
                    if manifest.root_hash == root_hash
                        && growl_verification::manifest_hash(&manifest)? == manifest_hash
                        && report.validate_for_manifest(&manifest).is_err()
                    {
                        continue;
                    }
                }
            }
            let count = per_verifier.entry(report.report.verifier_id.clone()).or_default();
            if *count >= 4 {
                continue;
            }
            *count += 1;
            reports.push(report);
            if reports.len() >= limit.clamp(1, 32) {
                break;
            }
        }
        Ok(reports)
    }

    pub fn release_candidates(
        &self,
        since_ms: u64,
        limit: usize,
    ) -> Result<Vec<ReleaseCandidate>, StoreError> {
        let mut candidates = Vec::new();
        for entry in self.list_files()? {
            let Ok(manifest) = growl_core::Manifest::from_json(&entry.manifest_json) else { continue };
            if manifest.entry_path.is_none() || manifest.validate().is_err() {
                continue;
            }
            let Some(publisher) = manifest.verify_publisher()? else { continue };
            let Some(release) = &manifest.publisher else { continue };
            if release.signed_at_ms < since_ms {
                continue;
            }
            candidates.push(ReleaseCandidate {
                root_hash: manifest.root_hash.clone(),
                release_id: publisher.release_id,
                publisher_id: publisher.publisher_id,
                manifest_hash: growl_verification::manifest_hash(&manifest)?,
                name: manifest.product.clone().unwrap_or(manifest.name.clone()),
                size: manifest.size,
                content_version: manifest.content_version.unwrap_or(0),
                published_at_ms: release.signed_at_ms,
            });
            if candidates.len() >= limit.clamp(1, 64) {
                break;
            }
        }
        candidates.sort_by(|left, right| right.published_at_ms.cmp(&left.published_at_ms));
        Ok(candidates)
    }

    fn validate_verifier_report_key(&self, report: &VerificationReport) -> Result<(), StoreError> {
        if !report.is_v2() {
            return Ok(());
        }
        let epoch = report.report.key_epoch.unwrap_or(0);
        if epoch == 0 {
            return Ok(());
        }
        let mut current = report
            .report
            .verifier_genesis_public_key
            .clone()
            .ok_or_else(|| growl_verification::VerificationError::InvalidVerifier(
                "missing genesis key for rotated report".into(),
            ))?;
        let mut next_epoch = 1_u64;
        for event in self.verifier_events(&report.report.verifier_id)? {
            if event.kind != VerifierKeyEventKind::Rotate {
                continue;
            }
            if next_epoch > epoch {
                break;
            }
            if event.key_epoch != next_epoch || event.old_public_key != current {
                return Err(growl_verification::VerificationError::InvalidVerifier(
                    "verifier rotation chain is incomplete".into(),
                )
                .into());
            }
            current = event.new_public_key.ok_or_else(|| {
                growl_verification::VerificationError::InvalidVerifier(
                    "rotation has no new key".into(),
                )
            })?;
            next_epoch += 1;
        }
        if next_epoch != epoch + 1 || current != report.report.verifier_public_key {
            return Err(growl_verification::VerificationError::InvalidVerifier(
                "report key is not linked to the verifier rotation chain".into(),
            )
            .into());
        }
        Ok(())
    }

    pub fn save_verifier_event(&self, event: &VerifierKeyEvent) -> Result<(), StoreError> {
        event.verify()?;
        if event.kind == VerifierKeyEventKind::Rotate {
            let previous = self.verifier_events(&event.verifier_id)?;
            let rotation_count = previous
                .iter()
                .filter(|event| event.kind == VerifierKeyEventKind::Rotate)
                .count() as u64;
            let current = previous
                .iter()
                .filter(|event| event.kind == VerifierKeyEventKind::Rotate)
                .filter_map(|event| event.new_public_key.clone())
                .last();
            if event.key_epoch != rotation_count + 1 {
                return Err(growl_verification::VerificationError::InvalidVerifier(
                    "rotation epoch is not sequential".into(),
                )
                .into());
            }
            if event.key_epoch == 1 {
                if !previous.is_empty() {
                    return Err(growl_verification::VerificationError::InvalidVerifier(
                        "genesis rotation already exists".into(),
                    )
                    .into());
                }
            } else {
                let Some(current) = current else {
                    return Err(growl_verification::VerificationError::InvalidVerifier(
                        "rotation has no preceding key".into(),
                    )
                    .into());
                };
                if event.old_public_key != current {
                    return Err(growl_verification::VerificationError::InvalidVerifier(
                        "rotation does not continue the current key chain".into(),
                    )
                    .into());
                }
            }
        }
        let event_json = serde_json::to_string(event)?;
        let event_id = growl_core::hash_to_hex(&growl_core::sha256(event_json.as_bytes()));
        self.conn.execute(
            "INSERT INTO verifier_key_events (
                event_id, verifier_id, key_epoch, kind, old_public_key, created_at_ms, event_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(event_id) DO NOTHING",
            params![
                event_id,
                event.verifier_id,
                event.key_epoch as i64,
                match event.kind {
                    VerifierKeyEventKind::Rotate => "ROTATE",
                    VerifierKeyEventKind::Revoke => "REVOKE",
                },
                event.old_public_key,
                event.created_at_ms as i64,
                event_json,
            ],
        )?;
        Ok(())
    }

    pub fn verifier_events(&self, verifier_id: &str) -> Result<Vec<VerifierKeyEvent>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT event_json FROM verifier_key_events
             WHERE verifier_id = ?1 ORDER BY key_epoch ASC, created_at_ms ASC LIMIT 64",
        )?;
        let rows = statement.query_map(params![verifier_id], |row| row.get::<_, String>(0))?;
        let mut events = Vec::new();
        for row in rows {
            if let Ok(event) = serde_json::from_str::<VerifierKeyEvent>(&row?) {
                if event.verify().is_ok() {
                    events.push(event);
                }
            }
        }
        Ok(events)
    }

    pub fn is_verifier_key_revoked(&self, public_key: &str) -> Result<bool, StoreError> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM verifier_key_events
             WHERE kind = 'REVOKE' AND old_public_key = ?1",
            params![public_key],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn set_game_quarantine(
        &self,
        root_hash: &str,
        reason: &str,
        quarantined_at_ms: u64,
        quarantine_path: Option<&std::path::Path>,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO game_quarantine (root_hash, reason, quarantined_at_ms, quarantine_path)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(root_hash) DO UPDATE SET
                reason = excluded.reason,
                quarantined_at_ms = excluded.quarantined_at_ms,
                quarantine_path = excluded.quarantine_path",
            params![
                root_hash,
                reason,
                quarantined_at_ms as i64,
                quarantine_path.map(|path| path.to_string_lossy()),
            ],
        )?;
        Ok(())
    }

    pub fn game_quarantine(&self, root_hash: &str) -> Result<Option<QuarantineEntry>, StoreError> {
        self.conn
            .query_row(
                "SELECT reason, quarantined_at_ms, quarantine_path
                 FROM game_quarantine WHERE root_hash = ?1",
                params![root_hash],
                |row| {
                    Ok(QuarantineEntry {
                        reason: row.get(0)?,
                        quarantined_at_ms: row.get::<_, i64>(1)? as u64,
                        quarantine_path: row.get::<_, Option<String>>(2)?.map(PathBuf::from),
                    })
                },
            )
            .map(Some)
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(StoreError::Sqlite(other)),
            })
    }
}

fn enum_text<T: Serialize>(value: &T) -> Result<String, StoreError> {
    Ok(serde_json::to_string(value)?.trim_matches('"').to_owned())
}

fn parse_enum<T: DeserializeOwned>(value: &str) -> Result<T, StoreError> {
    Ok(serde_json::from_value(serde_json::Value::String(
        value.to_owned(),
    ))?)
}

#[cfg(test)]
mod tests {
    use growl_core::Manifest;
    use growl_verification::{
        report::{subject, subject_v2},
        CheckType, ScanStatus, ToolInfo, VerifierIdentity,
    };
    use libp2p_identity::Keypair;

    use super::*;
    use crate::FileRole;

    fn manifest() -> Manifest {
        Manifest {
            version: 1,
            name: "game.zip".into(),
            size: 4,
            chunk_size: 4,
            chunk_hashes: vec![growl_core::hash_to_hex(&growl_core::sha256(b"game"))],
            root_hash: growl_core::hash_to_hex(&growl_core::sha256(b"game")),
            algo: "fixed".into(),
            product: Some("Game".into()),
            content_version: Some(1),
            price_usd_micros: None,
            cover: None,
            entry_path: Some("start".into()),
            chunk_lengths: vec![],
            product_type: Some("game".into()),
            platforms: vec!["linux".into()],
            publisher: None,
        }
    }

    #[test]
    fn signed_reports_and_quarantine_survive_storage_roundtrip() {
        let store = Store::open_in_memory().unwrap();
        let manifest = manifest();
        store
            .upsert_file(&manifest, FileRole::Seeding, std::path::Path::new("game.zip"))
            .unwrap();
        let identity = Keypair::generate_ed25519();
        for check in [
            CheckType::Structural,
            CheckType::StaticAnalysis,
            CheckType::Malware,
        ] {
            let report = VerificationReport::sign(
                subject(
                    &manifest,
                    vec![],
                    &identity,
                    check,
                    ToolInfo::new("test", "1"),
                    10,
                    ScanStatus::Verified,
                    vec![],
                    None,
                )
                .unwrap(),
                &identity,
            )
            .unwrap();
            store.save_verification_report(&report).unwrap();
        }
        let sandbox = VerificationReport::sign(
            subject(
                &manifest,
                vec![],
                &identity,
                CheckType::Sandbox,
                ToolInfo::new("sandbox", "unavailable"),
                10,
                ScanStatus::NotScanned,
                vec![],
                None,
            )
            .unwrap(),
            &identity,
        )
        .unwrap();
        store.save_verification_report(&sandbox).unwrap();

        let summary = store.verification_summary(&manifest.root_hash, false).unwrap();
        assert_eq!(summary.overall, ScanStatus::Verified);
        assert_eq!(summary.sandbox.status, ScanStatus::NotScanned);
        assert_eq!(store.list_verification_reports(&manifest.root_hash).unwrap().len(), 4);

        let mut forged = sandbox;
        forged.report.status = ScanStatus::Verified;
        assert!(store.save_verification_report(&forged).is_err());

        store
            .set_game_quarantine(
                &manifest.root_hash,
                "test threat",
                11,
                Some(std::path::Path::new("quarantine/game")),
            )
            .unwrap();
        let quarantine = store.game_quarantine(&manifest.root_hash).unwrap().unwrap();
        assert_eq!(quarantine.reason, "test threat");
        assert_eq!(quarantine.quarantined_at_ms, 11);
    }

    #[test]
    fn rotated_verifier_requires_a_signed_key_chain() {
        let store = Store::open_in_memory().unwrap();
        let manifest = manifest();
        store
            .upsert_file(&manifest, FileRole::Seeding, std::path::Path::new("game.zip"))
            .unwrap();
        let identity = VerifierIdentity::generate(None);
        let (next, event) = identity.rotate(10).unwrap();
        let payload = subject_v2(
            &manifest,
            vec![],
            &next,
            CheckType::Structural,
            ToolInfo::new("test", "1"),
            10,
            11,
            ScanStatus::Verified,
            vec![],
            None,
        )
        .unwrap();
        let report = VerificationReport::sign_with_verifier(payload, &next).unwrap();
        assert!(store.save_verification_report(&report).is_err());
        store.save_verifier_event(&event).unwrap();
        store.save_verification_report(&report).unwrap();

        let attacker = VerifierIdentity::generate(None);
        let mut forged_payload = report.report.clone();
        forged_payload.verifier_public_key = attacker.public_key_hex();
        let forged = VerificationReport::sign_with_verifier(forged_payload, &attacker).unwrap();
        assert!(store.save_verification_report(&forged).is_err());
    }

    #[test]
    fn trust_policy_and_conflicts_preserve_sources_without_voting() {
        let store = Store::open_in_memory().unwrap();
        let manifest = manifest();
        store
            .upsert_file(&manifest, FileRole::Seeding, std::path::Path::new("game.zip"))
            .unwrap();
        let first = Keypair::generate_ed25519();
        let second = Keypair::generate_ed25519();
        for (identity, status) in [(first.clone(), ScanStatus::Verified), (second.clone(), ScanStatus::Malicious)] {
            let report = VerificationReport::sign(
                subject(
                    &manifest,
                    vec![],
                    &identity,
                    CheckType::Malware,
                    ToolInfo::new("test", "1"),
                    10,
                    status,
                    vec![],
                    None,
                )
                .unwrap(),
                &identity,
            )
            .unwrap();
            store.save_verification_report(&report).unwrap();
            store.mark_verification_feedback(&report.report_id, status == ScanStatus::Verified, 11).unwrap();
        }
        let summary = store.verification_summary(&manifest.root_hash, false).unwrap();
        assert_eq!(summary.independent_verifiers, 2);
        assert_eq!(summary.conflicts.len(), 1);
        assert_eq!(summary.overall, ScanStatus::Malicious);

        let second_id = second.public().to_peer_id().to_string();
        store.set_verifier_trust(&second_id, Some(false), None, 12).unwrap();
        let filtered = store
            .verification_summary_with_policy(
                &manifest.root_hash,
                false,
                &store.local_trust_policy(vec![]).unwrap(),
            )
            .unwrap();
        assert_eq!(filtered.independent_verifiers, 1);
        assert_eq!(filtered.overall, ScanStatus::ScanFailed);
        assert_eq!(store.list_verification_reports(&manifest.root_hash).unwrap().len(), 2);

        let history = store.verifier_history().unwrap();
        assert_eq!(history.len(), 2);
        assert!(history.iter().any(|entry| entry.correct_count == 1));
        assert!(history.iter().any(|entry| entry.incorrect_count == 1));
    }
}
