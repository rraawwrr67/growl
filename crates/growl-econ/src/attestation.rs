//! Purchase-bound, dual-signed transfer attestations.
//!
//! A regular [`Receipt`](crate::Receipt) proves that a downloader verified a
//! chunk. A monetary settlement additionally needs both parties to agree on
//! the purchase and the seeder's payout account. The seeder signs those fields
//! first, then the downloader countersigns the complete attestation.

use libp2p_identity::{Keypair, PeerId, PublicKey};
use serde::{Deserialize, Serialize};

use crate::{EconError, Receipt};

const SEEDER_DOMAIN: &[u8] = b"GROWL-TRANSFER-SEEDER-v1";
const BUYER_DOMAIN: &[u8] = b"GROWL-TRANSFER-BUYER-v1";

/// A receipt bound to one Web3 purchase and one payout account.
/// Both peer signatures are required before it can enter a settlement batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferAttestation {
    /// Hex-encoded 32-byte on-chain purchase identifier.
    pub purchase_id: String,
    pub receipt: Receipt,
    /// EVM address or raw TON address selected and signed by the seeder.
    pub seeder_account: String,
    /// Protobuf-encoded seeder public key (Ed25519 or secp256k1), hex.
    pub seeder_pubkey: String,
    pub seeder_signature: String,
    /// The downloader's signature over all preceding fields.
    #[serde(default)]
    pub buyer_signature: String,
}

impl TransferAttestation {
    /// Add the seeder's signature after validating the downloader's receipt.
    /// The returned value is not settlement-ready until [`countersign`](Self::countersign).
    pub fn co_sign(
        purchase_id: String,
        receipt: Receipt,
        seeder_account: String,
        seeder: &Keypair,
    ) -> Result<Self, EconError> {
        receipt.verify()?;
        let public = seeder.public();
        if PeerId::from_public_key(&public).to_string() != receipt.seeder_peer {
            return Err(EconError::PeerMismatch);
        }
        if purchase_id.len() != 64 || hex::decode(&purchase_id).is_err() {
            return Err(EconError::InvalidPurchase);
        }
        if seeder_account.trim().is_empty() {
            return Err(EconError::InvalidPayoutAccount);
        }
        let mut value = Self {
            purchase_id: purchase_id.to_ascii_lowercase(),
            receipt,
            seeder_account,
            seeder_pubkey: hex::encode(public.encode_protobuf()),
            seeder_signature: String::new(),
            buyer_signature: String::new(),
        };
        let signature = seeder
            .sign(&value.seeder_signing_bytes())
            .map_err(|error| EconError::Serde(error.to_string()))?;
        value.seeder_signature = hex::encode(signature);
        Ok(value)
    }

    /// Countersign the seeder-bound attestation with the downloader identity.
    pub fn countersign(&mut self, downloader: &Keypair) -> Result<(), EconError> {
        let public = downloader.public();
        if PeerId::from_public_key(&public).to_string() != self.receipt.downloader_peer {
            return Err(EconError::PeerMismatch);
        }
        // Reject a modified receipt or seeder signature before adding the
        // buyer's final approval.
        self.verify_seeder()?;
        let signature = downloader
            .sign(&self.buyer_signing_bytes())
            .map_err(|error| EconError::Serde(error.to_string()))?;
        self.buyer_signature = hex::encode(signature);
        Ok(())
    }

    /// Verify both signatures, both peer bindings and the original receipt.
    pub fn verify(&self) -> Result<(), EconError> {
        self.verify_seeder()?;
        if self.buyer_signature.is_empty() {
            return Err(EconError::MissingBuyerSignature);
        }
        let public = decode_public_key(&self.receipt.downloader_pubkey)?;
        if PeerId::from_public_key(&public).to_string() != self.receipt.downloader_peer {
            return Err(EconError::PeerMismatch);
        }
        let signature = hex::decode(&self.buyer_signature)
            .map_err(|error| EconError::InvalidHex(error.to_string()))?;
        if !public.verify(&self.buyer_signing_bytes(), &signature) {
            return Err(EconError::BadSignature);
        }
        Ok(())
    }

