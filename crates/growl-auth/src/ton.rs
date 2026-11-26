use base64::{engine::general_purpose, Engine as _};
use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};
use tonlib_core::cell::BagOfCells;
use tonlib_core::wallet::version_helper::VersionHelper;
use tonlib_core::wallet::wallet_version::WalletVersion;

use crate::{AuthError, TonAccount, TonProof};

pub(crate) struct TonAddress {
    pub workchain: i32,
    pub hash: [u8; 32],
}

/// Accept raw (`0:<64 hex>`) and RFC 4648 friendly TON addresses. Friendly
/// addresses are checked for both their tag and CRC16-XMODEM checksum.
pub(crate) fn parse_address(address: &str) -> Result<TonAddress, AuthError> {
    if let Some((workchain, hash)) = address.split_once(':') {
        let workchain = workchain
            .parse::<i32>()
            .map_err(|_| AuthError::InvalidAddress(address.to_owned()))?;
        let decoded = hex::decode(hash).map_err(|_| AuthError::InvalidAddress(address.to_owned()))?;
        let hash: [u8; 32] = decoded
            .try_into()
            .map_err(|_| AuthError::InvalidAddress(address.to_owned()))?;
        return Ok(TonAddress { workchain, hash });
    }

    let bytes = general_purpose::URL_SAFE_NO_PAD
        .decode(address)
        .or_else(|_| general_purpose::URL_SAFE.decode(address))
        .or_else(|_| general_purpose::STANDARD.decode(address))
        .map_err(|_| AuthError::InvalidAddress(address.to_owned()))?;
    if bytes.len() != 36 || !matches!(bytes[0] & 0x7f, 0x11 | 0x51) {
        return Err(AuthError::InvalidAddress(address.to_owned()));
    }
    let checksum = crc16_xmodem(&bytes[..34]);
    if bytes[34..36] != checksum.to_be_bytes() {
        return Err(AuthError::InvalidAddress(address.to_owned()));
    }
    let mut hash = [0_u8; 32];
    hash.copy_from_slice(&bytes[2..34]);
    Ok(TonAddress {
        workchain: (bytes[1] as i8) as i32,
        hash,
    })
}

pub(crate) fn verify_proof(
    account: &TonAccount,
    expected_domain: &str,
    expected_payload: &str,
    proof: &TonProof,
) -> Result<(TonAddress, String), AuthError> {
    let address = parse_address(&account.address)?;
    if proof.domain.value != expected_domain
        || proof.domain.length_bytes as usize != proof.domain.value.as_bytes().len()
        || proof.domain.length_bytes == 0
        || proof.domain.length_bytes > 128
        || proof.payload != expected_payload
    {
        return Err(AuthError::InvalidProof);
    }

    let public_key = trusted_public_key(account, &address)?;
    let key_bytes = hex::decode(&public_key).map_err(|_| AuthError::InvalidProof)?;
    let key_bytes: [u8; 32] = key_bytes.try_into().map_err(|_| AuthError::InvalidProof)?;
    let key = VerifyingKey::from_bytes(&key_bytes).map_err(|_| AuthError::InvalidProof)?;
    let signature_bytes = general_purpose::STANDARD
        .decode(&proof.signature)
        .or_else(|_| general_purpose::URL_SAFE_NO_PAD.decode(&proof.signature))
        .or_else(|_| general_purpose::URL_SAFE.decode(&proof.signature))
        .map_err(|_| AuthError::InvalidProof)?;
    let signature = Signature::from_slice(&signature_bytes).map_err(|_| AuthError::InvalidProof)?;

    // TON Connect ton_proof signing schema (ton-proof-item-v2).
    let mut message = Vec::new();
    message.extend_from_slice(b"ton-proof-item-v2/");
    message.extend_from_slice(&address.workchain.to_be_bytes());
    message.extend_from_slice(&address.hash);
    message.extend_from_slice(&proof.domain.length_bytes.to_le_bytes());
    message.extend_from_slice(proof.domain.value.as_bytes());
    message.extend_from_slice(&proof.timestamp.to_le_bytes());
    message.extend_from_slice(proof.payload.as_bytes());

    let mut signed_bytes = vec![0xff, 0xff];
    signed_bytes.extend_from_slice(b"ton-connect");
    signed_bytes.extend_from_slice(&Sha256::digest(&message));
    key.verify_strict(&Sha256::digest(&signed_bytes), &signature)
        .map_err(|_| AuthError::InvalidSignature)?;
    Ok((address, public_key))
}

