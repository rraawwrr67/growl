use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use argon2::Argon2;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use growl_verification::{VerifierIdentity, VerifierKeyEvent, VerifierProfile};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const KEY_STORE_SCHEMA: &str = "growl.verifier-key-store.v1";
const KDF: &str = "Argon2id-v19";
const CIPHER: &str = "XChaCha20-Poly1305";

pub type SharedVerifierSession = Arc<Mutex<VerifierSession>>;

#[derive(Default)]
pub struct VerifierSession {
    unlocked: Option<VerifierIdentity>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifierStatus {
    pub configured: bool,
    pub unlocked: bool,
    pub revoked: bool,
    pub profile: Option<VerifierProfile>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifierKeyStore {
    schema: String,
    kdf: String,
    cipher: String,
    salt_hex: String,
    nonce_hex: String,
    ciphertext_hex: String,
    profile: VerifierProfile,
}

pub fn status(data_dir: &Path, session: &SharedVerifierSession) -> Result<VerifierStatus, String> {
    let path = key_store_path(data_dir);
    let profile = if path.exists() {
        Some(load(&path)?.profile)
    } else {
        None
    };
    Ok(VerifierStatus {
        configured: profile.is_some(),
        unlocked: session.lock().map_err(|error| error.to_string())?.unlocked.is_some(),
        revoked: revocation_path(data_dir).exists(),
        profile,
    })
}

pub fn create(
    data_dir: &Path,
    session: &SharedVerifierSession,
    pseudonym: Option<String>,
    password: String,
) -> Result<VerifierStatus, String> {
    if key_store_path(data_dir).exists() || revocation_path(data_dir).exists() {
        return Err("A verifier identity already exists on this device".into());
    }
    validate_password(&password)?;
    let identity = VerifierIdentity::generate(pseudonym);
    let profile = identity.profile(now_ms()?).map_err(|error| error.to_string())?;
    let container = encrypt(&identity, profile, &password)?;
    save(&key_store_path(data_dir), &container)?;
    *session.lock().map_err(|error| error.to_string())? = VerifierSession {
        unlocked: Some(identity),
    };
    status(data_dir, session)
}

pub fn unlock(
    data_dir: &Path,
    session: &SharedVerifierSession,
    password: String,
) -> Result<VerifierStatus, String> {
    if revocation_path(data_dir).exists() {
        return Err("This verifier identity was revoked and cannot sign new reports".into());
    }
    let container = load(&key_store_path(data_dir))?;
    let identity = decrypt(&container, &password)?;
    *session.lock().map_err(|error| error.to_string())? = VerifierSession {
        unlocked: Some(identity),
    };
    status(data_dir, session)
}

pub fn lock(data_dir: &Path, session: &SharedVerifierSession) -> Result<VerifierStatus, String> {
    session.lock().map_err(|error| error.to_string())?.unlocked = None;
    status(data_dir, session)
}

pub fn rotate(
    data_dir: &Path,
    session: &SharedVerifierSession,
    password: String,
) -> Result<(VerifierStatus, VerifierKeyEvent), String> {
    if revocation_path(data_dir).exists() {
        return Err("A revoked verifier cannot rotate keys".into());
    }
    let container = load(&key_store_path(data_dir))?;
    let current = decrypt(&container, &password)?;
    let (next, event) = current.rotate(now_ms()?).map_err(|error| error.to_string())?;
    let profile = next.profile(now_ms()?).map_err(|error| error.to_string())?;
    let next_container = encrypt(&next, profile, &password)?;
    save(&key_store_path(data_dir), &next_container)?;
    append_event(data_dir, &event)?;
    *session.lock().map_err(|error| error.to_string())? = VerifierSession {
        unlocked: Some(next),
    };
    Ok((status(data_dir, session)?, event))
}

pub fn revoke(
    data_dir: &Path,
    session: &SharedVerifierSession,
    password: String,
) -> Result<(VerifierStatus, VerifierKeyEvent), String> {
    let container = load(&key_store_path(data_dir))?;
    let identity = decrypt(&container, &password)?;
    let event = identity.revoke(now_ms()?).map_err(|error| error.to_string())?;
    write_json_atomic(&revocation_path(data_dir), &event)?;
    append_event(data_dir, &event)?;
    session.lock().map_err(|error| error.to_string())?.unlocked = None;
    Ok((status(data_dir, session)?, event))
}

pub fn unlocked(session: &SharedVerifierSession) -> Result<Option<VerifierIdentity>, String> {
    Ok(session.lock().map_err(|error| error.to_string())?.unlocked.clone())
}

fn encrypt(identity: &VerifierIdentity, profile: VerifierProfile, password: &str) -> Result<VerifierKeyStore, String> {
    let mut salt = [0_u8; 16];
    let mut nonce = [0_u8; 24];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce);
    let key = derive_key(password, &salt)?;
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key.as_slice()));
    let secret = Zeroizing::new(identity.secret_bytes());
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: secret.as_slice(),
                aad: identity.verifier_id().as_bytes(),
            },
        )
        .map_err(|_| "Could not encrypt verifier key".to_owned())?;
    Ok(VerifierKeyStore {
        schema: KEY_STORE_SCHEMA.into(),
        kdf: KDF.into(),
        cipher: CIPHER.into(),
        salt_hex: hex::encode(salt),
        nonce_hex: hex::encode(nonce),
        ciphertext_hex: hex::encode(ciphertext),
        profile,
    })
}