    fn verify_seeder(&self) -> Result<(), EconError> {
        self.receipt.verify()?;
        if self.purchase_id.len() != 64 || hex::decode(&self.purchase_id).is_err() {
            return Err(EconError::InvalidPurchase);
        }
        let public = decode_public_key(&self.seeder_pubkey)?;
        if PeerId::from_public_key(&public).to_string() != self.receipt.seeder_peer {
            return Err(EconError::PeerMismatch);
        }
        let signature = hex::decode(&self.seeder_signature)
            .map_err(|error| EconError::InvalidHex(error.to_string()))?;
        if !public.verify(&self.seeder_signing_bytes(), &signature) {
            return Err(EconError::BadSignature);
        }
        Ok(())
    }

    fn seeder_signing_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(512);
        bytes.extend_from_slice(SEEDER_DOMAIN);
        bytes.extend_from_slice(self.purchase_id.as_bytes());
        bytes.extend_from_slice(self.seeder_account.as_bytes());
        bytes.extend_from_slice(self.seeder_pubkey.as_bytes());
        bytes.extend_from_slice(&(self.receipt.signing_bytes().len() as u64).to_be_bytes());
        bytes.extend_from_slice(&self.receipt.signing_bytes());
        bytes
    }

    fn buyer_signing_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(640);
        bytes.extend_from_slice(BUYER_DOMAIN);
        bytes.extend_from_slice(&self.seeder_signing_bytes());
        bytes.extend_from_slice(self.seeder_signature.as_bytes());
        bytes
    }
}

fn decode_public_key(value: &str) -> Result<PublicKey, EconError> {
    let bytes = hex::decode(value).map_err(|error| EconError::InvalidHex(error.to_string()))?;
    PublicKey::try_decode_protobuf(&bytes).map_err(|error| EconError::Serde(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ReceiptDraft;

    fn receipt(seeder: &Keypair, downloader: &Keypair) -> Receipt {
        Receipt::sign(
            ReceiptDraft {
                root_hash: "ab".repeat(32),
                chunk_index: 3,
                chunk_hash: "cd".repeat(32),
                bytes: 262_144,
                seeder_peer: PeerId::from_public_key(&seeder.public()).to_string(),
                timestamp_ms: 1_700_000_000_000,
            },
            downloader,
        )
        .unwrap()
    }

    #[test]
    fn both_ed25519_parties_sign_purchase_and_payout_account() {
        let seeder = Keypair::generate_ed25519();
        let buyer = Keypair::generate_ed25519();
        let mut attestation = TransferAttestation::co_sign(
            "01".repeat(32),
            receipt(&seeder, &buyer),
            "0x0000000000000000000000000000000000000088".into(),
            &seeder,
        )
        .unwrap();
        assert!(matches!(
            attestation.verify(),
            Err(EconError::MissingBuyerSignature)
        ));
        attestation.countersign(&buyer).unwrap();
        attestation.verify().unwrap();
        attestation.seeder_account = "0x0000000000000000000000000000000000000099".into();
        assert!(matches!(attestation.verify(), Err(EconError::BadSignature)));
    }

    #[test]
    fn secp256k1_identities_are_supported_and_purchase_is_bound() {
        let seeder = Keypair::generate_secp256k1();
        let buyer = Keypair::generate_secp256k1();
        let mut attestation = TransferAttestation::co_sign(
            "02".repeat(32),
            receipt(&seeder, &buyer),
            "0:2222222222222222222222222222222222222222222222222222222222222222".into(),
            &seeder,
        )
        .unwrap();
        attestation.countersign(&buyer).unwrap();
        attestation.verify().unwrap();
        attestation.purchase_id = "03".repeat(32);
        assert!(attestation.verify().is_err());
    }
}
