use base64::{engine::general_purpose, Engine as _};
use num_bigint::BigUint;
use serde_json::Value;
use tonlib_core::cell::BagOfCells;

use crate::model::*;

const TRANSFER_NOTIFICATION_OP: u32 = 0x7362d09c;
const NATIVE_PURCHASE_OP: u32 = 0x47525501;

pub fn normalize_ton_address(address: &str) -> Result<String, PaymentError> {
    if let Some((workchain, hash)) = address.split_once(':') {
        let workchain = workchain.parse::<i32>()
            .map_err(|_| PaymentError::InvalidRequest("invalid TON workchain".to_owned()))?;
        let bytes = hex::decode(hash)
            .map_err(|_| PaymentError::InvalidRequest("invalid TON address hash".to_owned()))?;
        if bytes.len() != 32 {
            return Err(PaymentError::InvalidRequest("TON address hash must contain 32 bytes".to_owned()));
        }
        return Ok(format!("{}:{}", workchain, hex::encode(bytes)));
    }
    let bytes = general_purpose::URL_SAFE_NO_PAD.decode(address)
        .or_else(|_| general_purpose::URL_SAFE.decode(address))
        .or_else(|_| general_purpose::STANDARD.decode(address))
        .map_err(|_| PaymentError::InvalidRequest("invalid TON friendly address".to_owned()))?;
    if bytes.len() != 36 || !matches!(bytes[0] & 0x7f, 0x11 | 0x51) {
        return Err(PaymentError::InvalidRequest("invalid TON friendly address".to_owned()));
    }
    if bytes[34..36] != crc16_xmodem(&bytes[..34]).to_be_bytes() {
        return Err(PaymentError::InvalidRequest("invalid TON address checksum".to_owned()));
    }
    Ok(format!("{}:{}", (bytes[1] as i8) as i32, hex::encode(&bytes[2..34])))
}

pub fn external_message_hash(boc: &str) -> Result<String, PaymentError> {
    let root = BagOfCells::parse_base64(boc)
        .map_err(|_| PaymentError::InvalidRequest("invalid TON Connect BoC".to_owned()))?
        .single_root()
        .map_err(|_| PaymentError::InvalidRequest("TON Connect BoC must contain one root".to_owned()))?;
    Ok(general_purpose::STANDARD.encode(root.cell_hash().as_slice()))
}

pub async fn verify(purchase: &Purchase, config: &PaymentConfig) -> Result<Verification, PaymentError> {
    let external_hash = purchase.submission_ref.as_deref()
        .ok_or_else(|| PaymentError::InvalidRequest("missing TON external message hash".to_owned()))?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()?;
    if purchase.asset == "TON" {
        return verify_native_ton(&client, config, purchase, external_hash).await;
    }
    let buyer_transactions = find_candidate_transactions(
        &client, config, &purchase.buyer_address, external_hash, purchase,
    ).await?;
    for buyer_tx in buyer_transactions {
        let out_messages = buyer_tx.get("out_msgs").and_then(Value::as_array).cloned().unwrap_or_default();
        for wallet_message in out_messages {
            let Some(destination) = wallet_message.get("destination").and_then(Value::as_str) else { continue };
            let Some(created_lt) = wallet_message.get("created_lt").and_then(Value::as_str) else { continue };
            if created_lt == "0" { continue; }
            let Some(sender_jetton_tx) = try_locate(&client, config, &purchase.buyer_address, destination, created_lt).await? else { continue };
            let internal_transfers = sender_jetton_tx.get("out_msgs").and_then(Value::as_array).cloned().unwrap_or_default();
            for transfer in internal_transfers {
                let Some(recipient_jetton) = transfer.get("destination").and_then(Value::as_str) else { continue };
                let Some(created_lt) = transfer.get("created_lt").and_then(Value::as_str) else { continue };
                let transfer_source = transfer.get("source").and_then(Value::as_str).unwrap_or(destination);
                let Some(recipient_jetton_tx) = try_locate(&client, config, transfer_source, recipient_jetton, created_lt).await? else { continue };
                let notifications = recipient_jetton_tx.get("out_msgs").and_then(Value::as_array).cloned().unwrap_or_default();
                for notification in notifications {
                    let Some(contract) = notification.get("destination").and_then(Value::as_str) else { continue };
                    if normalize_ton_address(contract).ok().as_deref() != Some(purchase.payment_contract.as_str()) { continue; }
                    let Some(created_lt) = notification.get("created_lt").and_then(Value::as_str) else { continue; };
                    let source = notification.get("source").and_then(Value::as_str).unwrap_or(recipient_jetton);
                    let Some(payment_tx) = try_locate(&client, config, source, contract, created_lt).await? else { continue };
                    if !transaction_succeeded(&client, config, &payment_tx).await? {
                        return Ok(Verification::Failed("TON payment transaction failed".to_owned()));
                    }
                    return evaluate_payment_transaction(purchase, &payment_tx);
                }
            }
        }
    }
    Ok(Verification::Pending { confirmations: 0 })
}

