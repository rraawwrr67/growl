use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
use sha3::{Digest, Keccak256};
use time::OffsetDateTime;

use crate::{AuthError, EVM_DOMAIN_SUFFIX};

pub(crate) struct SiweMessage<'a> {
    pub address: &'a str,
    pub chain_id: i64,
    pub nonce: &'a str,
    pub issued_at: OffsetDateTime,
    pub expiration: Option<OffsetDateTime>,
}

/// Parse the deliberately small, deterministic EIP-4361 message emitted by
/// Growl. Unknown extensions are rejected instead of being silently ignored.
pub(crate) fn parse_siwe(message: &str) -> Result<SiweMessage<'_>, AuthError> {
    let lines: Vec<&str> = message.split('\n').collect();
    if !(10..=11).contains(&lines.len()) || !lines[0].ends_with(EVM_DOMAIN_SUFFIX) {
        return Err(AuthError::InvalidMessage);
    }
    let domain = lines[0].trim_end_matches(EVM_DOMAIN_SUFFIX);
    if domain.is_empty() || lines[2] != "" || lines[4] != "" {
        return Err(AuthError::InvalidMessage);
    }

    let field = |index: usize, prefix: &str| -> Result<&str, AuthError> {
        lines
            .get(index)
            .and_then(|line| line.strip_prefix(prefix))
            .ok_or(AuthError::InvalidMessage)
    };
    let chain_id = field(7, "Chain ID: ")?
        .parse::<i64>()
        .map_err(|_| AuthError::InvalidMessage)?;
    if chain_id <= 0 || field(6, "Version: ")? != "1" {
        return Err(AuthError::InvalidMessage);
    }
    normalize_address(lines[1])?;
    let issued_at = parse_rfc3339(field(9, "Issued At: ")?)?;
    let expiration = lines
        .get(10)
        .map(|_| field(10, "Expiration Time: "))
        .transpose()?
        .map(parse_rfc3339)
        .transpose()?;

    Ok(SiweMessage {
        address: lines[1],
        chain_id,
        nonce: field(8, "Nonce: ")?,
        issued_at,
        expiration,
    })
}

fn parse_rfc3339(value: &str) -> Result<OffsetDateTime, AuthError> {
    OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
        .map_err(|_| AuthError::InvalidMessage)
}

pub(crate) fn normalize_address(address: &str) -> Result<String, AuthError> {
    let body = address
        .strip_prefix("0x")
        .ok_or_else(|| AuthError::InvalidAddress(address.to_owned()))?;
    if body.len() != 40 || !body.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(AuthError::InvalidAddress(address.to_owned()));
    }
    Ok(format!("0x{}", body.to_ascii_lowercase()))
}

pub(crate) fn personal_digest(message: &str) -> [u8; 32] {
    let prefix = format!("\x19Ethereum Signed Message:\n{}", message.len());
    Keccak256::new()
        .chain_update(prefix.as_bytes())
        .chain_update(message.as_bytes())
        .finalize()
        .into()
}

/// Verify an EIP-191 personal_sign signature and recover its secp256k1 address.
pub(crate) fn recover_address(message: &str, signature: &str) -> Result<String, AuthError> {
    let signature = signature
        .strip_prefix("0x")
        .ok_or(AuthError::InvalidSignature)?;
    let bytes = hex::decode(signature).map_err(|_| AuthError::InvalidSignature)?;
    if bytes.len() != 65 {
        return Err(AuthError::InvalidSignature);
    }
    let recovery = match bytes[64] {
        0 | 27 => 0,
        1 | 28 => 1,
        _ => return Err(AuthError::InvalidSignature),
    };
    let signature = Signature::from_slice(&bytes[..64]).map_err(|_| AuthError::InvalidSignature)?;
    let recovery_id = RecoveryId::from_byte(recovery).ok_or(AuthError::InvalidSignature)?;

    let digest = personal_digest(message);
    let key = VerifyingKey::recover_from_prehash(&digest, &signature, recovery_id)
        .map_err(|_| AuthError::InvalidSignature)?;
    let public_key = key.to_encoded_point(false);
    let hash = Keccak256::digest(&public_key.as_bytes()[1..]);
    Ok(format!("0x{}", hex::encode(&hash[12..])))
}
