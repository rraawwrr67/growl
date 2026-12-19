use std::collections::{HashMap, HashSet};

use growl_antispam::{
    check_publication, AntiSpamConfig, AntiSpamEvent, AntiSpamEventType, AntiSpamPayload,
    AntiSpamEventDraft, CatalogStatus, ComplaintStatus, LimitDecision, PublicationUsage,
    PublisherHistory, ReasonCode,
};
use growl_verification::{ScanStatus, VerifierKeyEventKind};
use rusqlite::params;
use serde::Serialize;

use crate::{Store, StoreError};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntry {
    pub root_hash: String,
    pub status: CatalogStatus,
    pub reason: Option<String>,
    pub original_root_hash: Option<String>,
    pub updated_at_ms: u64,
}

impl Store {
    pub fn anti_spam_config(&self) -> Result<AntiSpamConfig, StoreError> {
        let config: AntiSpamConfig = self
            .preference("antispam_config_v1")?
            .map(|json| serde_json::from_str(&json))
            .transpose()?
            .unwrap_or_default();
        config.validate().map_err(|error| {
            growl_antispam::AntiSpamError::InvalidEvent(error)
        })?;
        Ok(config)
    }

    pub fn save_anti_spam_config(&self, config: &AntiSpamConfig) -> Result<(), StoreError> {
        config.validate().map_err(growl_antispam::AntiSpamError::InvalidEvent)?;
        self.set_preference("antispam_config_v1", &serde_json::to_string(config)?)?;
        Ok(())
    }

    pub fn save_antispam_event(&self, event: &AntiSpamEvent) -> Result<bool, StoreError> {
        event.verify()?;
        let bytes = serde_json::to_vec(event)?;
        let config = self.anti_spam_config()?;
        if bytes.len() > config.max_event_bytes {
            return Err(growl_antispam::AntiSpamError::InvalidEvent(
                "event exceeds the size limit".into(),
            )
            .into());
        }
        self.validate_antispam_actor(event)?;
        let inserted = self.conn.execute(
            "INSERT INTO antispam_events (
                event_id, event_type, subject_id, actor_id, related_release_id,
                reason_code, complaint_id, status, timestamp_ms, event_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(event_id) DO NOTHING",
            params![
                event.event_id,
                format!("{:?}", event.event_type).to_uppercase(),
                event.subject_id,
                event.actor_id,
                event.related_release_id,
                format!("{:?}", event.reason_code).to_uppercase(),
                event.payload.complaint_id,
                event.payload.status.map(|status| format!("{status:?}").to_uppercase()),
                event.timestamp_ms as i64,
                serde_json::to_string(event)?,
            ],
        )?;
        Ok(inserted > 0)
    }