async fn verify_native_ton(
    client: &reqwest::Client,
    config: &PaymentConfig,
    purchase: &Purchase,
    external_hash: &str,
) -> Result<Verification, PaymentError> {
    let response = get(client, config, "getTransactions", &[
        ("address", &purchase.buyer_address), ("limit", "50"), ("archival", "true"),
    ]).await?;
    let transactions = response.get("result").and_then(Value::as_array)
        .ok_or_else(|| PaymentError::Provider("getTransactions returned no list".to_owned()))?;
    for transaction in transactions {
        let hash = transaction.pointer("/in_msg/hash").and_then(Value::as_str).unwrap_or_default();
        let body_hash = transaction.pointer("/in_msg/body_hash").and_then(Value::as_str).unwrap_or_default();
        if !hashes_equal(hash, external_hash) && !hashes_equal(body_hash, external_hash) {
            continue;
        }
        let Some(messages) = transaction.get("out_msgs").and_then(Value::as_array) else { continue };
        for message in messages {
            let Some(destination) = message.get("destination").and_then(Value::as_str) else { continue };
            if normalize_ton_address(destination).ok().as_deref() != Some(purchase.payment_contract.as_str()) {
                continue;
            }
            let Some(created_lt) = message.get("created_lt").and_then(Value::as_str) else { continue };
            if created_lt == "0" { continue; }
            if !native_purchase_message_matches(purchase, message) { continue; }
            let Some(payment) = try_locate(
                client, config, &purchase.buyer_address, destination, created_lt,
            ).await? else { continue };
            if !transaction_succeeded(client, config, &payment).await? {
                return Ok(Verification::Failed("TON payment transaction failed".to_owned()));
            }
            return evaluate_native_payment_transaction(purchase, &payment);
        }
    }
    Ok(Verification::Pending { confirmations: 0 })
}

fn native_purchase_message_matches(purchase: &Purchase, message: &Value) -> bool {
    let expected_value = BigUint::parse_bytes(purchase.amount.as_bytes(), 10)
        .map(|value| value + BigUint::from(100_000_000_u64));
    if message.get("value").and_then(Value::as_str).and_then(|value| BigUint::parse_bytes(value.as_bytes(), 10))
        != expected_value
    {
        return false;
    }
    let Some(body) = message.pointer("/msg_data/body").and_then(Value::as_str) else { return false };
    native_purchase_body_matches(purchase, body)
}

