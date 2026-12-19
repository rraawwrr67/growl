use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};

use crate::{CoreError, Manifest};

pub const PUBLISHER_PROFILE_SCHEMA: &str = "growl.publisher-profile.v1";
pub const RELEASE_SIGNATURE_SCHEMA: &str = "growl.release-signature.v1";
pub const PUBLISHER_KEY_STORE_SCHEMA: &str = "growl.publisher-key-store.v1";
const PROFILE_DOMAIN: &[u8] = b"growl.publisher-profile.v1\0";
const RELEASE_DOMAIN: &[u8] = b"growl.release-signature.v1\0";
const RELEASE_ID_DOMAIN: &[u8] = b"growl.release-id.v1\0";
const ED25519: &str = "Ed25519";

#[derive(Clone)]
pub struct PublisherKeypair(SigningKey);

impl PublisherKeypair {
    pub fn generate() -> Self {
        Self(SigningKey::generate(&mut OsRng))
    }

    pub fn from_secret_bytes(bytes: &[u8; 32]) -> Self {
        Self(SigningKey::from_bytes(bytes))
    }

    pub fn secret_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn public_key_hex(&self) -> String {
        hex::encode(self.0.verifying_key().as_bytes())
    }

    pub fn publisher_id(&self) -> String {
        publisher_id_for_key(&self.public_key_hex())
    }

    pub fn sign_message(&self, bytes: &[u8]) -> [u8; 64] {
        self.0.sign(bytes).to_bytes()
    }

    pub fn sign_profile(&self, draft: ProfileDraft) -> Result<SignedPublisherProfile, CoreError> {
        let profile = PublisherProfile {
            schema: PUBLISHER_PROFILE_SCHEMA.into(),
            publisher_id: self.publisher_id(),
            public_key: self.public_key_hex(),
            display_name: draft.display_name,
            description: draft.description,
            external_links: draft.external_links,
            created_at_ms: draft.created_at_ms,
        };
        validate_profile(&profile)?;
        let signature = self.0.sign(&domain_signed_bytes(PROFILE_DOMAIN, &profile)?);
        Ok(SignedPublisherProfile {
            profile,
            algorithm: ED25519.into(),
            signature: hex::encode(signature.to_bytes()),
        })
    }

    pub fn sign_release(
        &self,
        manifest: &Manifest,
        profile: SignedPublisherProfile,
        signed_at_ms: u64,
        previous_release_id: Option<String>,
    ) -> Result<SignedRelease, CoreError> {
        profile.verify()?;
        if profile.profile.publisher_id != self.publisher_id() {
            return Err(invalid("profile belongs to another publisher key"));
        }
        if manifest.publisher.is_some() {
            return Err(invalid("manifest is already signed"));
        }
        let mut release = SignedRelease {
            schema: RELEASE_SIGNATURE_SCHEMA.into(),
            release_id: String::new(),
            publisher_id: self.publisher_id(),
            public_key: self.public_key_hex(),
            signed_at_ms,
            previous_release_id,
            profile,
            algorithm: ED25519.into(),
            signature: String::new(),
        };
        release.release_id = release_id(manifest, &release)?;
        validate_release_fields(&release)?;
        let signature = self.0.sign(&release_signing_bytes(manifest, &release)?);
        release.signature = hex::encode(signature.to_bytes());
        Ok(release)
    }
}

