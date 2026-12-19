use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};

use crate::error::VerificationError;

pub const VERIFIER_PROFILE_SCHEMA: &str = "growl.verifier-profile.v1";
pub const VERIFIER_KEY_EVENT_SCHEMA: &str = "growl.verifier-key-event.v1";
const PROFILE_DOMAIN: &[u8] = b"growl.verifier-profile.v1\0";
const KEY_EVENT_DOMAIN: &[u8] = b"growl.verifier-key-event.v1\0";

#[derive(Clone)]
pub struct VerifierIdentity {
    signing_key: SigningKey,
    verifier_id: String,
    genesis_public_key: String,
    key_epoch: u64,
    pseudonym: Option<String>,
}

impl VerifierIdentity {
    pub fn generate(pseudonym: Option<String>) -> Self {
        let signing_key = SigningKey::generate(&mut OsRng);
        let genesis_public_key = hex::encode(signing_key.verifying_key().as_bytes());
        let verifier_id = verifier_id_for_genesis(&genesis_public_key);
        Self {
            signing_key,
            verifier_id,
            genesis_public_key,
            key_epoch: 0,
            pseudonym,
        }
    }

    pub fn from_secret_bytes(
        secret: &[u8; 32],
        verifier_id: String,
        genesis_public_key: String,
        key_epoch: u64,
        pseudonym: Option<String>,
    ) -> Result<Self, VerificationError> {
        let signing_key = SigningKey::from_bytes(secret);
        let identity = Self {
            signing_key,
            verifier_id,
            genesis_public_key,
            key_epoch,
            pseudonym,
        };
        if identity.verifier_id != verifier_id_for_genesis(&identity.genesis_public_key) {
            return Err(invalid("verifier ID does not match the genesis key"));
        }
        Ok(identity)
    }

    pub fn verifier_id(&self) -> &str {
        &self.verifier_id
    }

    pub fn public_key_hex(&self) -> String {
        hex::encode(self.signing_key.verifying_key().as_bytes())
    }

    pub fn genesis_public_key(&self) -> &str {
        &self.genesis_public_key
    }

    pub fn key_epoch(&self) -> u64 {
        self.key_epoch
    }

    pub fn pseudonym(&self) -> Option<&str> {
        self.pseudonym.as_deref()
    }

    pub fn secret_bytes(&self) -> [u8; 32] {
        self.signing_key.to_bytes()
    }

    pub fn profile(&self, created_at_ms: u64) -> Result<VerifierProfile, VerificationError> {
        let mut profile = VerifierProfile {
            schema: VERIFIER_PROFILE_SCHEMA.into(),
            verifier_id: self.verifier_id.clone(),
            pseudonym: self.pseudonym.clone(),
            public_key: self.public_key_hex(),
            genesis_public_key: self.genesis_public_key.clone(),
            key_epoch: self.key_epoch,
            created_at_ms,
            signature: String::new(),
        };
        validate_profile_fields(&profile)?;
        profile.signature = hex::encode(self.sign(&profile_signing_bytes(&profile)?).to_bytes());
        Ok(profile)
    }

    pub fn rotate(&self, created_at_ms: u64) -> Result<(Self, VerifierKeyEvent), VerificationError> {
        let next = Self {
            signing_key: SigningKey::generate(&mut OsRng),
            verifier_id: self.verifier_id.clone(),
            genesis_public_key: self.genesis_public_key.clone(),
            key_epoch: self.key_epoch.checked_add(1).ok_or_else(|| invalid("key epoch overflow"))?,
            pseudonym: self.pseudonym.clone(),
        };
        let mut event = VerifierKeyEvent {
            schema: VERIFIER_KEY_EVENT_SCHEMA.into(),
            verifier_id: self.verifier_id.clone(),
            kind: VerifierKeyEventKind::Rotate,
            key_epoch: next.key_epoch,
            old_public_key: self.public_key_hex(),
            new_public_key: Some(next.public_key_hex()),
            created_at_ms,
            old_signature: String::new(),
            new_signature: None,
        };
        let bytes = event.signing_bytes()?;
        event.old_signature = hex::encode(self.sign(&bytes).to_bytes());
        event.new_signature = Some(hex::encode(next.sign(&bytes).to_bytes()));
        event.verify()?;
        Ok((next, event))
    }

    pub fn revoke(&self, created_at_ms: u64) -> Result<VerifierKeyEvent, VerificationError> {
        let mut event = VerifierKeyEvent {
            schema: VERIFIER_KEY_EVENT_SCHEMA.into(),
            verifier_id: self.verifier_id.clone(),
            kind: VerifierKeyEventKind::Revoke,
            key_epoch: self.key_epoch,
            old_public_key: self.public_key_hex(),
            new_public_key: None,
            created_at_ms,
            old_signature: String::new(),
            new_signature: None,
        };
        event.old_signature = hex::encode(self.sign(&event.signing_bytes()?).to_bytes());
        event.verify()?;
        Ok(event)
    }

