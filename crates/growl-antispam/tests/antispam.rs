use growl_antispam::{
    assess_duplicate, check_publication, tier_at, AntiSpamConfig, AntiSpamEvent, CatalogStatus,
    AntiSpamEventDraft, AntiSpamEventType, AntiSpamPayload, ComplaintStatus, DuplicateKind,
    ProductFingerprint, PublicationUsage, PublisherHistory, PublisherTier, ReasonCode,
};
use growl_verification::{VerifiedFile, VerifierIdentity};

fn file(path: &str, hash: &str, executable: bool) -> VerifiedFile {
    VerifiedFile {
        path: path.into(),
        size: 1,
        sha256: hash.into(),
        kind: if executable { "elf".into() } else { "data".into() },
        executable,
    }
}

fn product(root: &str, title: &str, files: Vec<VerifiedFile>) -> ProductFingerprint {
    ProductFingerprint {
        root_hash: root.into(),
        title: title.into(),
        description: "An ordinary exploration game".into(),
        cover_sha256: None,
        files,
    }
}

#[test]
fn tiers_change_from_verified_history_incidents_and_remediation() {
    let config = AntiSpamConfig::default();
    let new = PublisherHistory::default();
    assert_eq!(tier_at(&config, &new, 100), PublisherTier::New);
    let usage = PublicationUsage {
        publications_in_window: config.new_tier.max_publications,
        active_publications: 0,
        updates_in_window: 0,
        last_rejected_republish_ms: None,
    };
    assert!(!check_publication(&config, &new, &usage, 100, false).allowed);

    let established = PublisherHistory {
        independent_groups: 2,
        clean_releases: 3,
        ..PublisherHistory::default()
    };
    assert_eq!(tier_at(&config, &established, 100), PublisherTier::Established);
    assert!(check_publication(&config, &established, &usage, 100, false).allowed);

    let incident = PublisherHistory {
        confirmed_incidents: 1,
        ..established
    };
    assert_eq!(tier_at(&config, &incident, 100), PublisherTier::Restricted);
    let remediated = PublisherHistory {
        remediated_incidents: 1,
        last_remediation_ms: Some(100),
        ..incident
    };
    assert_eq!(tier_at(&config, &remediated, 100), PublisherTier::New);
    assert_eq!(
        tier_at(&config, &remediated, 100 + config.restore_normal_activity_ms + 1),
        PublisherTier::Established
    );
}

#[test]
fn duplicates_distinguish_content_forks_and_similar_titles() {
    let config = AntiSpamConfig::default();
    let original = product(
        "ab".repeat(32).as_str(),
        "Example Game",
        vec![file("start", "aa".repeat(32).as_str(), true)],
    );
    let exact = assess_duplicate(&original, &[original.clone()], &config).unwrap();
    assert_eq!(exact.kind, DuplicateKind::ExactContent);
    assert!(exact.limits_visibility());

    let mut renamed = original.clone();
    renamed.root_hash = "cd".repeat(32);
    renamed.title = "Renamed Game".into();
    let package = assess_duplicate(&renamed, &[original.clone()], &config).unwrap();
    assert_eq!(package.kind, DuplicateKind::PackageMatch);

    let fork = product(
        "ef".repeat(32).as_str(),
        "Example Game",
        vec![file("start", "bb".repeat(32).as_str(), true)],
    );
    let fork_result = assess_duplicate(&fork, &[original.clone()], &config).unwrap();
    assert_eq!(fork_result.kind, DuplicateKind::PossibleFork);
    assert!(!fork_result.limits_visibility());

    let similar = product(
        "12".repeat(32).as_str(),
        "Example Game!",
        vec![file("other", "cc".repeat(32).as_str(), false)],
    );
    let similar_result = assess_duplicate(&similar, &[original], &config).unwrap();
    assert_eq!(similar_result.kind, DuplicateKind::SimilarOnly);
    assert!(!similar_result.limits_visibility());
}

#[test]
fn quarantined_products_are_hidden_only_from_catalog_surfaces() {
    assert!(!CatalogStatus::Quarantined.visible_in_store());
    assert!(!CatalogStatus::Removed.visible_in_store());
    assert!(CatalogStatus::LimitedVisibility.visible_in_store());
    assert!(!CatalogStatus::LimitedVisibility.visible_in_recommendations());
    assert!(CatalogStatus::Published.visible_in_recommendations());
}

#[test]
fn signed_antispam_events_detect_tampering() {
    let identity = VerifierIdentity::generate(None);
    let event = AntiSpamEvent::sign(
        AntiSpamEventDraft {
            event_type: AntiSpamEventType::ComplaintSubmitted,
            subject_id: format!("growl:ed25519:{}", "42".repeat(32)),
            actor_id: identity.verifier_id().to_owned(),
            actor_public_key: identity.public_key_hex(),
            actor_genesis_public_key: identity.genesis_public_key().to_owned(),
            key_epoch: 0,
            related_release_id: None,
            reason_code: ReasonCode::Spam,
            evidence_hash: growl_core::hash_to_hex(&growl_core::sha256(b"evidence")),
            timestamp_ms: 100,
            payload: AntiSpamPayload {
                complaint_id: Some("complaint-1".into()),
                status: Some(ComplaintStatus::New),
                text: Some("specific reason".into()),
                ..AntiSpamPayload::default()
            },
        },
        |bytes| identity.sign(bytes).to_bytes(),
    )
    .unwrap();
    event.verify().unwrap();
    let mut changed = event;
    changed.payload.text = Some("forged".into());
    assert!(changed.verify().is_err());
}