/// Bind the proof key and account address to the same, known wallet StateInit.
/// The optional SDK publicKey is only a consistency check, never a trust source.
fn trusted_public_key(account: &TonAccount, address: &TonAddress) -> Result<String, AuthError> {
    let root = BagOfCells::parse_base64(&account.wallet_state_init)
        .map_err(|_| AuthError::InvalidStateInit("invalid BoC"))?
        .single_root()
        .map_err(|_| AuthError::InvalidStateInit("expected one root"))?;
    if root.cell_hash().as_slice() != address.hash {
        return Err(AuthError::InvalidStateInit("address hash mismatch"));
    }

    let mut state = root.parser();
    if state
        .load_bit()
        .map_err(|_| AuthError::InvalidStateInit("missing split_depth"))?
    {
        state
            .load_u8(5)
            .map_err(|_| AuthError::InvalidStateInit("invalid split_depth"))?;
    }
    if state
        .load_bit()
        .map_err(|_| AuthError::InvalidStateInit("missing special"))?
    {
        state
            .load_bit()
            .map_err(|_| AuthError::InvalidStateInit("invalid tick_tock"))?;
        state
            .load_bit()
            .map_err(|_| AuthError::InvalidStateInit("invalid tick_tock"))?;
    }
    let code = state
        .load_maybe_cell_ref()
        .map_err(|_| AuthError::InvalidStateInit("invalid code"))?
        .ok_or(AuthError::InvalidStateInit("missing code"))?;
    let data = state
        .load_maybe_cell_ref()
        .map_err(|_| AuthError::InvalidStateInit("invalid data"))?
        .ok_or(AuthError::InvalidStateInit("missing data"))?;
    state
        .load_maybe_cell_ref()
        .map_err(|_| AuthError::InvalidStateInit("invalid library"))?;
    state
        .ensure_empty()
        .map_err(|_| AuthError::InvalidStateInit("trailing state data"))?;

    let code_hash = code.cell_hash();
    let version = VersionHelper::get_version(&code_hash)
        .map_err(|_| AuthError::InvalidStateInit("unsupported wallet code"))?;
    let mut parser = data.parser();
    let prefix_bits = match version {
        WalletVersion::V1R1
        | WalletVersion::V1R2
        | WalletVersion::V1R3
        | WalletVersion::V2R1
        | WalletVersion::V2R2 => 32,
        WalletVersion::V3R1
        | WalletVersion::V3R2
        | WalletVersion::V4R1
        | WalletVersion::V4R2 => 64,
        WalletVersion::V5R1 => 65,
        _ => return Err(AuthError::InvalidStateInit("unsupported wallet data")),
    };
    parser
        .skip_bits(prefix_bits)
        .map_err(|_| AuthError::InvalidStateInit("truncated wallet data"))?;
    let key = parser
        .load_bytes(32)
        .map_err(|_| AuthError::InvalidStateInit("missing public key"))?;
    let public_key = hex::encode(key);
    if let Some(advertised) = account.public_key.as_deref() {
        if !advertised.eq_ignore_ascii_case(&public_key) {
            return Err(AuthError::InvalidStateInit("public key mismatch"));
        }
    }
    Ok(public_key)
}

fn crc16_xmodem(bytes: &[u8]) -> u16 {
    let mut crc = 0_u16;
    for byte in bytes {
        crc ^= (*byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_raw_and_friendly_addresses() {
        let raw = format!("0:{}", "11".repeat(32));
        assert_eq!(parse_address(&raw).unwrap().workchain, 0);
        let invalid = format!("0:{}", "11".repeat(31));
        assert!(parse_address(&invalid).is_err());
    }

    #[test]
    fn rejects_friendly_address_with_bad_checksum() {
        let mut bytes = vec![0x51, 0];
        bytes.extend_from_slice(&[7; 32]);
        bytes.extend_from_slice(&[0, 0]);
        let address = general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        assert!(parse_address(&address).is_err());
    }
}
