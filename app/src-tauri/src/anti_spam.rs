use std::path::Path;

use base64::{engine::general_purpose, Engine as _};
use growl_antispam::{
    assess_duplicate, AntiSpamEvent, AntiSpamEventDraft, AntiSpamEventType, AntiSpamPayload,
    ComplaintStatus, DuplicateAssessment, ProductFingerprint, ProductRelation, ReasonCode,
};
use growl_core::{Manifest, PublisherKeypair};
use growl_p2p::node::SharedStore;
use growl_p2p::Node;
use growl_verification::{StructuralLimits, VerifierIdentity};
use rand::{rngs::OsRng, RngCore};

pub fn previous_release_id(
    store: &SharedStore,
    publisher_id: &str,
    product: &str,
) -> Result<Option<String>, String> {
    let store = store.lock().map_err(|error| error.to_string())?;
    let mut latest: Option<(u64, String)> = None;
    for entry in store.list_files().map_err(|error| error.to_string())? {
        let Ok(manifest) = Manifest::from_json(&entry.manifest_json) else { continue };
        if manifest.product.as_deref() != Some(product) || manifest.validate().is_err() {
            continue;
        }
        let Some(release) = &manifest.publisher else { continue };
        if release.publisher_id == publisher_id
            && latest.as_ref().is_none_or(|(timestamp, _)| release.signed_at_ms >= *timestamp)
        {
            latest = Some((release.signed_at_ms, release.release_id.clone()));
        }
    }
    Ok(latest.map(|(_, release_id)| release_id))
}

pub fn duplicate_assessment(
    store: &SharedStore,
    manifest: &Manifest,
    archive_path: &Path,
) -> Result<Option<DuplicateAssessment>, String> {
    let config = store
        .lock()
        .map_err(|error| error.to_string())?
        .anti_spam_config()
        .map_err(|error| error.to_string())?;
    let candidate_scan = growl_verification::structural::scan_archive(
        manifest,
        archive_path,
        &StructuralLimits::default(),
    );
    let candidate = ProductFingerprint {
        root_hash: manifest.root_hash.clone(),
        title: manifest.product.clone().unwrap_or_else(|| manifest.name.clone()),
        description: String::new(),
        cover_sha256: cover_hash(manifest.cover.as_deref()),
        files: candidate_scan.files.into_iter().map(|file| file.info).collect(),
    };
    let original_entries = store
        .lock()
        .map_err(|error| error.to_string())?
        .list_files()
        .map_err(|error| error.to_string())?;
    let mut originals = Vec::new();
    for entry in original_entries {
        let Ok(original) = Manifest::from_json(&entry.manifest_json) else { continue };
        if original.publisher.as_ref().map(|release| release.release_id.clone())
            == manifest.publisher.as_ref().map(|release| release.release_id.clone())
        {
            continue;
        }
        if original.entry_path.is_none() || original.validate().is_err() {
            continue;
        }
        if original.publisher.as_ref().map(|release| release.publisher_id.clone())
            == manifest.publisher.as_ref().map(|release| release.publisher_id.clone())
            && original.product == manifest.product
        {
            continue;
        }
        let files = store
            .lock()
            .map_err(|error| error.to_string())?
            .list_verification_reports(&entry.root_hash)
            .unwrap_or_default()
            .into_iter()
            .find(|report| {
                report.report.check_type == growl_verification::CheckType::Structural
                    && !report.report.files.is_empty()
            })
            .map(|report| report.report.files)
            .unwrap_or_default();
        originals.push(ProductFingerprint {
            root_hash: original.root_hash.clone(),
            title: original.product.clone().unwrap_or(original.name.clone()),
            description: String::new(),
            cover_sha256: cover_hash(original.cover.as_deref()),
            files,
        });
    }
    Ok(assess_duplicate(&candidate, &originals, &config))
}

pub async fn duplicate_assessment_async(
    store: &SharedStore,
    manifest: Manifest,
    archive_path: &Path,
) -> Result<Option<DuplicateAssessment>, String> {
    let store = store.clone();
    let archive_path = archive_path.to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        duplicate_assessment(&store, &manifest, &archive_path)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn cover_hash(cover: Option<&str>) -> Option<String> {
    let encoded = cover?.split_once(",")?.1;
    Some(growl_core::hash_to_hex(&growl_core::sha256(
        &general_purpose::STANDARD.decode(encoded).ok()?,
    )))
}

#[derive(Clone)]
pub enum EventActor {
    Publisher(PublisherKeypair),
    Verifier(VerifierIdentity),
}

pub fn actor_fields(actor: &EventActor) -> (String, String, String, u64) {
    match actor {
        EventActor::Publisher(identity) => (
            identity.publisher_id(),
            identity.public_key_hex(),
            identity.public_key_hex(),
            0,
        ),
        EventActor::Verifier(identity) => (
            identity.verifier_id().to_owned(),
            identity.public_key_hex(),
            identity.genesis_public_key().to_owned(),
            identity.key_epoch(),
        ),
    }
}

pub fn sign_event(actor: &EventActor, draft: AntiSpamEventDraft) -> Result<AntiSpamEvent, String> {
    match actor {
        EventActor::Publisher(identity) => {
            AntiSpamEvent::sign(draft, |bytes| identity.sign_message(bytes)).map_err(|error| error.to_string())
        }
        EventActor::Verifier(identity) => {
            AntiSpamEvent::sign(draft, |bytes| identity.sign(bytes).to_bytes()).map_err(|error| error.to_string())
        }
    }
}

pub async fn publish_event(
    node: &Node,
    store: &SharedStore,
    event: AntiSpamEvent,
) -> Result<(), String> {
    store
        .lock()
        .map_err(|error| error.to_string())?
        .save_antispam_event(&event)
        .map_err(|error| error.to_string())?;
    node.publish_antispam_event(event).await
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
    text: String,
    complaint_id: String,
    status: ComplaintStatus,
    evidence_hash: String,
    timestamp_ms: u64,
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
        payload: AntiSpamPayload {
            complaint_id: Some(complaint_id),
            status: Some(status),
            text: Some(text),
            ..AntiSpamPayload::default()
        },
    }
}

