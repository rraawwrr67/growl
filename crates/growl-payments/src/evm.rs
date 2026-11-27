use serde_json::{json, Value};
use sha3::{Digest, Keccak256};

use crate::model::*;

const PURCHASE_PAID_SIGNATURE: &str = "PurchasePaid(bytes32,bytes32,address,address,uint256,uint64)";

pub fn normalize_address(address: &str) -> Result<String, PaymentError> {
    let address = address.trim();
    if address.len() != 42 || !address.starts_with("0x") || hex::decode(&address[2..]).is_err() {
        return Err(PaymentError::InvalidRequest(format!("invalid EVM address: {address}")));
    }
    Ok(address.to_lowercase())
}

pub async fn verify(purchase: &Purchase, config: &PaymentConfig) -> Result<Verification, PaymentError> {
    let tx_hash = purchase.submission_ref.as_deref()
        .ok_or_else(|| PaymentError::InvalidRequest("missing EVM transaction hash".to_owned()))?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()?;
    let receipt = rpc(&client, &config.evm_rpc_url, "eth_getTransactionReceipt", json!([tx_hash])).await?;
    if receipt.is_null() { return Ok(Verification::Pending { confirmations: 0 }); }
    let latest = rpc(&client, &config.evm_rpc_url, "eth_blockNumber", json!([])).await?;
    let latest = parse_quantity(latest.as_str().ok_or_else(|| PaymentError::Provider("invalid latest block".to_owned()))?)?;
    evaluate_receipt(purchase, &receipt, latest)
}

async fn rpc(client: &reqwest::Client, url: &str, method: &str, params: Value) -> Result<Value, PaymentError> {
    let response: Value = client.post(url)
        .json(&json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params}))
        .send().await?.error_for_status()?.json().await?;
    if let Some(error) = response.get("error") {
        return Err(PaymentError::Provider(error.to_string()));
    }
    response.get("result").cloned()
        .ok_or_else(|| PaymentError::Provider(format!("{method} returned no result")))
}

fn evaluate_receipt(purchase: &Purchase, receipt: &Value, latest_block: u64) -> Result<Verification, PaymentError> {
    if receipt.get("status").and_then(Value::as_str) != Some("0x1") {
        return Ok(Verification::Failed("EVM transaction reverted".to_owned()));
    }
    let from = receipt.get("from").and_then(Value::as_str).unwrap_or_default();
    if !from.eq_ignore_ascii_case(&purchase.buyer_address) {
        return Ok(Verification::Failed("EVM transaction sender is not the linked buyer wallet".to_owned()));
    }
    let block_number = receipt.get("blockNumber").and_then(Value::as_str)
        .map(parse_quantity).transpose()?.unwrap_or(0);
    if block_number == 0 { return Ok(Verification::Pending { confirmations: 0 }); }
    let confirmations = latest_block.saturating_sub(block_number).saturating_add(1);
    validate_payment_log(purchase, receipt)?;
    if confirmations < purchase.required_confirmations {
        return Ok(Verification::Pending { confirmations });
    }
    Ok(Verification::Confirmed {
        tx_hash: purchase.submission_ref.clone().unwrap_or_default(),
        block_number: Some(block_number),
        confirmations,
    })
}

fn validate_payment_log(purchase: &Purchase, receipt: &Value) -> Result<(), PaymentError> {
    let expected_event = format!("0x{}", hex::encode(Keccak256::digest(PURCHASE_PAID_SIGNATURE.as_bytes())));
    let logs = receipt.get("logs").and_then(Value::as_array)
        .ok_or_else(|| PaymentError::InvalidTransaction("receipt has no logs".to_owned()))?;
    for log in logs {
        let address = log.get("address").and_then(Value::as_str).unwrap_or_default();
        if !address.eq_ignore_ascii_case(&purchase.payment_contract) { continue; }
        let topics = log.get("topics").and_then(Value::as_array)
            .ok_or_else(|| PaymentError::InvalidTransaction("payment log has no topics".to_owned()))?;
        if topics.len() != 4 || topics[0].as_str() != Some(expected_event.as_str()) { continue; }
        let purchase_topic = format!("0x{}", purchase.id);
        let product_topic = format!("0x{}", purchase.product_id);
        if topics[1].as_str() != Some(purchase_topic.as_str())
            || topics[2].as_str() != Some(product_topic.as_str())
            || !topic_matches_address(topics[3].as_str().unwrap_or_default(), &purchase.buyer_address)
        {
            return Err(PaymentError::InvalidTransaction("payment event does not match purchase, product or buyer".to_owned()));
        }
        let data = log.get("data").and_then(Value::as_str)
            .and_then(|v| v.strip_prefix("0x"))
            .and_then(|v| hex::decode(v).ok())
            .ok_or_else(|| PaymentError::InvalidTransaction("invalid payment event data".to_owned()))?;
        if data.len() != 96
            || !word_matches_address(&data[0..32], &purchase.seller_address)
            || parse_word(&data[32..64])? != purchase.price_usd_micros as u128
            || parse_word(&data[64..96])? != purchase.expires_at_ms as u128 / 1000
        {
            return Err(PaymentError::InvalidTransaction("payment seller, amount or expiry does not match the quote".to_owned()));
        }
        return Ok(());
    }
    Err(PaymentError::InvalidTransaction("no matching PurchasePaid event in this transaction".to_owned()))
}