#[derive(Debug, Clone)]
pub struct ProfileDraft {
    pub display_name: String,
    pub description: String,
    pub external_links: Vec<String>,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublisherProfile {
    pub schema: String,
    pub publisher_id: String,
    pub public_key: String,
    pub display_name: String,
    pub description: String,
    pub external_links: Vec<String>,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedPublisherProfile {
    pub profile: PublisherProfile,
    pub algorithm: String,
    pub signature: String,
}

impl SignedPublisherProfile {
    pub fn verify(&self) -> Result<(), CoreError> {
        validate_profile(&self.profile)?;
        if self.algorithm != ED25519 {
            return Err(invalid("unsupported profile signature algorithm"));
        }
        let key = verifying_key(&self.profile.public_key)?;
        let signature = signature(&self.signature)?;
        key.verify(&domain_signed_bytes(PROFILE_DOMAIN, &self.profile)?, &signature)
            .map_err(|_| invalid("invalid profile signature"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedRelease {
    pub schema: String,
    pub release_id: String,
    pub publisher_id: String,
    pub public_key: String,
    pub signed_at_ms: u64,
    pub previous_release_id: Option<String>,
    pub profile: SignedPublisherProfile,
    pub algorithm: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PublisherVerification {
    pub release_id: String,
    pub publisher_id: String,
    pub public_key: String,
    pub display_name: String,
}

#[derive(Serialize)]
struct ReleaseCommitment<'a> {
    manifest: &'a Manifest,
    profile: &'a SignedPublisherProfile,
    publisher_id: &'a str,
    public_key: &'a str,
    signed_at_ms: u64,
    previous_release_id: &'a Option<String>,
}

impl Manifest {
    pub fn sign_release(
        mut self,
        keypair: &PublisherKeypair,
        profile: SignedPublisherProfile,
        signed_at_ms: u64,
        previous_release_id: Option<String>,
    ) -> Result<Self, CoreError> {
        self.publisher = Some(keypair.sign_release(
            &self,
            profile,
            signed_at_ms,
            previous_release_id,
        )?);
        self.validate()?;
        Ok(self)
    }

    pub fn verify_publisher(&self) -> Result<Option<PublisherVerification>, CoreError> {
        let Some(release) = &self.publisher else { return Ok(None) };
        validate_release_fields(release)?;
        release.profile.verify()?;
        if release.publisher_id != release.profile.profile.publisher_id
            || release.public_key != release.profile.profile.public_key
        {
            return Err(invalid("release and profile publisher identities differ"));
        }
        let expected_id = release_id(self, release)?;
        if release.release_id != expected_id {
            return Err(invalid("release ID does not match signed content"));
        }
        let key = verifying_key(&release.public_key)?;
        let signature = signature(&release.signature)?;
        key.verify(&release_signing_bytes(self, release)?, &signature)
            .map_err(|_| invalid("invalid release signature"))?;
        Ok(Some(PublisherVerification {
            release_id: release.release_id.clone(),
            publisher_id: release.publisher_id.clone(),
            public_key: release.public_key.clone(),
            display_name: release.profile.profile.display_name.clone(),
        }))
    }
}

fn validate_profile(profile: &PublisherProfile) -> Result<(), CoreError> {
    if profile.schema != PUBLISHER_PROFILE_SCHEMA {
        return Err(invalid("unsupported publisher profile schema"));
    }
    if profile.display_name.trim().is_empty()
        || profile.display_name.len() > 128
        || profile.display_name != profile.display_name.trim()
        || profile.display_name.chars().any(char::is_control)
    {
        return Err(invalid("invalid publisher display name"));
    }
    if profile.description.len() > 4096
        || profile.description.chars().any(|character| {
            character.is_control() && !matches!(character, '\n' | '\r' | '\t')
        })
    {
        return Err(invalid("invalid publisher description"));
    }
    if profile.created_at_ms == 0
        || profile.external_links.len() > 8
        || profile.external_links.iter().any(|link| {
            link.len() > 2048
                || link.trim() != link
                || link.chars().any(char::is_control)
                || !(link.starts_with("https://") || link.starts_with("http://"))
        })
    {
        return Err(invalid("invalid publisher profile metadata"));
    }
    let key = verifying_key(&profile.public_key)?;
    if profile.publisher_id != publisher_id_for_key(&hex::encode(key.as_bytes())) {
        return Err(invalid("publisher ID does not match profile public key"));
    }
    Ok(())
}

fn validate_release_fields(release: &SignedRelease) -> Result<(), CoreError> {
    if release.schema != RELEASE_SIGNATURE_SCHEMA {
        return Err(invalid("unsupported release signature schema"));
    }
    if release.algorithm != ED25519 || release.signed_at_ms == 0 {
        return Err(invalid("invalid release signature metadata"));
    }
    crate::hash_from_hex(&release.release_id)
        .map_err(|_| invalid("invalid release ID"))?;
    if release.previous_release_id.as_deref() == Some(release.release_id.as_str()) {
        return Err(invalid("release cannot reference itself"));
    }
    if let Some(previous) = &release.previous_release_id {
        crate::hash_from_hex(previous).map_err(|_| invalid("invalid previous release ID"))?;
    }
    verifying_key(&release.public_key)?;
    if release.publisher_id != publisher_id_for_key(&release.public_key) {
        return Err(invalid("publisher ID does not match release public key"));
    }
    Ok(())
}

fn release_signing_bytes(manifest: &Manifest, release: &SignedRelease) -> Result<Vec<u8>, CoreError> {
    let mut unsigned = manifest.clone();
    unsigned.publisher = None;
    let commitment = ReleaseCommitment {
        manifest: &unsigned,
        profile: &release.profile,
        publisher_id: &release.publisher_id,
        public_key: &release.public_key,
        signed_at_ms: release.signed_at_ms,
        previous_release_id: &release.previous_release_id,
    };
    domain_signed_bytes(RELEASE_DOMAIN, &commitment)
}

fn release_id(manifest: &Manifest, release: &SignedRelease) -> Result<String, CoreError> {
    let mut unsigned = manifest.clone();
    unsigned.publisher = None;
    let commitment = ReleaseCommitment {
        manifest: &unsigned,
        profile: &release.profile,
        publisher_id: &release.publisher_id,
        public_key: &release.public_key,
        signed_at_ms: release.signed_at_ms,
        previous_release_id: &release.previous_release_id,
    };
    Ok(hex::encode(crate::sha256(&domain_signed_bytes(
        RELEASE_ID_DOMAIN,
        &commitment,
    )?)))
}

fn domain_signed_bytes<T: Serialize>(domain: &[u8], value: &T) -> Result<Vec<u8>, CoreError> {
    let mut bytes = Vec::from(domain);
    bytes.extend(serde_json::to_vec(value)?);
    Ok(bytes)
}

fn publisher_id_for_key(public_key: &str) -> String {
    format!("growl:ed25519:{public_key}")
}

fn verifying_key(value: &str) -> Result<VerifyingKey, CoreError> {
    let bytes: [u8; 32] = hex::decode(value)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| invalid("publisher public key must contain 32 bytes of hex"))?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| invalid("invalid Ed25519 public key"))
}

fn signature(value: &str) -> Result<Signature, CoreError> {
    let bytes: [u8; 64] = hex::decode(value)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| invalid("publisher signature must contain 64 bytes of hex"))?;
    Ok(Signature::from_bytes(&bytes))
}

fn invalid(message: impl Into<String>) -> CoreError {
    CoreError::InvalidPublisher(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest {
            version: 1,
            name: "game.zip".into(),
            size: 4,
            chunk_size: 4,
            chunk_hashes: vec![crate::hash_to_hex(&crate::sha256(b"game"))],
            root_hash: crate::hash_to_hex(&crate::sha256(b"game")),
            algo: "fixed".into(),
            product: Some("Game".into()),
            content_version: Some(1),
            price_usd_micros: Some(499_000),
            cover: Some("data:image/png;base64,AAAA".into()),
            entry_path: Some("game".into()),
            chunk_lengths: vec![],
            product_type: Some("game".into()),
            platforms: vec!["linux".into()],
            publisher: None,
        }
    }

    fn key_and_profile() -> (PublisherKeypair, SignedPublisherProfile) {
        let key = PublisherKeypair::generate();
        let profile = key
            .sign_profile(ProfileDraft {
                display_name: "Studio".into(),
                description: "Independent developer".into(),
                external_links: vec!["https://studio.example".into()],
                created_at_ms: 1,
            })
            .unwrap();
        (key, profile)
    }

    #[test]
    fn signed_profile_and_manifest_roundtrip() {
        let (key, profile) = key_and_profile();
        profile.verify().unwrap();
        let signed = manifest().sign_release(&key, profile, 2, None).unwrap();
        let verified = signed.verify_publisher().unwrap().unwrap();
        assert_eq!(verified.publisher_id, key.publisher_id());
        assert_eq!(verified.display_name, "Studio");
        let decoded = Manifest::from_json(&signed.to_json().unwrap()).unwrap();
        decoded.validate().unwrap();
        assert_eq!(
            decoded.verify_publisher().unwrap().unwrap().release_id,
            verified.release_id
        );
    }

    #[test]
    fn tampering_any_signed_marketplace_field_is_rejected() {
        let (key, profile) = key_and_profile();
        let original = manifest().sign_release(&key, profile, 2, None).unwrap();
        for tampered in [
            { let mut value = original.clone(); value.product = Some("Copied title".into()); value },
            { let mut value = original.clone(); value.cover = Some("data:image/png;base64,BBBB".into()); value },
            { let mut value = original.clone(); value.price_usd_micros = Some(1); value },
            { let mut value = original.clone(); value.entry_path = Some("other".into()); value },
            { let mut value = original.clone(); value.chunk_hashes[0] = crate::hash_to_hex(&crate::sha256(b"evil")); value },
        ] {
            assert!(tampered.validate().is_err());
        }
    }

    #[test]
    fn another_key_cannot_claim_profile_or_replay_release_signature() {
        let (key, profile) = key_and_profile();
        let (other_key, other_profile) = key_and_profile();
        assert!(other_key.sign_release(&manifest(), profile.clone(), 2, None).is_err());

        let signed = manifest().sign_release(&key, profile.clone(), 2, None).unwrap();
        let release = signed.publisher.clone().unwrap();
        let mut forged = manifest();
        forged.product = Some("Forged".into());
        forged.publisher = Some(release);
        assert!(forged.verify_publisher().is_err());

        let mut renamed = signed.clone();
        renamed.publisher.as_mut().unwrap().profile = other_profile;
        assert!(renamed.verify_publisher().is_err());
    }

    #[test]
    fn profile_edits_and_release_id_edits_are_detected() {
        let (key, profile) = key_and_profile();
        let mut renamed = profile.clone();
        renamed.profile.display_name = "Official Studio".into();
        assert!(renamed.verify().is_err());

        let signed = manifest().sign_release(&key, profile, 2, None).unwrap();
        let mut changed_id = signed;
        changed_id.publisher.as_mut().unwrap().release_id = "00".repeat(32);
        assert!(changed_id.verify_publisher().is_err());
    }

    #[test]
    fn unsigned_legacy_manifest_remains_valid() {
        let manifest = manifest();
        manifest.validate().unwrap();
        assert!(manifest.verify_publisher().unwrap().is_none());
    }
}
