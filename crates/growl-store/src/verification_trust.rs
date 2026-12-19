use growl_verification::{LocalTrustPolicy, TrustMode, TrustedGroup};
use rusqlite::params;
use serde::Serialize;

use crate::{Store, StoreError};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifierTrust {
    pub verifier_id: String,
    pub trust: String,
    pub group_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifierHistory {
    pub verifier_id: String,
    pub report_count: usize,
    pub correct_count: usize,
    pub incorrect_count: usize,
    pub last_seen_ms: Option<u64>,
    pub tools: Vec<String>,
    pub tools_are_self_reported: bool,
}

impl Store {
    pub fn set_verifier_trust(
        &self,
        verifier_id: &str,
        trust: Option<bool>,
        group_name: Option<&str>,
        updated_at_ms: u64,
    ) -> Result<(), StoreError> {
        if let Some(trusted) = trust {
            self.conn.execute(
                "INSERT INTO verification_trust (verifier_id, trust, group_name, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(verifier_id) DO UPDATE SET
                    trust = excluded.trust,
                    group_name = excluded.group_name,
                    updated_at_ms = excluded.updated_at_ms",
                params![
                    verifier_id,
                    if trusted { "trusted" } else { "blocked" },
                    group_name,
                    updated_at_ms as i64,
                ],
            )?;
        } else {
            self.conn.execute(
                "DELETE FROM verification_trust WHERE verifier_id = ?1",
                params![verifier_id],
            )?;
        }
        Ok(())
    }

    pub fn verification_trust(&self) -> Result<Vec<VerifierTrust>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT verifier_id, trust, group_name FROM verification_trust ORDER BY verifier_id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(VerifierTrust {
                verifier_id: row.get(0)?,
                trust: row.get(1)?,
                group_name: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn local_trust_policy(&self, own_verifier_ids: Vec<String>) -> Result<LocalTrustPolicy, StoreError> {
        let mode = match self.preference("verification_trust_mode")?.as_deref() {
            Some("OWN_ONLY") => TrustMode::OwnOnly,
            Some("TRUSTED") => TrustMode::Trusted,
            Some("GROUPS") => TrustMode::Groups,
            _ => TrustMode::All,
        };
        let mut policy = LocalTrustPolicy {
            mode,
            own_verifier_ids,
            ..LocalTrustPolicy::default()
        };
        let mut groups = std::collections::HashMap::<String, Vec<String>>::new();
        for entry in self.verification_trust()? {
            if entry.trust == "blocked" {
                policy.blocked_verifier_ids.push(entry.verifier_id.clone());
            } else {
                policy.trusted_verifier_ids.push(entry.verifier_id.clone());
            }
            if let Some(group) = entry.group_name {
                groups.entry(group).or_default().push(entry.verifier_id);
            }
        }
        policy.groups = groups
            .into_iter()
            .map(|(name, verifier_ids)| TrustedGroup { name, verifier_ids })
            .collect();
        policy.groups.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(policy)
    }

    pub fn set_verifier_trust_mode(&self, mode: TrustMode) -> Result<(), StoreError> {
        self.set_preference(
            "verification_trust_mode",
            match mode {
                TrustMode::OwnOnly => "OWN_ONLY",
                TrustMode::All => "ALL",
                TrustMode::Trusted => "TRUSTED",
                TrustMode::Groups => "GROUPS",
            },
        )
    }

    pub fn preference(&self, key: &str) -> Result<Option<String>, StoreError> {
        self.conn
            .query_row(
                "SELECT value FROM verification_preferences WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .map(Some)
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(StoreError::Sqlite(other)),
            })
    }

    pub fn set_preference(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO verification_preferences (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn mark_verification_feedback(
        &self,
        report_id: &str,
        correct: bool,
        updated_at_ms: u64,
    ) -> Result<(), StoreError> {
        let json: String = self.conn.query_row(
            "SELECT report_json FROM verification_reports WHERE report_id = ?1",
            params![report_id],
            |row| row.get(0),
        )?;
        let report: growl_verification::VerificationReport = serde_json::from_str(&json)?;
        report.verify()?;
        self.conn.execute(
            "INSERT INTO verification_feedback (report_id, verifier_id, outcome, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(report_id) DO UPDATE SET
                outcome = excluded.outcome,
                updated_at_ms = excluded.updated_at_ms",
            params![
                report_id,
                report.report.verifier_id,
                if correct { "correct" } else { "incorrect" },
                updated_at_ms as i64,
            ],
        )?;
        Ok(())
    }

    pub fn verifier_history(&self) -> Result<Vec<VerifierHistory>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT verifier_id, COUNT(*), MAX(checked_at_ms), tool_name
             FROM verification_reports GROUP BY verifier_id, tool_name
             ORDER BY verifier_id, tool_name",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)? as usize,
                row.get::<_, i64>(2)? as u64,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut history = std::collections::HashMap::<String, VerifierHistory>::new();
        for row in rows {
            let (verifier_id, count, last_seen, tool) = row?;
            let entry = history.entry(verifier_id.clone()).or_insert_with(|| VerifierHistory {
                verifier_id,
                report_count: 0,
                correct_count: 0,
                incorrect_count: 0,
                last_seen_ms: None,
                tools: vec![],
                tools_are_self_reported: true,
            });
            entry.report_count += count;
            entry.last_seen_ms = entry.last_seen_ms.max(Some(last_seen));
            if !entry.tools.contains(&tool) {
                entry.tools.push(tool);
            }
        }
        let mut statement = self.conn.prepare(
            "SELECT verifier_id, outcome, COUNT(*) FROM verification_feedback
             GROUP BY verifier_id, outcome",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)? as usize,
            ))
        })?;
        for row in rows {
            let (verifier_id, outcome, count) = row?;
            if let Some(entry) = history.get_mut(&verifier_id) {
                if outcome == "correct" {
                    entry.correct_count = count;
                } else {
                    entry.incorrect_count = count;
                }
            }
        }
        let mut history = history.into_values().collect::<Vec<_>>();
        history.sort_by(|left, right| left.verifier_id.cmp(&right.verifier_id));
        Ok(history)
    }
}
