use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use growl_p2p::node::SharedStore;
use growl_p2p::Node;
use growl_verification::{ScanStatus, VerificationEngine, VerificationSummary};

pub type SharedScanning = Arc<Mutex<HashSet<String>>>;

struct ScanGuard {
    scanning: SharedScanning,
    root_hash: String,
}

impl Drop for ScanGuard {
    fn drop(&mut self) {
        if let Ok(mut scanning) = self.scanning.lock() {
            scanning.remove(&self.root_hash);
        }
    }
}

pub async fn scan_game(
    node: &Node,
    store: &SharedStore,
    scanning: &SharedScanning,
    data_dir: &Path,
    verifier: &crate::verifier_identity::SharedVerifierSession,
    root_hash: &str,
) -> Result<VerificationSummary, String> {
    scan_game_with_engine(
        node,
        store,
        scanning,
        data_dir,
        verifier,
        root_hash,
        VerificationEngine::with_clamav(),
    )
    .await
}

pub(crate) async fn scan_game_with_engine(
    node: &Node,
    store: &SharedStore,
    scanning: &SharedScanning,
    data_dir: &Path,
    verifier: &crate::verifier_identity::SharedVerifierSession,
    root_hash: &str,
    engine: VerificationEngine,
) -> Result<VerificationSummary, String> {
    {
        let mut active = scanning.lock().map_err(|error| error.to_string())?;
        if !active.insert(root_hash.to_owned()) {
            return store
                .lock()
                .map_err(|error| error.to_string())?
                .verification_summary(root_hash, true)
                .map_err(|error| error.to_string());
        }
    }
    let _guard = ScanGuard {
        scanning: scanning.clone(),
        root_hash: root_hash.to_owned(),
    };
    let (manifest, archive_path, identity) = {
        let store = store.lock().map_err(|error| error.to_string())?;
        let entry = store.get_file(root_hash).map_err(|error| error.to_string())?;
        (
            growl_core::Manifest::from_json(&entry.manifest_json).map_err(|error| error.to_string())?,
            entry.local_path,
            node.identity().clone(),
        )
    };
    let verifier = crate::verifier_identity::unlocked(verifier)?;
    let run = tauri::async_runtime::spawn_blocking(move || {
        let started_at_ms = now_ms()?;
        if let Some(verifier) = verifier {
            engine
                .scan_with_verifier(&manifest, &archive_path, &verifier, started_at_ms, now_ms()?)
                .map_err(|error| error.to_string())
        } else {
            engine
                .scan(&manifest, &archive_path, &identity, started_at_ms)
                .map_err(|error| error.to_string())
        }
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())?;
    {
        let store = store.lock().map_err(|error| error.to_string())?;
        for report in &run.reports {
            store
                .save_verification_report(report)
                .map_err(|error| error.to_string())?;
        }
    }
    for report in run.reports.iter().filter(|report| report.is_v2()) {
        if let Err(error) = node.publish_verification_report(report.clone()).await {
            tracing::warn!("could not publish verification report: {error}");
        }
    }
    if matches!(run.summary.overall, ScanStatus::Malicious | ScanStatus::Suspicious) {
        quarantine_game(
            store,
            data_dir,
            root_hash,
            "Game verification reported a suspicious or malicious release",
        )
        .await?;
    }
    store
        .lock()
        .map_err(|error| error.to_string())?
        .verification_summary(root_hash, false)
        .map_err(|error| error.to_string())
}

pub async fn sync_game_reports(
    node: &Node,
    store: &SharedStore,
    root_hash: &str,
) -> Result<growl_p2p::VerificationSyncStats, String> {
    let (release_id, manifest_hash) = {
        let store = store.lock().map_err(|error| error.to_string())?;
        let entry = store.get_file(root_hash).map_err(|error| error.to_string())?;
        let manifest = growl_core::Manifest::from_json(&entry.manifest_json)
            .map_err(|error| error.to_string())?;
        let release_id = manifest
            .verify_publisher()
            .map_err(|error| error.to_string())?
            .map(|publisher| publisher.release_id)
            .ok_or("Unsigned legacy releases are not synchronized through verification v2")?;
        (release_id, growl_verification::manifest_hash(&manifest).map_err(|error| error.to_string())?)
    };
    Ok(growl_p2p::sync_verification_reports(node, store, &release_id, &manifest_hash).await)
}

pub async fn quarantine_game(
    store: &SharedStore,
    data_dir: &Path,
    root_hash: &str,
    reason: &str,
) -> Result<(), String> {
    let install_path = {
        let store = store.lock().map_err(|error| error.to_string())?;
        if store.game_quarantine(root_hash).map_err(|error| error.to_string())?.is_some() {
            return Ok(());
        }
        store
            .get_file(root_hash)
            .map_err(|error| error.to_string())?
            .install_path
            .filter(|path| path.is_dir())
    };
    let quarantine_path = if let Some(install_path) = install_path {
        let directory = data_dir.join("quarantine");
        std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let target = directory.join(format!("{root_hash}-{}", now_ms()?));
        let source = install_path;
        let target_clone = target.clone();
        tauri::async_runtime::spawn_blocking(move || std::fs::rename(source, target_clone))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| format!("Could not quarantine game: {error}"))?;
        Some(target)
    } else {
        None
    };
    store
        .lock()
        .map_err(|error| error.to_string())?
        .set_game_quarantine(root_hash, reason, now_ms()?, quarantine_path.as_deref())
        .map_err(|error| error.to_string())
}