    pub fn antispam_events(
        &self,
        subject_id: &str,
        after_event_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AntiSpamEvent>, StoreError> {
        let after = after_event_id
            .map(|event_id| {
                self.conn.query_row(
                    "SELECT timestamp_ms FROM antispam_events WHERE event_id = ?1",
                    params![event_id],
                    |row| row.get::<_, i64>(0),
                )
            })
            .transpose()?;
        let config = self.anti_spam_config()?;
        let mut statement = self.conn.prepare(
            "SELECT event_json FROM antispam_events
             WHERE subject_id = ?1
             ORDER BY timestamp_ms ASC, event_id ASC",
        )?;
        let rows = statement.query_map(params![subject_id], |row| row.get::<_, String>(0))?;
        let mut events = Vec::new();
        let mut actors = HashMap::<String, usize>::new();
        let after_timestamp = after.map(|value| value as u64).unwrap_or(0);
        for row in rows {
            let Ok(event) = serde_json::from_str::<AntiSpamEvent>(&row?) else { continue };
            if event.timestamp_ms < after_timestamp
                || (after_event_id.is_some() && event.event_id == after_event_id.unwrap_or_default())
                || event.verify().is_err()
                || self.validate_antispam_actor(&event).is_err()
            {
                continue;
            }
            let actor_count = actors.entry(event.actor_id.clone()).or_default();
            if *actor_count >= config.max_events_per_actor {
                continue;
            }
            *actor_count += 1;
            events.push(event);
            if events.len() >= limit.clamp(1, config.max_events_per_response) {
                break;
            }
        }
        Ok(events)
    }

    pub fn antispam_complaint_events(
        &self,
        complaint_id: &str,
    ) -> Result<Vec<AntiSpamEvent>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT event_json FROM antispam_events
             WHERE complaint_id = ?1 ORDER BY timestamp_ms ASC, event_id ASC",
        )?;
        let rows = statement.query_map(params![complaint_id], |row| row.get::<_, String>(0))?;
        let mut events = Vec::new();
        for row in rows {
            if let Ok(event) = serde_json::from_str::<AntiSpamEvent>(&row?) {
                if event.verify().is_ok() && self.validate_antispam_actor(&event).is_ok() {
                    events.push(event);
                }
            }
        }
        Ok(events)
    }

    fn validate_antispam_actor(&self, event: &AntiSpamEvent) -> Result<(), StoreError> {
        if event.key_epoch == 0 || event.actor_id.starts_with("growl:ed25519:") {
            return Ok(());
        }
        let mut current = event.actor_genesis_public_key.clone();
        let mut next_epoch = 1_u64;
        for rotation in self.verifier_events(&event.actor_id)? {
            if rotation.kind != VerifierKeyEventKind::Rotate {
                continue;
            }
            if next_epoch > event.key_epoch {
                break;
            }
            if rotation.key_epoch != next_epoch || rotation.old_public_key != current {
                return Err(growl_antispam::AntiSpamError::InvalidEvent(
                    "actor rotation chain is incomplete".into(),
                )
                .into());
            }
            current = rotation.new_public_key.ok_or_else(|| {
                growl_antispam::AntiSpamError::InvalidEvent("rotation has no new key".into())
            })?;
            next_epoch += 1;
        }
        if next_epoch != event.key_epoch + 1 || current != event.actor_public_key {
            return Err(growl_antispam::AntiSpamError::InvalidEvent(
                "actor key is not linked to the rotation chain".into(),
            )
            .into());
        }
        Ok(())
    }

    pub fn catalog_entry(&self, root_hash: &str) -> Result<CatalogEntry, StoreError> {
        self.conn
            .query_row(
                "SELECT root_hash, status, reason, original_root_hash, updated_at_ms
                 FROM catalog_entries WHERE root_hash = ?1",
                params![root_hash],
                |row| {
                    Ok(CatalogEntry {
                        root_hash: row.get(0)?,
                        status: parse_catalog_status(&row.get::<_, String>(1)?),
                        reason: row.get(2)?,
                        original_root_hash: row.get(3)?,
                        updated_at_ms: row.get::<_, i64>(4)? as u64,
                    })
                },
            )
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(CatalogEntry {
                    root_hash: root_hash.to_owned(),
                    status: CatalogStatus::Published,
                    reason: None,
                    original_root_hash: None,
                    updated_at_ms: 0,
                }),
                other => Err(StoreError::Sqlite(other)),
            })
    }

    pub fn set_catalog_status(
        &self,
        root_hash: &str,
        status: CatalogStatus,
        reason: Option<&str>,
        original_root_hash: Option<&str>,
        updated_at_ms: u64,
    ) -> Result<(), StoreError> {
        let status_text = catalog_status_text(status);
        self.conn.execute(
            "INSERT INTO catalog_entries (root_hash, status, reason, original_root_hash, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(root_hash) DO UPDATE SET
                status = excluded.status,
                reason = excluded.reason,
                original_root_hash = excluded.original_root_hash,
                updated_at_ms = excluded.updated_at_ms",
            params![root_hash, status_text, reason, original_root_hash, updated_at_ms as i64],
        )?;
        self.conn.execute(
            "INSERT INTO catalog_history (root_hash, status, reason, original_root_hash, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![root_hash, status_text, reason, original_root_hash, updated_at_ms as i64],
        )?;
        Ok(())
    }

    pub fn catalog_history(&self, root_hash: &str) -> Result<Vec<CatalogEntry>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT root_hash, status, reason, original_root_hash, updated_at_ms
             FROM catalog_history WHERE root_hash = ?1 ORDER BY updated_at_ms DESC, id DESC LIMIT 100",
        )?;
        let rows = statement.query_map(params![root_hash], |row| {
            Ok(CatalogEntry {
                root_hash: row.get(0)?,
                status: parse_catalog_status(&row.get::<_, String>(1)?),
                reason: row.get(2)?,
                original_root_hash: row.get(3)?,
                updated_at_ms: row.get::<_, i64>(4)? as u64,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn publisher_limit_decision(
        &self,
        publisher_id: &str,
        product: &str,
        is_update: bool,
        own_actor_ids: &[String],
        now_ms: u64,
    ) -> Result<LimitDecision, StoreError> {
        let config = self.anti_spam_config()?;
        let mut usage = PublicationUsage {
            publications_in_window: 0,
            active_publications: 0,
            updates_in_window: 0,
            last_rejected_republish_ms: None,
        };
        for entry in self.list_files()? {
            let Ok(manifest) = growl_core::Manifest::from_json(&entry.manifest_json) else { continue };
            let Some(release) = &manifest.publisher else { continue };
            if release.publisher_id != publisher_id || manifest.validate().is_err() {
                continue;
            }
            let catalog = self.catalog_entry(&manifest.root_hash)?;
            if catalog.status.visible_in_store() {
                usage.active_publications += 1;
            }
            if release.signed_at_ms >= now_ms.saturating_sub(config.publication_window_ms)
                && release.previous_release_id.is_none()
            {
                usage.publications_in_window += 1;
            }
            if is_update
                && manifest.product.as_deref() == Some(product)
                && release.previous_release_id.is_some()
                && release.signed_at_ms >= now_ms.saturating_sub(config.update_window_ms)
            {
                usage.updates_in_window += 1;
            }
            let history = self.catalog_history(&manifest.root_hash)?;
            usage.last_rejected_republish_ms = history
                .iter()
                .filter(|entry| matches!(entry.status, CatalogStatus::Rejected | CatalogStatus::Removed))
                .map(|entry| entry.updated_at_ms)
                .max()
                .or(usage.last_rejected_republish_ms);
        }
        let history = self.publisher_history(publisher_id, own_actor_ids)?;
        Ok(check_publication(&config, &history, &usage, now_ms, is_update))
    }

    pub fn publisher_history(
        &self,
        publisher_id: &str,
        own_actor_ids: &[String],
    ) -> Result<PublisherHistory, StoreError> {
        let policy = self.local_trust_policy(own_actor_ids.to_vec())?;
        let mut history = PublisherHistory::default();
        let mut clean_releases = HashSet::new();
        let mut groups = HashSet::new();
        for entry in self.list_files()? {
            let Ok(manifest) = growl_core::Manifest::from_json(&entry.manifest_json) else { continue };
            let Some(release) = &manifest.publisher else { continue };
            if release.publisher_id != publisher_id || manifest.validate().is_err() {
                continue;
            }
            history.last_normal_activity_ms = history.last_normal_activity_ms.max(Some(release.signed_at_ms));
            let reports = self.list_verification_reports(&manifest.root_hash)?;
            for report in reports {
                if !policy.allows(&report.report.verifier_id) {
                    continue;
                }
                groups.insert(report.report.verifier_id);
                if report.report.check_type == growl_verification::CheckType::Structural
                    && report.report.status == ScanStatus::Verified
                {
                    clean_releases.insert(manifest.root_hash.clone());
                }
            }
        }
        history.independent_groups = groups.len() as u32;
        history.clean_releases = clean_releases.len() as u32;

        let confirmed = self.adjudicated_events(own_actor_ids, AntiSpamEventType::ComplaintReviewed)?;
        history.confirmed_incidents = confirmed.len() as u32;
        let remediated = self.adjudicated_events(own_actor_ids, AntiSpamEventType::RemediationConfirmed)?;
        history.remediated_incidents = remediated.len() as u32;
        history.last_remediation_ms = remediated.values().map(|event| event.timestamp_ms).max();
        Ok(history)
    }

    fn adjudicated_events(
        &self,
        own_actor_ids: &[String],
        event_type: AntiSpamEventType,
    ) -> Result<HashMap<String, AntiSpamEvent>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT event_json FROM antispam_events WHERE event_type = ?1",
        )?;
        let rows = statement.query_map(params![format!("{event_type:?}").to_uppercase()], |row| {
            row.get::<_, String>(0)
        })?;
        let policy = self.local_trust_policy(own_actor_ids.to_vec())?;
        let actor_groups: HashMap<String, String> = self
            .verification_trust()?
            .into_iter()
            .filter_map(|entry| entry.group_name.map(|group| (entry.verifier_id, group)))
            .collect();
        let mut grouped = HashMap::<String, HashSet<String>>::new();
        let mut events = HashMap::new();
        for row in rows {
            let Ok(event) = serde_json::from_str::<AntiSpamEvent>(&row?) else { continue };
            if event.verify().is_err() || !policy.allows(&event.actor_id) {
                continue;
            }
            let Some(complaint_id) = &event.payload.complaint_id else { continue };
            if event.payload.status != Some(ComplaintStatus::Confirmed) {
                continue;
            }
            let group = if own_actor_ids.contains(&event.actor_id) {
                "own".to_owned()
            } else if let Some(group) = actor_groups.get(&event.actor_id) {
                format!("trust-group:{group}")
            } else {
                format!("evidence:{}", event.evidence_hash)
            };
            grouped.entry(complaint_id.clone()).or_default().insert(group);
            events.insert(complaint_id.clone(), event);
        }
        Ok(events
            .into_iter()
            .filter(|(complaint_id, event)| {
                grouped.get(complaint_id).is_some_and(|groups| {
                    groups.len() >= 2
                        || (groups.contains("own") && self.has_reproducible_proof(event).unwrap_or(false))
                })
            })
            .collect())
    }

    fn has_reproducible_proof(&self, event: &AntiSpamEvent) -> Result<bool, StoreError> {
        let Some(release_id) = &event.related_release_id else { return Ok(false) };
        let Some(root_hash) = self.list_files()?.into_iter().find(|entry| {
            growl_core::Manifest::from_json(&entry.manifest_json)
                .ok()
                .and_then(|manifest| manifest.publisher)
                .is_some_and(|release| release.release_id == *release_id)
        }).map(|entry| entry.root_hash) else {
            return Ok(false);
        };
        let reports = self.list_verification_reports(&root_hash)?;
        Ok(reports.into_iter().any(|report| {
            if report.report.verifier_id != event.actor_id {
                return false;
            }
            match event.event_type {
                AntiSpamEventType::ComplaintReviewed => {
                    event.reason_code == ReasonCode::MaliciousContent
                        && report.report.status == ScanStatus::Malicious
                }
                AntiSpamEventType::RemediationConfirmed => {
                    report.report.check_type == growl_verification::CheckType::Structural
                        && report.report.status == ScanStatus::Verified
                }
                _ => false,
            }
        }))
    }
}

fn catalog_status_text(status: CatalogStatus) -> &'static str {
    match status {
        CatalogStatus::Pending => "PENDING",
        CatalogStatus::Published => "PUBLISHED",
        CatalogStatus::LimitedVisibility => "LIMITED_VISIBILITY",
        CatalogStatus::Quarantined => "QUARANTINED",
        CatalogStatus::Rejected => "REJECTED",
        CatalogStatus::Removed => "REMOVED",
    }
}

fn parse_catalog_status(value: &str) -> CatalogStatus {
    match value {
        "PENDING" => CatalogStatus::Pending,
        "PUBLISHED" => CatalogStatus::Published,
        "LIMITED_VISIBILITY" => CatalogStatus::LimitedVisibility,
        "QUARANTINED" => CatalogStatus::Quarantined,
        "REJECTED" => CatalogStatus::Rejected,
        "REMOVED" => CatalogStatus::Removed,
        _ => CatalogStatus::Pending,
    }
}

pub fn complaint_draft(
    event_type: AntiSpamEventType,
    subject_id: String,
    actor_id: String,
    actor_public_key: String,
    actor_genesis_public_key: String,
    key_epoch: u64,
    related_release_id: Option<String>,
    reason_code: ReasonCode,
    evidence_hash: String,
    timestamp_ms: u64,
    payload: AntiSpamPayload,
) -> AntiSpamEventDraft {
    AntiSpamEventDraft {
        event_type,
        subject_id,
        actor_id,
        actor_public_key,
        actor_genesis_public_key,
        key_epoch,
        related_release_id,
        reason_code,
        evidence_hash,
        timestamp_ms,
        payload,
    }
}
