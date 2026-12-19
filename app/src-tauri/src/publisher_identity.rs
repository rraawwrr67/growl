use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use argon2::Argon2;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use growl_core::{
    Manifest, ProfileDraft, PublisherKeypair, SignedPublisherProfile,
    PUBLISHER_KEY_STORE_SCHEMA,
};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const KDF: &str = "Argon2id-v19";
const CIPHER: &str = "XChaCha20-Poly1305";

pub type SharedPublisherSession = Arc<Mutex<PublisherSession>>;

#[derive(Default)]
pub struct PublisherSession {
    unlocked: Option<UnlockedPublisher>,
}

struct UnlockedPublisher {
    keypair: PublisherKeypair,
    profile: SignedPublisherProfile,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublisherProfileInfo {
    pub publisher_id: String,
    pub public_key: String,
    pub display_name: String,
    pub description: String,
    pub external_links: Vec<String>,
    pub created_at_ms: u64,
}

impl From<&SignedPublisherProfile> for PublisherProfileInfo {
    fn from(profile: &SignedPublisherProfile) -> Self {
        Self {
            publisher_id: profile.profile.publisher_id.clone(),
            public_key: profile.profile.public_key.clone(),
            display_name: profile.profile.display_name.clone(),
            description: profile.profile.description.clone(),
            external_links: profile.profile.external_links.clone(),
            created_at_ms: profile.profile.created_at_ms,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublisherStatus {
    pub configured: bool,
    pub unlocked: bool,
    pub profile: Option<PublisherProfileInfo>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PublisherKeyStore {
    schema: String,
    kdf: String,
    cipher: String,
    salt_hex: String,
    nonce_hex: String,
    ciphertext_hex: String,
    profile: SignedPublisherProfile,
}

pub fn status(data_dir: &Path, session: &SharedPublisherSession) -> Result<PublisherStatus, String> {
    let path = key_store_path(data_dir);
    let container = if path.exists() { Some(load(&path)?) } else { None };
    let unlocked = session.lock().map_err(|error| error.to_string())?.unlocked.is_some();
    Ok(PublisherStatus {
        configured: container.is_some(),
        unlocked,
        profile: container.as_ref().map(|container| PublisherProfileInfo::from(&container.profile)),
    })
}

pub fn create(
    data_dir: &Path,
    session: &SharedPublisherSession,
    display_name: String,
    description: String,
    external_links: Vec<String>,
    password: String,
) -> Result<PublisherStatus, String> {
    let path = key_store_path(data_dir);
    if path.exists() {
        return Err("A publisher identity already exists on this device".into());
    }
    let password = Zeroizing::new(password);
    validate_password(&password)?;
    let keypair = PublisherKeypair::generate();
    let profile = keypair
        .sign_profile(ProfileDraft {
            display_name,
            description,
            external_links,
            created_at_ms: now_ms()?,
        })
        .map_err(|error| error.to_string())?;
    let container = encrypt(&keypair, profile.clone(), &password)?;
    save(&path, &container)?;
    *session.lock().map_err(|error| error.to_string())? = PublisherSession {
        unlocked: Some(UnlockedPublisher { keypair, profile }),
    };
    status(data_dir, session)
}

pub fn unlock(
    data_dir: &Path,
    session: &SharedPublisherSession,
    password: String,
) -> Result<PublisherStatus, String> {
    let container = load(&key_store_path(data_dir))?;
    let keypair = decrypt(&container, &password)?;
    if keypair.publisher_id() != container.profile.profile.publisher_id {
        return Err("Publisher key does not match the stored profile".into());
    }
    *session.lock().map_err(|error| error.to_string())? = PublisherSession {
        unlocked: Some(UnlockedPublisher {
            keypair,
            profile: container.profile,
        }),
    };
    status(data_dir, session)
}

pub fn lock(data_dir: &Path, session: &SharedPublisherSession) -> Result<PublisherStatus, String> {
    session.lock().map_err(|error| error.to_string())?.unlocked = None;
    status(data_dir, session)
}

pub fn signing_identity(
    session: &SharedPublisherSession,
) -> Result<Option<(PublisherKeypair, SignedPublisherProfile)>, String> {
    let session = session.lock().map_err(|error| error.to_string())?;
    Ok(session.unlocked.as_ref().map(|unlocked| {
        (unlocked.keypair.clone(), unlocked.profile.clone())
    }))
}

pub fn sign_release(
    session: &SharedPublisherSession,
    manifest: Manifest,
    previous_release_id: Option<String>,
) -> Result<Manifest, String> {
    let session = session.lock().map_err(|error| error.to_string())?;
    let unlocked = session
        .unlocked
        .as_ref()
        .ok_or("Unlock your publisher identity before publishing")?;
    manifest
        .sign_release(
            &unlocked.keypair,
            unlocked.profile.clone(),
            now_ms()?,
            previous_release_id,
        )
        .map_err(|error| error.to_string())
}

fn encrypt(
    keypair: &PublisherKeypair,
    profile: SignedPublisherProfile,
    password: &str,
) -> Result<PublisherKeyStore, String> {
    let mut salt = [0_u8; 16];
    let mut nonce = [0_u8; 24];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce);
    let key = derive_key(password, &salt)?;
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key.as_slice()));
    let secret = Zeroizing::new(keypair.secret_bytes());
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: secret.as_slice(),
                aad: keypair.publisher_id().as_bytes(),
            },
        )
        .map_err(|_| "Could not encrypt the publisher key".to_owned())?;
    Ok(PublisherKeyStore {
        schema: PUBLISHER_KEY_STORE_SCHEMA.into(),
        kdf: KDF.into(),
        cipher: CIPHER.into(),
        salt_hex: hex::encode(salt),
        nonce_hex: hex::encode(nonce),
        ciphertext_hex: hex::encode(ciphertext),
        profile,
    })
}

