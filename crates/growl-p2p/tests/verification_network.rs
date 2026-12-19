use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use growl_core::{Manifest, ProfileDraft, PublisherKeypair};
use growl_p2p::{sync_verification_reports, Node, NodeConfig};
use growl_store::{FileRole, Store};
use growl_verification::{
    CheckType, ScanStatus, VerificationEngine, VerificationReport, VerifierIdentity,
};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn fixture(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!(
        "growl-verification-network-{name}-{}",
        libp2p::PeerId::random(),
    ));
    fs::create_dir_all(&directory).unwrap();
    directory
}

fn signed_archive(directory: &Path) -> (PathBuf, Manifest) {
    let path = directory.join("game.zip");
    let file = fs::File::create(&path).unwrap();
    let mut zip = ZipWriter::new(file);
    zip.start_file("game/start.sh", SimpleFileOptions::default().unix_permissions(0o755))
        .unwrap();
    zip.write_all(b"#!/bin/sh\nexit 0\n").unwrap();
    zip.finish().unwrap();
    let mut manifest = Manifest::from_file(&path).unwrap();
    manifest.product = Some("Network Game".into());
    manifest.content_version = Some(1);
    manifest.entry_path = Some("start.sh".into());
    manifest.product_type = Some("game".into());
    manifest.platforms = vec!["macos".into(), "linux".into()];
    let key = PublisherKeypair::generate();
    let profile = key
        .sign_profile(ProfileDraft {
            display_name: "Publisher".into(),
            description: String::new(),
            external_links: vec![],
            created_at_ms: 1,
        })
        .unwrap();
    let manifest = manifest.sign_release(&key, profile, 2, None).unwrap();
    (path, manifest)
}

fn scan(manifest: &Manifest, path: &Path, verifier: &VerifierIdentity) -> Vec<VerificationReport> {
    let now = growl_econ::now_ms();
    VerificationEngine::default()
        .scan_with_verifier(manifest, path, verifier, now, now + 1)
        .unwrap()
        .reports
}

fn report_count(store: &Arc<Mutex<Store>>, root_hash: &str) -> usize {
    store
        .lock()
        .unwrap()
        .list_verification_reports(root_hash)
        .unwrap()
        .len()
}