fn decrypt(container: &VerifierKeyStore, password: &str) -> Result<VerifierIdentity, String> {
    container.profile.verify().map_err(|error| error.to_string())?;
    if container.schema != KEY_STORE_SCHEMA || container.kdf != KDF || container.cipher != CIPHER {
        return Err("Unsupported verifier key container".into());
    }
    let salt = decode_array::<16>(&container.salt_hex)?;
    let nonce = decode_array::<24>(&container.nonce_hex)?;
    let ciphertext = hex::decode(&container.ciphertext_hex)
        .map_err(|_| "Invalid encrypted verifier key".to_owned())?;
    let password = Zeroizing::new(password.to_owned());
    let key = derive_key(&password, &salt)?;
    let cipher = XChaCha20Poly1305::new(Key::from_slice(key.as_slice()));
    let secret = Zeroizing::new(
        cipher
            .decrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &ciphertext,
                    aad: container.profile.verifier_id.as_bytes(),
                },
            )
            .map_err(|_| "Wrong verifier password or damaged key container".to_owned())?,
    );
    let secret: [u8; 32] = secret
        .as_slice()
        .try_into()
        .map_err(|_| "Invalid verifier key length".to_owned())?;
    let identity = VerifierIdentity::from_secret_bytes(
        &secret,
        container.profile.verifier_id.clone(),
        container.profile.genesis_public_key.clone(),
        container.profile.key_epoch,
        container.profile.pseudonym.clone(),
    )
    .map_err(|error| error.to_string())?;
    if identity.public_key_hex() != container.profile.public_key {
        return Err("Verifier key does not match the stored profile".into());
    }
    Ok(identity)
}

fn derive_key(password: &str, salt: &[u8; 16]) -> Result<Zeroizing<[u8; 32]>, String> {
    let mut key = Zeroizing::new([0_u8; 32]);
    Argon2::default()
        .hash_password_into(password.as_bytes(), salt, key.as_mut_slice())
        .map_err(|error| format!("Could not derive verifier encryption key: {error}"))?;
    Ok(key)
}

fn validate_password(password: &str) -> Result<(), String> {
    if !(8..=1024).contains(&password.len()) {
        return Err("Verifier password must contain 8–1024 bytes".into());
    }
    Ok(())
}

fn decode_array<const N: usize>(value: &str) -> Result<[u8; N], String> {
    hex::decode(value)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| "Invalid verifier key container".to_owned())
}

fn key_store_path(data_dir: &Path) -> PathBuf {
    data_dir.join("verifier.json")
}

fn revocation_path(data_dir: &Path) -> PathBuf {
    data_dir.join("verifier-revocation.json")
}

fn events_path(data_dir: &Path) -> PathBuf {
    data_dir.join("verifier-events.json")
}

fn load(path: &Path) -> Result<VerifierKeyStore, String> {
    let container: VerifierKeyStore = serde_json::from_slice(
        &fs::read(path).map_err(|error| format!("Could not read verifier identity: {error}"))?,
    )
    .map_err(|error| format!("Invalid verifier identity: {error}"))?;
    container.profile.verify().map_err(|error| error.to_string())?;
    Ok(container)
}

fn save(path: &Path, container: &VerifierKeyStore) -> Result<(), String> {
    write_json_atomic(path, container)
}

fn append_event(data_dir: &Path, event: &VerifierKeyEvent) -> Result<(), String> {
    let path = events_path(data_dir);
    let mut events: Vec<VerifierKeyEvent> = if path.exists() {
        serde_json::from_slice(&fs::read(&path).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?
    } else {
        vec![]
    };
    if !events.iter().any(|current| current == event) {
        events.push(event.clone());
    }
    write_json_atomic(&path, &events)
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let parent = path.parent().ok_or("Verifier key path has no parent directory")?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let temporary = parent.join(format!(".verifier-{}.tmp", hex::encode(random_bytes())));
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary).map_err(|error| error.to_string())?;
        file.write_all(&serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?)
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
        let directory = std::env::temp_dir().join(format!("growl-verifier-{}", hex::encode(random_bytes())));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn encrypted_verifier_rotation_and_revocation_work_without_plaintext_keys() {
        let directory = fixture();
        let session = SharedVerifierSession::default();
        let created = create(
            &directory,
            &session,
            Some("anonymous".into()),
            "correct horse".into(),
        )
        .unwrap();
        let verifier_id = created.profile.unwrap().verifier_id;
        let stored = fs::read_to_string(key_store_path(&directory)).unwrap();
        let identity = unlocked(&session).unwrap().unwrap();
        assert!(!stored.contains(&hex::encode(identity.secret_bytes())));

        lock(&directory, &session).unwrap();
        assert!(unlock(&directory, &session, "wrong password".into()).is_err());
        unlock(&directory, &session, "correct horse".into()).unwrap();
        let (rotated, event) = rotate(&directory, &session, "correct horse".into()).unwrap();
        event.verify().unwrap();
        assert_eq!(rotated.profile.as_ref().unwrap().verifier_id, verifier_id);
        assert_eq!(rotated.profile.as_ref().unwrap().key_epoch, 1);

        let (revoked, event) = revoke(&directory, &session, "correct horse".into()).unwrap();
        event.verify().unwrap();
        assert!(revoked.revoked && !revoked.unlocked);
        assert!(unlock(&directory, &session, "correct horse".into()).is_err());
        fs::remove_dir_all(directory).ok();
    }
}
