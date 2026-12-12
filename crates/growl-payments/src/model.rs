use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const DEFAULT_QUOTE_TTL_MS: i64 = 15 * 60 * 1000;
pub const BASE_CHAIN_ID: i64 = 8453;
pub const TON_MAINNET_CHAIN_ID: i64 = -239;
pub const BASE_USDC: &str = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913";
pub const TON_USDT_MASTER: &str = "EQCxE6mUtQJKFnGfaROTKOt1lZbDiiX1kCixRv7Nw2Id_sDs";

#[derive(Debug, Error)]
pub enum PaymentError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("purchase not found")]
    NotFound,
    #[error("purchase belongs to another profile")]
    Unauthorized,
    #[error("invalid payment request: {0}")]
    InvalidRequest(String),
    #[error("payment configuration is missing: {0}")]
    NotConfigured(String),
    #[error("quote expired; create a new purchase")]
    QuoteExpired,
    #[error("transaction reference is already attached to another purchase")]
    TransactionAlreadyUsed,
    #[error("invalid transaction: {0}")]
    InvalidTransaction(String),
    #[error("transfer confirmation rejected: {0}")]
    InvalidTransfer(String),
    #[error("receipt verification failed: {0}")]
    Receipt(#[from] growl_econ::EconError),
    #[error("content proof verification failed: {0}")]
    Content(#[from] growl_core::CoreError),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("blockchain provider error: {0}")]
    Provider(String),
    #[error("system clock is before the Unix epoch")]
    InvalidClock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PaymentNetwork {
    Evm,
    Ton,
}

impl PaymentNetwork {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Evm => "evm",
            Self::Ton => "ton",
        }
    }

    pub fn from_str(value: &str) -> Result<Self, PaymentError> {
        match value {
            "evm" => Ok(Self::Evm),
            "ton" => Ok(Self::Ton),
            _ => Err(PaymentError::InvalidRequest(format!("unknown network: {value}"))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentStatus {
    AwaitingPayment,
    Submitted,
    Confirming,
    Confirmed,
    Failed,
    Expired,
}

impl PaymentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AwaitingPayment => "awaiting_payment",
            Self::Submitted => "submitted",
            Self::Confirming => "confirming",
            Self::Confirmed => "confirmed",
            Self::Failed => "failed",
            Self::Expired => "expired",
        }
    }

    pub fn from_str(value: &str) -> Result<Self, PaymentError> {
        match value {
            "awaiting_payment" => Ok(Self::AwaitingPayment),
            "submitted" => Ok(Self::Submitted),
            "confirming" => Ok(Self::Confirming),
            "confirmed" => Ok(Self::Confirmed),
            "failed" => Ok(Self::Failed),
            "expired" => Ok(Self::Expired),
            _ => Err(PaymentError::InvalidRequest(format!("unknown status: {value}"))),
        }
    }

    pub fn is_pending(self) -> bool {
        matches!(self, Self::Submitted | Self::Confirming)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentProduct {
    pub root_hash: String,
    pub title: String,
    pub price_usd_micros: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct License {
    pub id: String,
    pub purchase_id: String,
    pub profile_id: String,
    pub product_id: String,
    pub network: PaymentNetwork,
    pub chain_id: i64,
    pub tx_hash: String,
    pub issued_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Purchase {
    pub id: String,
    pub profile_id: String,
    pub product_id: String,
    pub product_title: String,
    pub network: PaymentNetwork,
    pub chain_id: i64,
    pub asset: String,
    /// Atomic token units. USDC and USDT both use six decimals.
    pub amount: String,
    pub price_usd_micros: u64,
    pub buyer_address: String,
    pub seller_address: String,
    pub payment_contract: String,
    pub token_address: String,
    pub status: PaymentStatus,
    /// EVM transaction hash or hash of the TON Connect external BoC.
    pub submission_ref: Option<String>,
    pub tx_hash: Option<String>,
    pub block_number: Option<u64>,
    pub confirmations: u64,
    pub required_confirmations: u64,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
    pub confirmed_at_ms: Option<i64>,
    pub failure_reason: Option<String>,
    pub license: Option<License>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TonAsset {
    Jetton,
    NativeTon,
}

#[derive(Debug, Clone)]
pub struct PaymentConfig {
    pub evm_rpc_url: String,
    pub evm_payment_contract: Option<String>,
    pub evm_usdc_address: String,
    pub evm_required_confirmations: u64,
    pub ton_api_url: String,
    pub ton_api_key: Option<String>,
    pub ton_payment_contract: Option<String>,
    pub ton_usdt_master: String,
    pub ton_chain_id: i64,
    pub ton_asset: TonAsset,
    pub evm_seller_address: Option<String>,
    pub ton_seller_address: Option<String>,
    pub product_price_usd_micros: u64,
    pub quote_ttl_ms: i64,
}

impl Default for PaymentConfig {
    fn default() -> Self {
        Self {
            evm_rpc_url: "https://mainnet.base.org".to_owned(),
            evm_payment_contract: None,
            evm_usdc_address: BASE_USDC.to_owned(),
            evm_required_confirmations: 5,
            ton_api_url: "https://toncenter.com/api/v2".to_owned(),
            ton_api_key: None,
            ton_payment_contract: None,
            ton_usdt_master: TON_USDT_MASTER.to_owned(),
            ton_chain_id: TON_MAINNET_CHAIN_ID,
            ton_asset: TonAsset::Jetton,
            evm_seller_address: None,
            ton_seller_address: None,
            product_price_usd_micros: 4_990_000,
            quote_ttl_ms: DEFAULT_QUOTE_TTL_MS,
        }
    }
}

impl PaymentConfig {
    pub fn from_env() -> Result<Self, PaymentError> {
        let mut config = Self::default();
        if let Some(value) = env("GROWL_EVM_RPC_URL") { config.evm_rpc_url = value; }
        if let Some(value) = env("GROWL_EVM_PAYMENT_CONTRACT") { config.evm_payment_contract = Some(value); }
        if let Some(value) = env("GROWL_EVM_USDC_ADDRESS") { config.evm_usdc_address = value; }
        if let Some(value) = env("GROWL_TON_API_URL") { config.ton_api_url = value.trim_end_matches('/').to_owned(); }
        if let Some(value) = env("GROWL_TON_API_KEY") { config.ton_api_key = Some(value); }
        if let Some(value) = env("GROWL_TON_PAYMENT_CONTRACT") { config.ton_payment_contract = Some(value); }
        if let Some(value) = env("GROWL_TON_USDT_MASTER") { config.ton_usdt_master = value; }
        if let Some(value) = env("GROWL_TON_CHAIN_ID") {
            let chain_id = value.parse::<i64>().map_err(|_| {
                PaymentError::InvalidRequest("GROWL_TON_CHAIN_ID must be -239 (mainnet) or -3 (testnet)".to_owned())
            })?;
            if !matches!(chain_id, TON_MAINNET_CHAIN_ID | -3) {
                return Err(PaymentError::InvalidRequest("GROWL_TON_CHAIN_ID must be -239 (mainnet) or -3 (testnet)".to_owned()));
            }
            config.ton_chain_id = chain_id;
        }
        if let Some(value) = env("GROWL_TON_ASSET") {
            config.ton_asset = match value.to_ascii_uppercase().as_str() {
                "USDT" | "USDTT" | "JETTON" => TonAsset::Jetton,
                "TON" | "NANOTON" => TonAsset::NativeTon,
                _ => return Err(PaymentError::InvalidRequest("GROWL_TON_ASSET must be TON or USDT/USDTT".to_owned())),
            };
        }
        if let Some(value) = env("GROWL_EVM_SELLER_ADDRESS") { config.evm_seller_address = Some(value); }
        if let Some(value) = env("GROWL_TON_SELLER_ADDRESS") { config.ton_seller_address = Some(value); }
        if let Some(value) = env("GROWL_PRODUCT_PRICE_USD") {
            config.product_price_usd_micros = parse_usd(&value)?;
        }
        if let Some(value) = env("GROWL_EVM_CONFIRMATIONS") {
            config.evm_required_confirmations = value.parse::<u64>().map_err(|_| {
                PaymentError::InvalidRequest("GROWL_EVM_CONFIRMATIONS must be a positive integer".to_owned())
            })?.max(1);
        }
        if config.ton_chain_id == -3
            && config.ton_api_url.starts_with("https://toncenter.com/")
        {
            config.ton_api_url = "https://testnet.toncenter.com/api/v2".to_owned();
        }
        let known_mainnet_rpc = config.ton_api_url.starts_with("https://toncenter.com/");
        let known_testnet_rpc = config.ton_api_url.starts_with("https://testnet.toncenter.com/");
        if (config.ton_chain_id == -3 && known_mainnet_rpc)
            || (config.ton_chain_id == TON_MAINNET_CHAIN_ID && known_testnet_rpc)
        {
            return Err(PaymentError::InvalidRequest("TON RPC and chain ID belong to different networks".to_owned()));
        }
        Ok(config)
    }

    pub fn ton_amount(&self, price_usd_micros: u64) -> Result<u64, PaymentError> {
        match self.ton_asset {
            TonAsset::Jetton => Ok(price_usd_micros),
            TonAsset::NativeTon => price_usd_micros.checked_mul(1000)
                .ok_or_else(|| PaymentError::InvalidRequest("TON amount overflows u64".to_owned())),
        }
    }

    pub fn contract(&self, network: PaymentNetwork) -> Result<String, PaymentError> {
        match network {
            PaymentNetwork::Evm => self.evm_payment_contract.clone(),
            PaymentNetwork::Ton => self.ton_payment_contract.clone(),
        }
        .ok_or_else(|| PaymentError::NotConfigured(format!("{} payment contract", network.as_str())))
    }

    pub fn seller(&self, network: PaymentNetwork) -> Result<String, PaymentError> {
        match network {
            PaymentNetwork::Evm => self.evm_seller_address.clone(),
            PaymentNetwork::Ton => self.ton_seller_address.clone(),
        }
        .ok_or_else(|| PaymentError::NotConfigured(format!("{} seller address", network.as_str())))
    }

    pub fn ready(&self, network: PaymentNetwork) -> bool {
        self.contract(network).is_ok() && self.seller(network).is_ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verification {
    Pending { confirmations: u64 },
    Confirmed { tx_hash: String, block_number: Option<u64>, confirmations: u64 },
    Failed(String),
}

pub fn parse_usd(value: &str) -> Result<u64, PaymentError> {
    let value = value.trim();
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty() || !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit()) || fraction.len() > 6
    {
        return Err(PaymentError::InvalidRequest("USD price must be a non-negative decimal with at most 6 decimals".to_owned()));
    }
    let whole: u64 = whole.parse().map_err(|_| PaymentError::InvalidRequest("USD price is too large".to_owned()))?;
    let fraction_len = fraction.len();
    let fraction: u64 = if fraction.is_empty() { 0 } else { fraction.parse().unwrap_or(0) };
    let scale = 10_u64.pow((6 - fraction_len) as u32);
    whole.checked_mul(1_000_000)
        .and_then(|v| v.checked_add(fraction * scale))
        .filter(|v| *v > 0)
        .ok_or_else(|| PaymentError::InvalidRequest("USD price must be greater than zero".to_owned()))
}

pub fn now_ms() -> Result<i64, PaymentError> {
    let duration = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| PaymentError::InvalidClock)?;
    i64::try_from(duration.as_millis()).map_err(|_| PaymentError::InvalidClock)
}

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exact_stablecoin_prices() {
        assert_eq!(parse_usd("4.99").unwrap(), 4_990_000);
        assert_eq!(parse_usd("0.000001").unwrap(), 1);
        assert_eq!(parse_usd("12").unwrap(), 12_000_000);
        assert!(parse_usd("1.2345678").is_err());
        assert!(parse_usd("0").is_err());
        assert!(parse_usd("-1").is_err());
    }
}