fn decrypt(container: &PublisherKeyStore, password: &str) -> Result<PublisherKeypair, String> {
    if container.schema != PUBLISHER_KEY_STORE_SCHEMA
        || container.kdf != KDF
        || container.cipher != CIPHER
    {
        return Err("Unsupported publisher key container".into());
    }
    container.profile.verify().map_err(|error| error.to_string())?;
    let salt = decode_array::<16>(&container.salt_hex, "salt")?;
    let nonce = decode_array::<24>(&container.nonce_hex, "nonce")?;
    let ciphertext = hex::decode(&container.ciphertext_hex)
        .map_err(|_| "Invalid encrypted publisher key".to_owned())?;
    let password = Zeroizing::new(password.to_owned());
    let key = derive_key(&password, &salt)?;
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key.as_slice()));
    let secret = Zeroizing::new(
        cipher
            .decrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &ciphertext,
                    aad: container.profile.profile.publisher_id.as_bytes(),
                },
            )
            .map_err(|_| "Wrong publisher password or a damaged key container".to_owned())?,
    );
    let secret: [u8; 32] = secret
        .as_slice()
        .try_into()
        .map_err(|_| "Invalid decrypted publisher key length".to_owned())?;
    Ok(PublisherKeypair::from_secret_bytes(&secret))
}

fn derive_key(password: &str, salt: &[u8; 16]) -> Result<Zeroizing<[u8; 32]>, String> {
    let mut key = Zeroizing::new([0_u8; 32]);
    Argon2::default()
        .hash_password_into(password.as_bytes(), salt, key.as_mut_slice())
        .map_err(|error| format!("Could not derive publisher encryption key: {error}"))?;
    Ok(key)
}

fn validate_password(password: &str) -> Result<(), String> {
    if !(8..=1024).contains(&password.len()) {
        return Err("Publisher password must contain 8–1024 bytes".into());
    }
    Ok(())
}

fn decode_array<const N: usize>(value: &str, field: &str) -> Result<[u8; N], String> {
    hex::decode(value)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| format!("Invalid publisher key {field}"))
}

fn key_store_path(data_dir: &Path) -> PathBuf {
    data_dir.join("publisher.json")
}