async fn wait_for_count(store: &Arc<Mutex<Store>>, root_hash: &str, count: usize) {
    for _ in 0..100 {
        if report_count(store, root_hash) >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {count} reports");
}

#[tokio::test]
async fn two_verifiers_exchange_signed_reports_and_reject_invalid_subjects() {
    let directory = fixture("two-nodes");
    let (archive, manifest) = signed_archive(&directory);
    let root_hash = manifest.root_hash.clone();
    let release_id = manifest.publisher.as_ref().unwrap().release_id.clone();
    let manifest_hash = growl_verification::manifest_hash(&manifest).unwrap();
    let store_a = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    let store_b = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    store_a.lock().unwrap().upsert_file(&manifest, FileRole::Seeding, &archive).unwrap();
    store_b.lock().unwrap().upsert_file(&manifest, FileRole::Seeding, &archive).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let node_a = Node::start(
        store_a.clone(),
        NodeConfig {
            port,
            mdns: false,
            ..NodeConfig::default()
        },
    )
    .await
    .unwrap();
    let node_b = Node::start(
        store_b.clone(),
        NodeConfig {
            bootstrap: vec![format!("/ip4/127.0.0.1/tcp/{port}/p2p/{}", node_a.peer_id)],
            mdns: false,
            ..NodeConfig::default()
        },
    )
    .await
    .unwrap();
    node_b.wait_for_peer(Duration::from_secs(10)).await;
    node_a.wait_for_peer(Duration::from_secs(10)).await;

    let verifier_a = VerifierIdentity::generate(Some("checker-a".into()));
    let verifier_b = VerifierIdentity::generate(Some("checker-b".into()));
    let reports_a = scan(&manifest, &archive, &verifier_a);
    let reports_b = scan(&manifest, &archive, &verifier_b);
    let report_a = reports_a
        .iter()
        .find(|report| report.report.check_type == CheckType::Structural)
        .unwrap()
        .clone();
    let report_b = reports_b
        .iter()
        .find(|report| report.report.check_type == CheckType::Structural)
        .unwrap()
        .clone();
    store_a.lock().unwrap().save_verification_report(&report_a).unwrap();
    store_b.lock().unwrap().save_verification_report(&report_b).unwrap();
    node_a.publish_verification_report(report_a.clone()).await.unwrap();
    wait_for_count(&store_b, &root_hash, 2).await;
    node_b.publish_verification_report(report_b.clone()).await.unwrap();
    wait_for_count(&store_a, &root_hash, 2).await;

    let shared = store_b.lock().unwrap().list_verification_reports(&root_hash).unwrap();
    assert_eq!(shared.len(), 2);
    assert!(shared.iter().any(|report| report.report.verifier_id == verifier_a.verifier_id()));
    assert!(shared.iter().any(|report| report.report.verifier_id == verifier_b.verifier_id()));
    let sync = sync_verification_reports(&node_b, &store_b, &release_id, &manifest_hash).await;
    assert!(sync.duplicate_reports >= 1);
    assert_eq!(report_count(&store_b, &root_hash), 2);

    let candidates = node_b
        .get_release_candidates(node_a.peer_id, 0, 10)
        .await
        .unwrap();
    assert_eq!(candidates[0].release_id, release_id);

    let before = report_count(&store_b, &root_hash);
    let mut forged = report_a.clone();
    forged.report.status = ScanStatus::Malicious;
    node_a.publish_verification_report(forged).await.unwrap();

    let mut wrong_release_payload = report_a.report.clone();
    wrong_release_payload.release_id = Some("00".repeat(32));
    let wrong_release = VerificationReport::sign_with_verifier(wrong_release_payload, &verifier_a).unwrap();
    node_a.publish_verification_report(wrong_release).await.unwrap();

    let mut wrong_manifest_payload = report_a.report.clone();
    wrong_manifest_payload.manifest_hash = "11".repeat(32);
    let wrong_manifest = VerificationReport::sign_with_verifier(wrong_manifest_payload, &verifier_a).unwrap();
    node_a.publish_verification_report(wrong_manifest).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(report_count(&store_b, &root_hash), before);

    let mut conflict_payload = report_a.report.clone();
    conflict_payload.status = ScanStatus::Malicious;
    conflict_payload.started_at_ms = Some(growl_econ::now_ms() + 1_000);
    conflict_payload.completed_at_ms = Some(growl_econ::now_ms() + 1_001);
    conflict_payload.checked_at_ms = conflict_payload.completed_at_ms.unwrap();
    let conflict = VerificationReport::sign_with_verifier(conflict_payload, &verifier_a).unwrap();
    node_a.publish_verification_report(conflict).await.unwrap();
    wait_for_count(&store_b, &root_hash, before + 1).await;
    let reports = store_b.lock().unwrap().list_verification_reports(&root_hash).unwrap();
    assert!(reports.iter().any(|report| report.report.status == ScanStatus::Verified));
    assert!(reports.iter().any(|report| report.report.status == ScanStatus::Malicious));

    let revocation = verifier_a.revoke(growl_econ::now_ms()).unwrap();
    node_a.publish_verifier_event(revocation).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let after_revocation = report_count(&store_b, &root_hash);
    let new_report = scan(&manifest, &archive, &verifier_a)[0].clone();
    node_a.publish_verification_report(new_report).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(report_count(&store_b, &root_hash), after_revocation);

    node_a.shutdown().await;
    let retained = report_count(&store_b, &root_hash);
    let sync = sync_verification_reports(&node_b, &store_b, &release_id, &manifest_hash).await;
    assert_eq!(sync.new_reports, 0);
    assert_eq!(report_count(&store_b, &root_hash), retained);
    node_b.shutdown().await;
    fs::remove_dir_all(directory).ok();
}

#[test]
fn signed_report_cache_survives_store_reopen() {
    let directory = fixture("restart");
    let (archive, manifest) = signed_archive(&directory);
    let verifier = VerifierIdentity::generate(None);
    let report = scan(&manifest, &archive, &verifier)[0].clone();
    let database = directory.join("state.db");
    {
        let store = Store::open(&database).unwrap();
        store.upsert_file(&manifest, FileRole::Seeding, &archive).unwrap();
        store.save_verification_report(&report).unwrap();
        store.save_verification_report(&report).unwrap();
        assert_eq!(store.list_verification_reports(&manifest.root_hash).unwrap().len(), 1);
    }
    let reopened = Store::open(&database).unwrap();
    let cached = reopened.list_verification_reports(&manifest.root_hash).unwrap();
    assert_eq!(cached.len(), 1);
    assert_eq!(cached[0].report_id, report.report_id);
    assert!(cached[0].verify().is_ok());
    fs::remove_dir_all(directory).ok();
}

#[tokio::test]
async fn antispam_events_sync_without_global_verdicts() {
    let directory = fixture("antispam");
    let store_a = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    let store_b = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let node_a = Node::start(
        store_a.clone(),
        NodeConfig {
            port,
            mdns: false,
            ..NodeConfig::default()
        },
    )
    .await
    .unwrap();
    let node_b = Node::start(
        store_b.clone(),
        NodeConfig {
            bootstrap: vec![format!("/ip4/127.0.0.1/tcp/{port}/p2p/{}", node_a.peer_id)],
            mdns: false,
            ..NodeConfig::default()
        },
    )
    .await
    .unwrap();
    node_a.wait_for_peer(Duration::from_secs(10)).await;
    node_b.wait_for_peer(Duration::from_secs(10)).await;

    let subject = format!("growl:ed25519:{}", "42".repeat(32));
    let actor = VerifierIdentity::generate(Some("anti-spam-reviewer".into()));
    let draft = growl_antispam::AntiSpamEventDraft {
        event_type: growl_antispam::AntiSpamEventType::ComplaintSubmitted,
        subject_id: subject.clone(),
        actor_id: actor.verifier_id().to_owned(),
        actor_public_key: actor.public_key_hex(),
        actor_genesis_public_key: actor.genesis_public_key().to_owned(),
        key_epoch: 0,
        related_release_id: None,
        reason_code: growl_antispam::ReasonCode::Spam,
        evidence_hash: growl_core::hash_to_hex(&growl_core::sha256(b"same complaint evidence")),
        timestamp_ms: growl_econ::now_ms(),
        payload: growl_antispam::AntiSpamPayload {
            complaint_id: Some("complaint-1".into()),
            status: Some(growl_antispam::ComplaintStatus::New),
            text: Some("Concrete spam evidence".into()),
            ..growl_antispam::AntiSpamPayload::default()
        },
    };
    let event = growl_antispam::AntiSpamEvent::sign(draft, |bytes| actor.sign(bytes).to_bytes()).unwrap();
    store_a.lock().unwrap().save_antispam_event(&event).unwrap();
    node_a.publish_antispam_event(event.clone()).await.unwrap();
    for _ in 0..100 {
        if !store_b.lock().unwrap().antispam_events(&subject, None, 64).unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(store_b.lock().unwrap().antispam_events(&subject, None, 64).unwrap().len(), 1);
    let sync = growl_p2p::sync_antispam_events(&node_b, &store_b, &subject, None).await;
    assert!(sync.duplicate_events >= 1);

    let mut forged = event.clone();
    forged.reason_code = growl_antispam::ReasonCode::MaliciousContent;
    node_a.publish_antispam_event(forged).await.unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(store_b.lock().unwrap().antispam_events(&subject, None, 64).unwrap().len(), 1);
    assert_eq!(store_b.lock().unwrap().publisher_history(&subject, &[]).unwrap().confirmed_incidents, 0);

    let mut confirmations = Vec::new();
    for index in 0..4 {
        let reviewer = VerifierIdentity::generate(None);
        let mut reviewed = event.clone();
        reviewed.event_type = growl_antispam::AntiSpamEventType::ComplaintReviewed;
        reviewed.actor_id = reviewer.verifier_id().to_owned();
        reviewed.actor_public_key = reviewer.public_key_hex();
        reviewed.actor_genesis_public_key = reviewer.genesis_public_key().to_owned();
        reviewed.timestamp_ms = growl_econ::now_ms() + index;
        reviewed.payload.status = Some(growl_antispam::ComplaintStatus::Confirmed);
        let reviewed = growl_antispam::AntiSpamEvent::sign(
            growl_antispam::AntiSpamEventDraft {
                event_type: reviewed.event_type,
                subject_id: reviewed.subject_id,
                actor_id: reviewed.actor_id,
                actor_public_key: reviewed.actor_public_key,
                actor_genesis_public_key: reviewed.actor_genesis_public_key,
                key_epoch: 0,
                related_release_id: None,
                reason_code: reviewed.reason_code,
                evidence_hash: reviewed.evidence_hash,
                timestamp_ms: reviewed.timestamp_ms,
                payload: reviewed.payload,
            },
            |bytes| reviewer.sign(bytes).to_bytes(),
        )
        .unwrap();
        store_a.lock().unwrap().save_antispam_event(&reviewed).unwrap();
        confirmations.push(reviewed);
    }
    assert_eq!(store_b.lock().unwrap().publisher_history(&subject, &[]).unwrap().confirmed_incidents, 0);
    for confirmation in &confirmations {
        store_b.lock().unwrap().save_antispam_event(confirmation).unwrap();
    }
    assert_eq!(store_b.lock().unwrap().publisher_history(&subject, &[]).unwrap().confirmed_incidents, 0);

    let mut own_review = confirmations[0].clone();
    own_review.actor_id = actor.verifier_id().to_owned();
    own_review.actor_public_key = actor.public_key_hex();
    own_review.actor_genesis_public_key = actor.genesis_public_key().to_owned();
    own_review.evidence_hash = growl_core::hash_to_hex(&growl_core::sha256(b"own unverified claim"));
    own_review.payload.complaint_id = Some("complaint-own-without-proof".into());
    let own_review = growl_antispam::AntiSpamEvent::sign(
        growl_antispam::AntiSpamEventDraft {
            event_type: own_review.event_type,
            subject_id: own_review.subject_id,
            actor_id: own_review.actor_id,
            actor_public_key: own_review.actor_public_key,
            actor_genesis_public_key: own_review.actor_genesis_public_key,
            key_epoch: 0,
            related_release_id: None,
            reason_code: own_review.reason_code,
            evidence_hash: own_review.evidence_hash,
            timestamp_ms: growl_econ::now_ms() + 9,
            payload: own_review.payload,
        },
        |bytes| actor.sign(bytes).to_bytes(),
    )
    .unwrap();
    store_b.lock().unwrap().save_antispam_event(&own_review).unwrap();
    assert_eq!(
        store_b
            .lock()
            .unwrap()
            .publisher_history(&subject, &[actor.verifier_id().to_owned()])
            .unwrap()
            .confirmed_incidents,
        0
    );

    let independent = VerifierIdentity::generate(None);
    let independent_event = growl_antispam::AntiSpamEvent::sign(
        growl_antispam::AntiSpamEventDraft {
            event_type: growl_antispam::AntiSpamEventType::ComplaintReviewed,
            subject_id: subject.clone(),
            actor_id: independent.verifier_id().to_owned(),
            actor_public_key: independent.public_key_hex(),
            actor_genesis_public_key: independent.genesis_public_key().to_owned(),
            key_epoch: 0,
            related_release_id: None,
            reason_code: growl_antispam::ReasonCode::Spam,
            evidence_hash: growl_core::hash_to_hex(&growl_core::sha256(b"independent evidence")),
            timestamp_ms: growl_econ::now_ms() + 10,
            payload: growl_antispam::AntiSpamPayload {
                complaint_id: Some("complaint-1".into()),
                status: Some(growl_antispam::ComplaintStatus::Confirmed),
                text: Some("Independent review".into()),
                ..growl_antispam::AntiSpamPayload::default()
            },
        },
        |bytes| independent.sign(bytes).to_bytes(),
    )
    .unwrap();
    store_b.lock().unwrap().save_antispam_event(&independent_event).unwrap();
    assert_eq!(store_b.lock().unwrap().publisher_history(&subject, &[]).unwrap().confirmed_incidents, 1);

    store_b
        .lock()
        .unwrap()
        .set_catalog_status("ab".repeat(32).as_str(), growl_antispam::CatalogStatus::Removed, Some("local only"), None, 20)
        .unwrap();
    let sync = growl_p2p::sync_antispam_events(&node_b, &store_b, &subject, None).await;
    assert_eq!(sync.rejected_events, 0);
    assert_eq!(store_b.lock().unwrap().catalog_entry("ab".repeat(32).as_str()).unwrap().status, growl_antispam::CatalogStatus::Removed);

    node_a.shutdown().await;
    node_b.shutdown().await;
    fs::remove_dir_all(directory).ok();
}