    pub fn sign(&self, bytes: &[u8]) -> Signature {
        self.signing_key.sign(bytes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifierProfile {
    pub schema: String,
    pub verifier_id: String,
    pub pseudonym: Option<String>,
    pub public_key: String,
    pub genesis_public_key: String,
    pub key_epoch: u64,
    pub created_at_ms: u64,
    pub signature: String,
}

impl VerifierProfile {
    pub fn verify(&self) -> Result<(), VerificationError> {
        validate_profile_fields(self)?;
        verify_signature(&self.public_key, &profile_signing_bytes(self)?, &self.signature)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum VerifierKeyEventKind {
    Rotate,
    Revoke,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifierKeyEvent {
    pub schema: String,
    pub verifier_id: String,
    pub kind: VerifierKeyEventKind,
    pub key_epoch: u64,
    pub old_public_key: String,
    pub new_public_key: Option<String>,
    pub created_at_ms: u64,
    pub old_signature: String,
    pub new_signature: Option<String>,
}

impl VerifierKeyEvent {
    pub fn verify(&self) -> Result<(), VerificationError> {
        if self.schema != VERIFIER_KEY_EVENT_SCHEMA || self.created_at_ms == 0 {
            return Err(invalid("invalid verifier key event metadata"));
        }
        match self.kind {
            VerifierKeyEventKind::Rotate if self.key_epoch == 0 || self.new_public_key.is_none() => {
                return Err(invalid("invalid rotation event"));
            }
            VerifierKeyEventKind::Revoke if self.new_public_key.is_some() || self.new_signature.is_some() => {
                return Err(invalid("invalid revocation event"));
            }
            _ => {}
        }
        let bytes = self.signing_bytes()?;
        verify_signature(&self.old_public_key, &bytes, &self.old_signature)?;
        if self.kind == VerifierKeyEventKind::Rotate {
            verify_signature(
                self.new_public_key.as_deref().unwrap_or_default(),
                &bytes,
                self.new_signature.as_deref().unwrap_or_default(),
            )?;
        }
        Ok(())
    }

    fn signing_bytes(&self) -> Result<Vec<u8>, VerificationError> {
        let mut unsigned = self.clone();
        unsigned.old_signature.clear();
        unsigned.new_signature = None;
        domain_bytes(KEY_EVENT_DOMAIN, &unsigned)
    }
}

pub fn verifier_id_for_genesis(public_key: &str) -> String {
    format!("growl:verifier:ed25519:{public_key}")
}

fn validate_profile_fields(profile: &VerifierProfile) -> Result<(), VerificationError> {
    if profile.schema != VERIFIER_PROFILE_SCHEMA
        || profile.created_at_ms == 0
        || profile.pseudonym.as_ref().is_some_and(|value| value.len() > 128)
        || profile.verifier_id != verifier_id_for_genesis(&profile.genesis_public_key)
    {
        return Err(invalid("invalid verifier profile"));
    }
    verifying_key(&profile.public_key)?;
    verifying_key(&profile.genesis_public_key)?;
    Ok(())
}

fn profile_signing_bytes(profile: &VerifierProfile) -> Result<Vec<u8>, VerificationError> {
    let mut unsigned = profile.clone();
    unsigned.signature.clear();
    domain_bytes(PROFILE_DOMAIN, &unsigned)
}

pub(crate) fn verifying_key(value: &str) -> Result<VerifyingKey, VerificationError> {
    let bytes: [u8; 32] = hex::decode(value)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| invalid("verifier public key must contain 32 bytes of hex"))?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| invalid("invalid Ed25519 public key"))
}

pub(crate) fn verify_signature(
    public_key: &str,
    bytes: &[u8],
    signature: &str,
) -> Result<(), VerificationError> {
    let signature: [u8; 64] = hex::decode(signature)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| invalid("verifier signature must contain 64 bytes of hex"))?;
    verifying_key(public_key)?
        .verify(bytes, &Signature::from_bytes(&signature))
        .map_err(|_| invalid("invalid verifier signature"))
}

fn domain_bytes<T: Serialize>(domain: &[u8], value: &T) -> Result<Vec<u8>, VerificationError> {
    let mut bytes = Vec::from(domain);
    bytes.extend(serde_json::to_vec(value)?);
    Ok(bytes)
}

fn invalid(message: impl Into<String>) -> VerificationError {
    VerificationError::InvalidVerifier(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifier_is_separate_and_rotation_is_dual_signed() {
        let identity = VerifierIdentity::generate(Some("anonymous-checker".into()));
        assert_ne!(identity.public_key_hex(), identity.verifier_id());
        identity.profile(1).unwrap().verify().unwrap();
        let (next, event) = identity.rotate(2).unwrap();
        event.verify().unwrap();
        assert_eq!(next.verifier_id(), identity.verifier_id());
        assert_eq!(next.key_epoch(), 1);
        assert_ne!(next.public_key_hex(), identity.public_key_hex());

        let mut forged = event.clone();
        forged.new_public_key = Some(VerifierIdentity::generate(None).public_key_hex());
        assert!(forged.verify().is_err());
        let revocation = next.revoke(3).unwrap();
        revocation.verify().unwrap();
    }
}