fn topic_matches_address(topic: &str, address: &str) -> bool {
    topic.strip_prefix("0x").and_then(|v| hex::decode(v).ok())
        .map(|bytes| word_matches_address(&bytes, address)).unwrap_or(false)
}

fn word_matches_address(word: &[u8], address: &str) -> bool {
    word.len() == 32 && word[..12].iter().all(|b| *b == 0)
        && hex::encode(&word[12..]).eq_ignore_ascii_case(&address[2..])
}

fn parse_word(word: &[u8]) -> Result<u128, PaymentError> {
    if word.len() != 32 || word[..16].iter().any(|b| *b != 0) {
        return Err(PaymentError::InvalidTransaction("numeric event value exceeds u128".to_owned()));
    }
    Ok(word[16..].iter().fold(0_u128, |value, byte| (value << 8) | *byte as u128))
}

fn parse_quantity(value: &str) -> Result<u64, PaymentError> {
    let value = value.strip_prefix("0x")
        .ok_or_else(|| PaymentError::Provider("invalid hex quantity".to_owned()))?;
    u64::from_str_radix(value, 16).map_err(|_| PaymentError::Provider("hex quantity exceeds u64".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn purchase() -> Purchase {
        Purchase {
            id: "01".repeat(32), profile_id: "p".to_owned(), product_id: "02".repeat(32),
            product_title: "Product".to_owned(), network: PaymentNetwork::Evm, chain_id: 8453,
            asset: "USDC".to_owned(), amount: "4990000".to_owned(), price_usd_micros: 4_990_000,
            buyer_address: format!("0x{}", "11".repeat(20)), seller_address: format!("0x{}", "22".repeat(20)),
            payment_contract: format!("0x{}", "33".repeat(20)), token_address: BASE_USDC.to_lowercase(),
            status: PaymentStatus::Submitted, submission_ref: Some(format!("0x{}", "44".repeat(32))),
            tx_hash: None, block_number: None, confirmations: 0, required_confirmations: 5,
            created_at_ms: 1, expires_at_ms: 120_000, confirmed_at_ms: None, failure_reason: None, license: None,
        }
    }

    fn word(value: u128) -> String {
        format!("{:064x}", value)
    }

    fn receipt(p: &Purchase) -> Value {
        let event = format!("0x{}", hex::encode(Keccak256::digest(PURCHASE_PAID_SIGNATURE.as_bytes())));
        json!({
            "status":"0x1", "from":p.buyer_address, "blockNumber":"0x64",
            "logs":[{
                "address":p.payment_contract,
                "topics":[event, format!("0x{}",p.id), format!("0x{}",p.product_id), format!("0x000000000000000000000000{}", &p.buyer_address[2..])],
                "data":format!("0x000000000000000000000000{}{}{}", &p.seller_address[2..], word(p.price_usd_micros as u128), word(120))
            }]
        })
    }

    #[test]
    fn accepts_only_exact_payment_event_and_required_confirmations() {
        let p = purchase();
        let valid = receipt(&p);
        assert_eq!(evaluate_receipt(&p, &valid, 100).unwrap(), Verification::Pending { confirmations: 1 });
        assert!(matches!(evaluate_receipt(&p, &valid, 104).unwrap(), Verification::Confirmed { confirmations: 5, .. }));
        let mut wrong = valid;
        wrong["logs"][0]["data"] = json!(format!("0x000000000000000000000000{}{}{}", &p.seller_address[2..], word(1), word(120)));
        assert!(evaluate_receipt(&p, &wrong, 104).is_err());
    }

    #[test]
    fn rejects_reverted_and_foreign_transactions() {
        let p = purchase();
        let mut value = receipt(&p);
        value["status"] = json!("0x0");
        assert_eq!(evaluate_receipt(&p, &value, 104).unwrap(), Verification::Failed("EVM transaction reverted".to_owned()));
        let mut value = receipt(&p);
        value["from"] = json!(format!("0x{}", "99".repeat(20)));
        assert!(matches!(evaluate_receipt(&p, &value, 104).unwrap(), Verification::Failed(_)));
    }
}
