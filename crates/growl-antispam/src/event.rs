use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

use growl_verification::verifier_id_for_genesis;

pub const ANTISPAM_SCHEMA_VERSION: u32 = 1;
const EVENT_DOMAIN: &[u8] = b"growl.antispam-event.v1\0";
const MAX_FUTURE_SKEW_MS: u64 = 10 * 60 * 1000;

#[derive(Debug, thiserror::Error)]
pub enum AntiSpamError {
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid anti-spam event: {0}")]
    InvalidEvent(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AntiSpamEventType {
    ComplaintSubmitted,
    ComplaintReviewed,
    ComplaintDisputed,
    ProductRelationConfirmed,
    DuplicateObserved,
    RemediationConfirmed,
    CatalogReviewed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReasonCode {
    Spam,
    Duplicate,
    FakeProduct,
    MaliciousContent,
    FakeReviews,
    Impersonation,
    FraudulentMetadata,
    Other,
    LimitExceeded,
    DuplicateContent,
    SuspiciousActivity,
    Remediation,
    CatalogRule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ComplaintStatus {
    New,
    UnderReview,
    Confirmed,
    Rejected,
    Disputed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProductRelation {
    SameProduct,
    Fork,
    Update,
    Reissue,
    Independent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct AntiSpamPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub complaint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ComplaintStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation: Option<ProductRelation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_release_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AntiSpamEventDraft {
    pub event_type: AntiSpamEventType,
    pub subject_id: String,
    pub actor_id: String,
    pub actor_public_key: String,
    pub actor_genesis_public_key: String,
    pub key_epoch: u64,
    pub related_release_id: Option<String>,
    pub reason_code: ReasonCode,
    pub evidence_hash: String,
    pub timestamp_ms: u64,
    pub payload: AntiSpamPayload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AntiSpamEvent {
    pub schema_version: u32,
    pub event_id: String,
    pub event_type: AntiSpamEventType,
    pub subject_id: String,
    pub actor_id: String,
    pub actor_public_key: String,
    pub actor_genesis_public_key: String,
    pub key_epoch: u64,
    pub related_release_id: Option<String>,
    pub reason_code: ReasonCode,
    pub evidence_hash: String,
    pub timestamp_ms: u64,
    pub payload: AntiSpamPayload,
    pub algorithm: String,
    pub signature: String,
}

impl AntiSpamEvent {
    pub fn sign(
        draft: AntiSpamEventDraft,
        signer: impl FnOnce(&[u8]) -> [u8; 64],
    ) -> Result<Self, AntiSpamError> {
        let mut event = Self {
            schema_version: ANTISPAM_SCHEMA_VERSION,
            event_id: String::new(),
            event_type: draft.event_type,
            subject_id: draft.subject_id,
            actor_id: draft.actor_id,
            actor_public_key: draft.actor_public_key,
            actor_genesis_public_key: draft.actor_genesis_public_key,
            key_epoch: draft.key_epoch,
            related_release_id: draft.related_release_id,
            reason_code: draft.reason_code,
            evidence_hash: draft.evidence_hash,
            timestamp_ms: draft.timestamp_ms,
            payload: draft.payload,
            algorithm: "Ed25519".into(),
            signature: String::new(),
        };
        validate_metadata(&event)?;
        event.event_id = hex::encode(growl_core::sha256(&event.signing_bytes()?));
        event.signature = hex::encode(signer(&event.signing_bytes()?));
        event.verify()?;
        Ok(event)
    }

    pub fn verify(&self) -> Result<(), AntiSpamError> {
        validate_metadata(self)?;
        if self.algorithm != "Ed25519" {
            return Err(invalid("unsupported signature algorithm"));
        }
        let expected_id = hex::encode(growl_core::sha256(&self.signing_bytes()?));
        if self.event_id != expected_id {
            return Err(invalid("event ID does not match the signed payload"));
        }
        let public_key = decode_public_key(&self.actor_public_key)?;
        let signature: [u8; 64] = hex::decode(&self.signature)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| invalid("invalid event signature encoding"))?;
        public_key
            .verify(&self.signing_bytes()?, &Signature::from_bytes(&signature))
            .map_err(|_| invalid("invalid event signature"))
    }

    fn signing_bytes(&self) -> Result<Vec<u8>, AntiSpamError> {
        let mut unsigned = self.clone();
        unsigned.event_id.clear();
        unsigned.signature.clear();
        let mut bytes = Vec::from(EVENT_DOMAIN);
        bytes.extend(serde_json::to_vec(&unsigned)?);
        Ok(bytes)
    }
}

fn validate_metadata(event: &AntiSpamEvent) -> Result<(), AntiSpamError> {
    if event.schema_version != ANTISPAM_SCHEMA_VERSION || event.timestamp_ms == 0 {
        return Err(invalid("unsupported schema or missing timestamp"));
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| invalid(error.to_string()))?
        .as_millis() as u64;
    if event.timestamp_ms > now.saturating_add(MAX_FUTURE_SKEW_MS) {
        return Err(invalid("event timestamp is too far in the future"));
    }
    if event.subject_id.is_empty()
        || event.subject_id.len() > 256
        || event.actor_id.len() > 256
        || event.evidence_hash.len() != 64
        || growl_core::hash_from_hex(&event.evidence_hash).is_err()
    {
        return Err(invalid("invalid subject or evidence hash"));
    }
    if let Some(release_id) = &event.related_release_id {
        growl_core::hash_from_hex(release_id).map_err(|_| invalid("invalid related release ID"))?;
    }
    if let Some(original) = &event.payload.original_release_id {
        growl_core::hash_from_hex(original).map_err(|_| invalid("invalid original release ID"))?;
    }
    if event.actor_id.starts_with("growl:verifier:") {
        if event.actor_id != verifier_id_for_genesis(&event.actor_genesis_public_key) {
            return Err(invalid("verifier ID does not match the genesis key"));
        }
        if event.key_epoch == 0 && event.actor_public_key != event.actor_genesis_public_key {
            return Err(invalid("epoch 0 key differs from genesis"));
        }
    } else if event.actor_id.starts_with("growl:ed25519:") {
        let expected = format!("growl:ed25519:{}", event.actor_public_key);
        if event.actor_id != expected || event.actor_public_key != event.actor_genesis_public_key {
            return Err(invalid("publisher actor does not match the signing key"));
        }
    } else {
        return Err(invalid("unsupported actor identity"));
    }
    decode_public_key(&event.actor_public_key)?;
    decode_public_key(&event.actor_genesis_public_key)?;
    if event.payload.text.as_ref().is_some_and(|text| text.len() > 4096)
        || event.payload.complaint_id.as_ref().is_some_and(|id| id.is_empty() || id.len() > 128)
        || event.payload.severity.is_some_and(|severity| severity > 3)
    {
        return Err(invalid("invalid event payload"));
    }
    match event.event_type {
        AntiSpamEventType::ComplaintSubmitted
        | AntiSpamEventType::ComplaintReviewed
        | AntiSpamEventType::ComplaintDisputed
            if event.payload.complaint_id.is_none() || event.payload.status.is_none() =>
        {
            return Err(invalid("complaint event is missing ID or status"));
        }
        AntiSpamEventType::ProductRelationConfirmed
            if event.payload.relation.is_none() || event.payload.original_release_id.is_none() =>
        {
            return Err(invalid("product relation is incomplete"));
        }
        _ => {}
    }
    Ok(())
}

fn decode_public_key(value: &str) -> Result<VerifyingKey, AntiSpamError> {
    let bytes: [u8; 32] = hex::decode(value)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| invalid("public key must contain 32 bytes of hex"))?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| invalid("invalid Ed25519 public key"))
}

fn invalid(message: impl Into<String>) -> AntiSpamError {
    AntiSpamError::InvalidEvent(message.into())
}