fn native_purchase_body_matches(purchase: &Purchase, body: &str) -> bool {
    let Ok(root) = BagOfCells::parse_base64(body) else { return false };
    let Ok(root) = root.single_root() else { return false };
    let mut parser = root.parser();
    if parser.load_u32(32).ok() != Some(NATIVE_PURCHASE_OP) || parser.load_u64(64).is_err() {
        return false;
    }
    let Ok(purchase_id) = parser.load_bytes(32) else { return false };
    let Ok(product_id) = parser.load_bytes(32) else { return false };
    let Ok(seller) = parser.load_address() else { return false };
    let Ok(expires) = parser.load_u64(64) else { return false };
    hex::encode(purchase_id) == purchase.id
        && hex::encode(product_id) == purchase.product_id
        && format!("{}:{}", seller.workchain, hex::encode(seller.hash_part.as_slice())) == purchase.seller_address
        && expires == (purchase.expires_at_ms / 1000) as u64
}

async fn find_candidate_transactions(
    client: &reqwest::Client,
    config: &PaymentConfig,
    buyer: &str,
    external_hash: &str,
    purchase: &Purchase,
) -> Result<Vec<Value>, PaymentError> {
    let response = get(client, config, "getTransactions", &[
        ("address", buyer), ("limit", "50"), ("archival", "true"),
    ]).await?;
    if response.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(PaymentError::Provider(response.get("error").and_then(Value::as_str).unwrap_or("getTransactions failed").to_owned()));
    }
    let transactions = response.get("result").and_then(Value::as_array)
        .ok_or_else(|| PaymentError::Provider("getTransactions returned no list".to_owned()))?;
    Ok(transactions.iter().filter(|transaction| {
        let hash = transaction.pointer("/in_msg/hash").and_then(Value::as_str).unwrap_or_default();
        let body_hash = transaction.pointer("/in_msg/body_hash").and_then(Value::as_str).unwrap_or_default();
        hashes_equal(hash, external_hash) || hashes_equal(body_hash, external_hash)
            || transfer_matches_purchase(purchase, transaction)
    }).cloned().collect())
}

fn transfer_matches_purchase(purchase: &Purchase, transaction: &Value) -> bool {
    transaction.get("out_msgs").and_then(Value::as_array)
        .map(|messages| messages.iter().any(|message| {
            message.pointer("/msg_data/body").and_then(Value::as_str)
                .map(|body| transfer_body_matches_purchase(purchase, body))
                .unwrap_or(false)
        }))
        .unwrap_or(false)
}

fn transfer_body_matches_purchase(purchase: &Purchase, body: &str) -> bool {
    let Ok(root) = BagOfCells::parse_base64(body) else { return false };
    let Ok(root) = root.single_root() else { return false };
    let mut parser = root.parser();
    if parser.load_u32(32).ok() != Some(0x0f8a7ea5) { return false; }
    if parser.load_u64(64).is_err() { return false; }
    let Ok(amount) = parser.load_coins() else { return false };
    let Some(expected) = BigUint::parse_bytes(purchase.amount.as_bytes(), 10) else { return false };
    if amount != expected { return false; }
    let Ok(destination) = parser.load_address() else { return false };
    if format!("{}:{}", destination.workchain, hex::encode(destination.hash_part.as_slice())) != purchase.payment_contract {
        return false;
    }
    let Ok(response) = parser.load_address() else { return false };
    if format!("{}:{}", response.workchain, hex::encode(response.hash_part.as_slice())) != purchase.buyer_address {
        return false;
    }
    if parser.load_bit().ok() == Some(true) && parser.next_reference().is_err() { return false; }
    if parser.load_coins().is_err() { return false; }
    let Ok(by_ref) = parser.load_bit() else { return false };
    let payload_cell = if by_ref {
        match parser.next_reference() { Ok(cell) => Some(cell), Err(_) => return false }
    } else {
        None
    };
    let mut payload = match &payload_cell { Some(cell) => cell.parser(), None => parser };
    let Ok(purchase_id) = payload.load_bytes(32) else { return false };
    let Ok(product_id) = payload.load_bytes(32) else { return false };
    let Ok(seller) = payload.load_address() else { return false };
    let Ok(expires) = payload.load_u64(64) else { return false };
    hex::encode(purchase_id) == purchase.id
        && hex::encode(product_id) == purchase.product_id
        && format!("{}:{}", seller.workchain, hex::encode(seller.hash_part.as_slice())) == purchase.seller_address
        && expires == (purchase.expires_at_ms / 1000) as u64
}