pub fn failed_summary() -> VerificationSummary {
    let mut summary = VerificationSummary::default();
    summary.overall = ScanStatus::ScanFailed;
    summary.structural.status = ScanStatus::ScanFailed;
    summary
}

pub fn stop_running(
    running: &Mutex<std::collections::HashMap<String, std::process::Child>>,
    root_hash: &str,
) -> Result<(), String> {
    let child = running.lock().map_err(|error| error.to_string())?.remove(root_hash);
    if let Some(mut child) = child {
        child.kill().map_err(|error| error.to_string())?;
        child.wait().map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn now_ms() -> Result<u64, String> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::Arc;

    use growl_core::{Manifest, ProfileDraft, PublisherKeypair};
    use growl_store::{FileRole, Store};
    use growl_verification::{
        MalwareEngine, MalwareOutcome, MalwareScanner, ToolInfo, VerificationReport,
    };
    use rand::{rngs::OsRng, RngCore};
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    use super::*;

    struct TestEngine;

    impl MalwareEngine for TestEngine {
        fn name(&self) -> &str {
            "app-test-engine"
        }

        fn scan_package(&self, path: &Path) -> Result<MalwareOutcome, String> {
            let detections = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains("eicar"))
                .then(|| "Eicar-Test-Signature".to_owned())
                .into_iter()
                .collect();
            Ok(MalwareOutcome {
                tool: ToolInfo::new("app-test-engine", "1"),
                detections,
            })
        }
    }

    fn fixture(name: &str) -> PathBuf {
        let mut random = [0_u8; 8];
        OsRng.fill_bytes(&mut random);
        let directory = std::env::temp_dir().join(format!("growl-app-verification-{name}-{}", hex::encode(random)));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn register_game(directory: &Path, store: &SharedStore, eicar: bool) -> String {
        let archive_path = directory.join(if eicar { "eicar.zip" } else { "game.zip" });
        let file = std::fs::File::create(&archive_path).unwrap();
        let mut zip = ZipWriter::new(file);
        zip.start_file("game/start.sh", SimpleFileOptions::default().unix_permissions(0o755))
            .unwrap();
        zip.write_all(b"#!/bin/sh\nexit 0\n").unwrap();
        zip.finish().unwrap();
        let mut manifest = Manifest::from_file(&archive_path).unwrap();
        manifest.product = Some("Game".into());
        manifest.content_version = Some(1);
        manifest.entry_path = Some("start.sh".into());
        manifest.product_type = Some("game".into());
        manifest.platforms = vec!["macos".into(), "linux".into()];
        let key = PublisherKeypair::generate();
        let profile = key
            .sign_profile(ProfileDraft {
                display_name: "Studio".into(),
                description: String::new(),
                external_links: vec![],
                created_at_ms: 1,
            })
            .unwrap();
        let manifest = manifest.sign_release(&key, profile, 2, None).unwrap();
        let root_hash = manifest.root_hash.clone();
        store
            .lock()
            .unwrap()
            .upsert_file(&manifest, FileRole::Seeding, &archive_path)
            .unwrap();
        root_hash
    }

    #[tokio::test]
    async fn signed_scan_reaches_sqlite_and_malicious_result_quarantines_game() {
        let directory = fixture("flow");
        let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        let node = Node::start(
            store.clone(),
            growl_p2p::NodeConfig {
                mdns: false,
                ..growl_p2p::NodeConfig::default()
            },
        )
        .await
        .unwrap();
        let scanning = SharedScanning::default();
        let root_hash = register_game(&directory, &store, false);
        let summary = scan_game_with_engine(
            &node,
            &store,
            &scanning,
            &directory,
            &crate::verifier_identity::SharedVerifierSession::default(),
            &root_hash,
            VerificationEngine::new(MalwareScanner::new(vec![Arc::new(TestEngine)])),
        )
        .await
        .unwrap();
        assert_eq!(summary.overall, ScanStatus::Verified);
        let reports: Vec<VerificationReport> = store
            .lock()
            .unwrap()
            .list_verification_reports(&root_hash)
            .unwrap();
        assert_eq!(reports.len(), 4);
        assert!(reports.iter().all(|report| report.verify().is_ok()));

        let malicious_root = register_game(&directory, &store, true);
        let install_path = directory.join("library").join(&malicious_root);
        std::fs::create_dir_all(&install_path).unwrap();
        std::fs::write(install_path.join("start.sh"), b"#!/bin/sh\nexit 0\n").unwrap();
        store
            .lock()
            .unwrap()
            .set_game_installation(&malicious_root, &install_path)
            .unwrap();
        let malicious = scan_game_with_engine(
            &node,
            &store,
            &scanning,
            &directory,
            &crate::verifier_identity::SharedVerifierSession::default(),
            &malicious_root,
            VerificationEngine::new(MalwareScanner::new(vec![Arc::new(TestEngine)])),
        )
        .await
        .unwrap();
        assert_eq!(malicious.overall, ScanStatus::Malicious);
        assert!(!install_path.exists());
        assert!(store
            .lock()
            .unwrap()
            .game_quarantine(&malicious_root)
            .unwrap()
            .is_some());
        assert!(directory.join("quarantine").read_dir().unwrap().next().is_some());

        node.shutdown().await;
        std::fs::remove_dir_all(directory).ok();
    }
}