fn load(path: &Path) -> Result<PublisherKeyStore, String> {
    let bytes = fs::read(path).map_err(|error| format!("Could not read publisher identity: {error}"))?;
    let container: PublisherKeyStore = serde_json::from_slice(&bytes)
        .map_err(|error| format!("Invalid publisher identity: {error}"))?;
    if container.schema != PUBLISHER_KEY_STORE_SCHEMA {
        return Err("Unsupported publisher key container".into());
    }
    container.profile.verify().map_err(|error| error.to_string())?;
    Ok(container)
}

fn save(path: &Path, container: &PublisherKeyStore) -> Result<(), String> {
    let parent = path.parent().ok_or("Publisher key path has no parent directory")?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let temporary = parent.join(format!(".publisher-{}.tmp", hex::encode(random_bytes())));
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary).map_err(|error| error.to_string())?;
        file.write_all(&serde_json::to_vec_pretty(container).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        fs::rename(&temporary, path).map_err(|error| error.to_string())?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn random_bytes() -> [u8; 8] {
    let mut bytes = [0_u8; 8];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

fn now_ms() -> Result<u64, String> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> PathBuf {
        let directory = std::env::temp_dir().join(format!("growl-publisher-{}", hex::encode(random_bytes())));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn create_identity(directory: &Path) -> SharedPublisherSession {
        let session = SharedPublisherSession::default();
        create(
            directory,
            &session,
            "Studio".into(),
            "Description".into(),
            vec!["https://studio.example".into()],
            "correct horse".into(),
        )
        .unwrap();
        session
    }

    #[test]
    fn encrypted_identity_unlocks_and_never_stores_plain_secret() {
        let directory = fixture();
        let session = create_identity(&directory);
        let created_status = status(&directory, &session).unwrap();
        assert!(created_status.configured && created_status.unlocked);
        let stored = fs::read_to_string(key_store_path(&directory)).unwrap();
        let container: PublisherKeyStore = serde_json::from_str(&stored).unwrap();
        let secret = decrypt(&container, "correct horse").unwrap().secret_bytes();
        assert!(!stored.contains(&hex::encode(secret)));

        lock(&directory, &session).unwrap();
        assert!(!status(&directory, &session).unwrap().unlocked);
        assert!(unlock(&directory, &session, "wrong password".into()).is_err());
        unlock(&directory, &session, "correct horse".into()).unwrap();
        assert!(status(&directory, &session).unwrap().unlocked);
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn only_an_unlocked_publisher_can_sign_a_release() {
        let directory = fixture();
        let session = create_identity(&directory);
        let manifest = Manifest {
            version: 1,
            name: "game.zip".into(),
            size: 4,
            chunk_size: 4,
            chunk_hashes: vec![growl_core::hash_to_hex(&growl_core::sha256(b"game"))],
            root_hash: growl_core::hash_to_hex(&growl_core::sha256(b"game")),
            algo: "fixed".into(),
            product: Some("Game".into()),
            content_version: Some(1),
            price_usd_micros: Some(499_000),
            cover: None,
            entry_path: Some("start".into()),
            chunk_lengths: vec![],
            product_type: Some("game".into()),
            platforms: vec!["macos".into()],
            publisher: None,
        };
        lock(&directory, &session).unwrap();
        assert!(sign_release(&session, manifest.clone(), None).is_err());
        unlock(&directory, &session, "correct horse".into()).unwrap();
        let signed = sign_release(&session, manifest, None).unwrap();
        let verified = signed.verify_publisher().unwrap().unwrap();
        assert_eq!(verified.display_name, "Studio");
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn modified_ciphertext_cannot_unlock_identity() {
        let directory = fixture();
        create_identity(&directory);
        let path = key_store_path(&directory);
        let mut container = load(&path).unwrap();
        let replacement = if container.ciphertext_hex.starts_with('0') { '1' } else { '0' };
        container.ciphertext_hex.replace_range(0..1, &replacement.to_string());
        assert!(decrypt(&container, "correct horse").is_err());
        fs::remove_dir_all(directory).ok();
    }
}