async fn try_locate(
    client: &reqwest::Client,
    config: &PaymentConfig,
    source: &str,
    destination: &str,
    created_lt: &str,
) -> Result<Option<Value>, PaymentError> {
    let response = get(client, config, "tryLocateTx", &[
        ("source", source), ("destination", destination), ("created_lt", created_lt),
    ]).await?;
    if response.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(response.get("result").cloned())
    } else {
        // A not-yet-indexed message and a temporarily unavailable lookup are
        // both non-final states. A later polling pass retries the same purchase.
        Ok(None)
    }
}

async fn get(
    client: &reqwest::Client,
    config: &PaymentConfig,
    method: &str,
    query: &[(&str, &str)],
) -> Result<Value, PaymentError> {
    static PUBLIC_REQUESTS: tokio::sync::Mutex<Option<std::time::Instant>> =
        tokio::sync::Mutex::const_new(None);
    let mut request_slot = if config.ton_api_key.is_none() {
        Some(PUBLIC_REQUESTS.lock().await)
    } else {
        None
    };
    let mut attempt = 0_u32;
    loop {
        if let Some(slot) = request_slot.as_mut() {
            if let Some(previous) = **slot {
                let delay = std::time::Duration::from_millis(1_100)
                    .saturating_sub(previous.elapsed());
                if !delay.is_zero() { tokio::time::sleep(delay).await; }
            }
            **slot = Some(std::time::Instant::now());
        }
        let mut request = client
            .get(format!("{}/{}", config.ton_api_url.trim_end_matches('/'), method))
            .query(query);
        if let Some(key) = &config.ton_api_key { request = request.header("X-API-Key", key); }
        match request.send().await {
            Ok(response) => {
                let retryable = matches!(
                    response.status().as_u16(),
                    429 | 500 | 502 | 503 | 504
                );
                if retryable && attempt < 5 {
                    let retry_after = response.headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.parse::<u64>().ok())
                        .unwrap_or(2_u64.saturating_pow(attempt))
                        .max(1);
                    attempt += 1;
                    tracing::warn!(
                        "TON RPC {} returned {}; retrying in {} seconds",
                        method,
                        response.status(),
                        retry_after,
                    );
                    tokio::time::sleep(std::time::Duration::from_secs(retry_after)).await;
                    continue;
                }
                return Ok(response.error_for_status()?.json().await?);
            }
            Err(error) if attempt < 5 && (error.is_timeout() || error.is_request()) => {
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_secs(2_u64.saturating_pow(attempt))).await;
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn tonapi_status_succeeded(status: &Value) -> bool {
    status.get("success").and_then(Value::as_bool) == Some(true)
        && status.pointer("/compute_phase/success").and_then(Value::as_bool) != Some(false)
        && status.pointer("/action_phase/success").and_then(Value::as_bool) != Some(false)
}

async fn transaction_succeeded(
    client: &reqwest::Client,
    config: &PaymentConfig,
    transaction: &Value,
) -> Result<bool, PaymentError> {
    let compute_exit = transaction.pointer("/compute/exit_code").and_then(Value::as_i64);
    let action_success = transaction.pointer("/action/success").and_then(Value::as_bool);
    if compute_exit.is_some() || action_success.is_some() {
        return Ok(compute_exit.unwrap_or(0) == 0 && action_success != Some(false));
    }
    let hash = transaction.pointer("/transaction_id/hash").and_then(Value::as_str)
        .ok_or_else(|| PaymentError::Provider("TON transaction has no hash for status verification".to_owned()))?;
    let base = if config.ton_chain_id == -3 {
        "https://testnet.tonapi.io/v2/blockchain/transactions"
    } else {
        "https://tonapi.io/v2/blockchain/transactions"
    };
    let mut url = reqwest::Url::parse(base)
        .map_err(|error| PaymentError::Provider(error.to_string()))?;
    url.path_segments_mut()
        .map_err(|_| PaymentError::Provider("invalid Tonapi URL".to_owned()))?
        .push(hash);
    let response = client.get(url).send().await?.error_for_status()?;
    let status = response.json::<Value>().await?;
    Ok(tonapi_status_succeeded(&status))
}

fn evaluate_native_payment_transaction(purchase: &Purchase, transaction: &Value) -> Result<Verification, PaymentError> {
    if transaction.pointer("/compute/exit_code").and_then(Value::as_i64).is_some_and(|code| code != 0)
        || transaction.pointer("/action/success").and_then(Value::as_bool) == Some(false)
    {
        return Ok(Verification::Failed("TON payment transaction failed".to_owned()));
    }
    let destination = transaction.pointer("/in_msg/destination").and_then(Value::as_str).unwrap_or_default();
    if normalize_ton_address(destination).ok().as_deref() != Some(purchase.payment_contract.as_str()) {
        return Ok(Verification::Failed("Native TON payment reached a different contract".to_owned()));
    }
    let Some(body) = transaction.pointer("/in_msg/msg_data/body").and_then(Value::as_str) else {
        return Ok(Verification::Failed("Native TON payment has no body".to_owned()));
    };
    if !native_purchase_body_matches(purchase, body) {
        return Ok(Verification::Failed("Native TON payment payload does not match the quote".to_owned()));
    }
    let tx_hash = transaction.pointer("/transaction_id/hash").and_then(Value::as_str)
        .ok_or_else(|| PaymentError::Provider("TON transaction has no hash".to_owned()))?.to_owned();
    Ok(Verification::Confirmed { tx_hash, block_number: None, confirmations: 1 })
}

fn evaluate_payment_transaction(purchase: &Purchase, transaction: &Value) -> Result<Verification, PaymentError> {
    if transaction.pointer("/compute/exit_code").and_then(Value::as_i64).is_some_and(|code| code != 0)
        || transaction.pointer("/action/success").and_then(Value::as_bool) == Some(false)
    {
        return Ok(Verification::Failed("TON payment transaction failed".to_owned()));
    }
    let destination = transaction.pointer("/in_msg/destination").and_then(Value::as_str).unwrap_or_default();
    if normalize_ton_address(destination).ok().as_deref() != Some(purchase.payment_contract.as_str()) {
        return Ok(Verification::Failed("TON notification reached a different contract".to_owned()));
    }
    let body = transaction.pointer("/in_msg/msg_data/body").and_then(Value::as_str)
        .ok_or_else(|| PaymentError::InvalidTransaction("TON payment has no raw message body".to_owned()))?;
    if let Err(error) = validate_notification(purchase, body) {
        return Ok(Verification::Failed(error.to_string()));
    }
    let tx_hash = transaction.pointer("/transaction_id/hash").and_then(Value::as_str)
        .ok_or_else(|| PaymentError::Provider("TON transaction has no hash".to_owned()))?.to_owned();
    Ok(Verification::Confirmed { tx_hash, block_number: None, confirmations: 1 })
}

fn validate_notification(purchase: &Purchase, body: &str) -> Result<(), PaymentError> {
    let root = BagOfCells::parse_base64(body)
        .map_err(|_| PaymentError::InvalidTransaction("invalid transfer notification BoC".to_owned()))?
        .single_root()
        .map_err(|_| PaymentError::InvalidTransaction("notification must have one root".to_owned()))?;
    let mut parser = root.parser();
    let op = parser.load_u32(32).map_err(|_| PaymentError::InvalidTransaction("missing notification op".to_owned()))?;
    if op != TRANSFER_NOTIFICATION_OP {
        return Err(PaymentError::InvalidTransaction("message is not a Jetton transfer notification".to_owned()));
    }
    parser.load_u64(64).map_err(|_| PaymentError::InvalidTransaction("missing query id".to_owned()))?;
    let amount = parser.load_coins().map_err(|_| PaymentError::InvalidTransaction("missing Jetton amount".to_owned()))?;
    let expected = BigUint::parse_bytes(purchase.amount.as_bytes(), 10)
        .ok_or_else(|| PaymentError::InvalidTransaction("invalid quoted amount".to_owned()))?;
    if amount != expected {
        return Err(PaymentError::InvalidTransaction("Jetton amount does not match the quote".to_owned()));
    }
    let sender = parser.load_address().map_err(|_| PaymentError::InvalidTransaction("missing Jetton sender".to_owned()))?;
    if format!("{}:{}", sender.workchain, hex::encode(sender.hash_part.as_slice())) != purchase.buyer_address {
        return Err(PaymentError::InvalidTransaction("Jetton sender is not the linked buyer wallet".to_owned()));
    }
    let by_ref = parser.load_bit().map_err(|_| PaymentError::InvalidTransaction("missing forward payload".to_owned()))?;
    let payload_cell = if by_ref {
        Some(parser.next_reference().map_err(|_| PaymentError::InvalidTransaction("missing payload reference".to_owned()))?)
    } else {
        None
    };
    let mut payload = match &payload_cell {
        Some(cell) => cell.parser(),
        None => parser,
    };
    let purchase_id = payload.load_bytes(32).map_err(|_| PaymentError::InvalidTransaction("missing purchase id".to_owned()))?;
    let product_id = payload.load_bytes(32).map_err(|_| PaymentError::InvalidTransaction("missing product id".to_owned()))?;
    let seller = payload.load_address().map_err(|_| PaymentError::InvalidTransaction("missing seller".to_owned()))?;
    let expires = payload.load_u64(64).map_err(|_| PaymentError::InvalidTransaction("missing quote expiry".to_owned()))?;
    if hex::encode(purchase_id) != purchase.id || hex::encode(product_id) != purchase.product_id {
        return Err(PaymentError::InvalidTransaction("TON payload does not match purchase or product".to_owned()));
    }
    if format!("{}:{}", seller.workchain, hex::encode(seller.hash_part.as_slice())) != purchase.seller_address {
        return Err(PaymentError::InvalidTransaction("TON seller does not match the quote".to_owned()));
    }
    if expires != (purchase.expires_at_ms / 1000) as u64 {
        return Err(PaymentError::InvalidTransaction("TON quote expiry does not match".to_owned()));
    }
    Ok(())
}

fn hashes_equal(left: &str, right: &str) -> bool {
    decode_hash(left).zip(decode_hash(right)).map(|(a, b)| a == b).unwrap_or(false)
}

fn decode_hash(value: &str) -> Option<Vec<u8>> {
    general_purpose::STANDARD.decode(value).ok()
        .or_else(|| general_purpose::URL_SAFE.decode(value).ok())
        .or_else(|| general_purpose::URL_SAFE_NO_PAD.decode(value).ok())
}

fn crc16_xmodem(bytes: &[u8]) -> u16 {
    let mut crc = 0_u16;
    for byte in bytes {
        crc ^= (*byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;
    use tonlib_core::cell::CellBuilder;
    use tonlib_core::TonAddress;
    use super::*;

    #[test]
    fn validates_raw_friendly_and_bad_ton_addresses() {
        let raw = format!("0:{}", "11".repeat(32));
        assert_eq!(normalize_ton_address(&raw).unwrap(), raw);
        let mut bytes = vec![0x51, 0];
        bytes.extend_from_slice(&[7; 32]);
        bytes.extend_from_slice(&[0, 0]);
        let bad = general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        assert!(normalize_ton_address(&bad).is_err());
    }

    #[test]
    fn parses_exact_transfer_notification_payload() {
        let buyer = TonAddress::from_str(&format!("0:{}", "11".repeat(32))).unwrap();
        let seller = TonAddress::from_str(&format!("0:{}", "22".repeat(32))).unwrap();
        let mut forward = CellBuilder::new();
        forward.store_slice(&[1; 32]).unwrap().store_slice(&[2; 32]).unwrap()
            .store_address(&seller).unwrap().store_u64(64, 120).unwrap();
        let mut body = CellBuilder::new();
        body.store_u32(32, TRANSFER_NOTIFICATION_OP).unwrap().store_u64(64, 7).unwrap()
            .store_coins(&BigUint::from(4_990_000_u64)).unwrap().store_address(&buyer).unwrap()
            .store_bit(true).unwrap().store_child(forward.build().unwrap()).unwrap();
        let boc = BagOfCells::from_root(body.build().unwrap()).serialize(true).unwrap();
        let purchase = Purchase {
            id: "01".repeat(32), profile_id: "p".to_owned(), product_id: "02".repeat(32),
            product_title: "Product".to_owned(), network: PaymentNetwork::Ton, chain_id: -239,
            asset: "USDT".to_owned(), amount: "4990000".to_owned(), price_usd_micros: 4_990_000,
            buyer_address: format!("0:{}", "11".repeat(32)), seller_address: format!("0:{}", "22".repeat(32)),
            payment_contract: format!("0:{}", "33".repeat(32)), token_address: TON_USDT_MASTER.to_owned(),
            status: PaymentStatus::Submitted, submission_ref: Some("ref".to_owned()), tx_hash: None,
            block_number: None, confirmations: 0, required_confirmations: 1, created_at_ms: 1,
            expires_at_ms: 120_000, confirmed_at_ms: None, failure_reason: None, license: None,
        };
        validate_notification(&purchase, &general_purpose::STANDARD.encode(boc)).unwrap();

        let payment_contract = TonAddress::from_str(&format!("0:{}", "33".repeat(32))).unwrap();
        let mut forward = CellBuilder::new();
        forward.store_slice(&[1; 32]).unwrap().store_slice(&[2; 32]).unwrap()
            .store_address(&seller).unwrap().store_u64(64, 120).unwrap();
        let mut transfer = CellBuilder::new();
        transfer.store_u32(32, 0x0f8a7ea5).unwrap().store_u64(64, 7).unwrap()
            .store_coins(&BigUint::from(4_990_000_u64)).unwrap()
            .store_address(&payment_contract).unwrap().store_address(&buyer).unwrap()
            .store_bit(false).unwrap().store_coins(&BigUint::from(0_u64)).unwrap()
            .store_bit(true).unwrap().store_child(forward.build().unwrap()).unwrap();
        let transfer_boc = BagOfCells::from_root(transfer.build().unwrap()).serialize(true).unwrap();
        let transaction = serde_json::json!({"out_msgs": [{"msg_data": {"body": general_purpose::STANDARD.encode(transfer_boc)}}]});
        assert!(transfer_matches_purchase(&purchase, &transaction));
        let mut other = purchase.clone();
        other.id = "ff".repeat(32);
        assert!(!transfer_matches_purchase(&other, &transaction));

        let mut native = CellBuilder::new();
        native.store_u32(32, NATIVE_PURCHASE_OP).unwrap().store_u64(64, 7).unwrap()
            .store_slice(&[1; 32]).unwrap().store_slice(&[2; 32]).unwrap()
            .store_address(&seller).unwrap().store_u64(64, 120).unwrap();
        let native_boc = BagOfCells::from_root(native.build().unwrap()).serialize(true).unwrap();
        assert!(native_purchase_body_matches(
            &purchase,
            &general_purpose::STANDARD.encode(native_boc),
        ));
        assert!(!tonapi_status_succeeded(&serde_json::json!({
            "success": false,
            "compute_phase": {"success": false, "exit_code": 404},
        })));
        assert!(tonapi_status_succeeded(&serde_json::json!({
            "success": true,
            "compute_phase": {"success": true, "exit_code": 0},
            "action_phase": {"success": true},
        })));
    }
}
