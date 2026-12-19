use crate::node::{Node, SharedStore};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerificationSyncStats {
    pub new_reports: usize,
    pub duplicate_reports: usize,
    pub rejected_reports: usize,
    pub unavailable_peers: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AntiSpamSyncStats {
    pub new_events: usize,
    pub duplicate_events: usize,
    pub rejected_events: usize,
    pub unavailable_peers: usize,
}

pub async fn sync_antispam_events(
    node: &Node,
    store: &SharedStore,
    subject_id: &str,
    after_event_id: Option<String>,
) -> AntiSpamSyncStats {
    let mut stats = AntiSpamSyncStats::default();
    for peer in node.connected_peers().await {
        let events = match tokio::time::timeout(
            std::time::Duration::from_secs(10),
            node.get_antispam_events(peer, subject_id.to_owned(), after_event_id.clone(), 64),
        )
        .await
        {
            Ok(Ok(events)) => events,
            _ => {
                stats.unavailable_peers += 1;
                continue;
            }
        };
        for event in events.into_iter().take(64) {
            if event.subject_id != subject_id {
                stats.rejected_events += 1;
                continue;
            }
            match store.lock().map_err(|error| error.to_string()).and_then(|store| {
                store
                    .save_antispam_event(&event)
                    .map_err(|error| error.to_string())
            }) {
                Ok(true) => stats.new_events += 1,
                Ok(false) => stats.duplicate_events += 1,
                Err(_) => stats.rejected_events += 1,
            }
        }
    }
    stats
}

pub async fn sync_verification_reports(
    node: &Node,
    store: &SharedStore,
    release_id: &str,
    manifest_hash: &str,
) -> VerificationSyncStats {
    let mut stats = VerificationSyncStats::default();
    for peer in node.connected_peers().await {
        let reports = match tokio::time::timeout(
            std::time::Duration::from_secs(10),
            node.get_verification_reports(peer, release_id.to_owned(), manifest_hash.to_owned(), 32),
        )
        .await
        {
            Ok(Ok(reports)) => reports,
            _ => {
                stats.unavailable_peers += 1;
                continue;
            }
        };
        for report in reports.into_iter().take(32) {
            if !report.is_v2()
                || report.report.release_id.as_deref() != Some(release_id)
                || report.report.manifest_hash != manifest_hash
            {
                stats.rejected_reports += 1;
                continue;
            }
            let result = store.lock().map_err(|error| error.to_string()).and_then(|store| {
                if store
                    .verification_report_exists(&report.report_id)
                    .map_err(|error| error.to_string())?
                {
                    stats.duplicate_reports += 1;
                    return Ok(());
                }
                store
                    .save_verification_report(&report)
                    .map_err(|error| error.to_string())?;
                stats.new_reports += 1;
                Ok(())
            });
            if result.is_err() {
                stats.rejected_reports += 1;
            }
        }
    }
    stats
}
