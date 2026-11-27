//! Growl Web3 purchases.
//!
//! A quote is persisted before a wallet transaction is requested. The Rust
//! verifier, not the UI, binds the on-chain payment to the quoted product,
//! buyer, seller, exact amount and expiry. Confirmation and license issuance
//! are committed in one SQLite transaction.

mod evm;
mod model;
mod settlement;
mod store;
mod ton;

pub use model::*;
pub use settlement::{
    encode_evm_settlement_batch, ConfirmationOutcome, SettlementBatch, SettlementItem,
    MAX_SETTLEMENT_BATCH_SIZE,
};
pub use store::PaymentStore;

/// Verify a submitted purchase against its configured blockchain provider.
/// `Pending` is a normal result and is safe to poll again.
pub async fn verify_purchase(
    purchase: &Purchase,
    config: &PaymentConfig,
) -> Result<Verification, PaymentError> {
    match purchase.network {
        PaymentNetwork::Evm => evm::verify(purchase, config).await,
        PaymentNetwork::Ton => ton::verify(purchase, config).await,
    }
}