pub fn relation_draft(
    subject_id: String,
    actor_id: String,
    actor_public_key: String,
    actor_genesis_public_key: String,
    key_epoch: u64,
    related_release_id: String,
    original_release_id: String,
    relation: ProductRelation,
    timestamp_ms: u64,
) -> AntiSpamEventDraft {
    AntiSpamEventDraft {
        event_type: AntiSpamEventType::ProductRelationConfirmed,
        subject_id,
        actor_id,
        actor_public_key,
        actor_genesis_public_key,
        key_epoch,
        related_release_id: Some(related_release_id.clone()),
        reason_code: ReasonCode::Duplicate,
        evidence_hash: growl_core::hash_to_hex(&growl_core::sha256(
            format!("{related_release_id}:{original_release_id}:{relation:?}").as_bytes(),
        )),
        timestamp_ms,
        payload: AntiSpamPayload {
            relation: Some(relation),
            original_release_id: Some(original_release_id),
            ..AntiSpamPayload::default()
        },
    }
}

pub fn new_complaint_id() -> String {
    let mut bytes = [0_u8; 16];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use growl_antispam::{DuplicateKind, PublisherTier};
    use growl_core::{ProfileDraft, PublisherKeypair};
    use growl_store::{FileRole, Store};
    use growl_verification::VerificationEngine;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    use super::*;

    fn fixture() -> PathBuf {
        let mut random = [0_u8; 8];
        OsRng.fill_bytes(&mut random);
        let directory = std::env::temp_dir().join(format!("growl-app-antispam-{}", hex::encode(random)));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn signed_archive(
        directory: &Path,
        name: &str,
        title: &str,
        content: &[u8],
        key: &PublisherKeypair,
        profile: &growl_core::SignedPublisherProfile,
    ) -> (PathBuf, Manifest) {
        let path = directory.join(name);
        let file = fs::File::create(&path).unwrap();
        let mut zip = ZipWriter::new(file);
        zip.start_file("game/start.sh", SimpleFileOptions::default().unix_permissions(0o755))
            .unwrap();
        zip.write_all(content).unwrap();
        zip.finish().unwrap();
        let mut manifest = Manifest::from_file(&path).unwrap();
        manifest.product = Some(title.into());
        manifest.content_version = Some(1);
        manifest.entry_path = Some("start.sh".into());
        manifest.product_type = Some("game".into());
        manifest.platforms = vec!["linux".into(), "macos".into()];
        let manifest = manifest.sign_release(key, profile.clone(), 2, None).unwrap();
        (path, manifest)
    }

    #[test]
    fn duplicate_detection_and_previous_release_work_on_real_packages() {
        let directory = fixture();
        let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        let key = PublisherKeypair::generate();
        let profile = key
            .sign_profile(ProfileDraft {
                display_name: "Studio".into(),
                description: String::new(),
                external_links: vec![],
                created_at_ms: 1,
            })
            .unwrap();
        let (original_path, original) = signed_archive(
            &directory,
            "original.zip",
            "Example Game",
            b"#!/bin/sh\nexit 0\n",
            &key,
            &profile,
        );
        store
            .lock()
            .unwrap()
            .upsert_file(&original, FileRole::Seeding, &original_path)
            .unwrap();
        let reports = VerificationEngine::default()
            .scan_with_verifier(&original, &original_path, &VerifierIdentity::generate(None), 2, 3)
            .unwrap()
            .reports;
        for report in reports {
            store.lock().unwrap().save_verification_report(&report).unwrap();
        }
        assert_eq!(
            previous_release_id(&store, &profile.profile.publisher_id, "Example Game").unwrap(),
            Some(original.publisher.as_ref().unwrap().release_id.clone())
        );
        assert_eq!(previous_release_id(&store, &profile.profile.publisher_id, "Other").unwrap(), None);

        let (renamed_path, renamed) = signed_archive(
            &directory,
            "renamed.zip",
            "Renamed Game",
            b"#!/bin/sh\nexit 0\n",
            &key,
            &profile,
        );
        let duplicate = duplicate_assessment(&store, &renamed, &renamed_path).unwrap().unwrap();
        assert_eq!(duplicate.kind, DuplicateKind::ExactContent);
        assert!(duplicate.limits_visibility());

        let other_key = PublisherKeypair::generate();
        let other_profile = other_key
            .sign_profile(ProfileDraft {
                display_name: "Fork Studio".into(),
                description: String::new(),
                external_links: vec![],
                created_at_ms: 1,
            })
            .unwrap();
        let (fork_path, fork) = signed_archive(
            &directory,
            "fork.zip",
            "Example Game",
            b"#!/bin/sh\necho fork\nexit 0\n",
            &other_key,
            &other_profile,
        );
        let fork_result = duplicate_assessment(&store, &fork, &fork_path).unwrap().unwrap();
        assert_eq!(fork_result.kind, DuplicateKind::PossibleFork);
        assert!(!fork_result.limits_visibility());

        let tier = growl_antispam::tier_at(
            &growl_antispam::AntiSpamConfig::default(),
            &growl_antispam::PublisherHistory::default(),
            100,
        );
        assert_eq!(tier, PublisherTier::New);
        fs::remove_dir_all(directory).ok();
    }
}
