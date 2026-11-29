use serde_json::{json, Value};

use crate::{evm, AuthError, EvmContractProof, PreparedEvmAuth};

const ERC1271_MAGIC: [u8; 4] = [0x16, 0x26, 0xba, 0x7e];
const MAX_CONTRACT_SIGNATURE_BYTES: usize = 4096;

/// Verify a smart-account signature independently of the WebView.
///
/// The RPC endpoint must belong to the chain in the SIWE challenge. Both
/// `eth_getCode` and the read-only ERC-1271 `eth_call` are required; no
/// transaction or spending permission is requested.
pub async fn verify_erc1271(
    rpc_url: &str,
    prepared: &PreparedEvmAuth,
) -> Result<EvmContractProof, AuthError> {
    if !(rpc_url.starts_with("https://") || rpc_url.starts_with("http://")) {
        return Err(AuthError::EvmProvider("EVM RPC URL must use HTTP(S)".to_owned()));
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()?;
    let code = rpc(
        &client,
        rpc_url,
        "eth_getCode",
        json!([prepared.address, "latest"]),
    )
    .await?;
    let code = code
        .as_str()
        .ok_or_else(|| AuthError::EvmProvider("eth_getCode returned a non-string".to_owned()))?;
    if matches!(code, "0x" | "0x0" | "0x00") {
        return Err(AuthError::InvalidSignature);
    }

    let signature = decode_signature(&prepared.signature)?;
    let digest = evm::personal_digest(&prepared.message);
    let data = encode_is_valid_signature(&digest, &signature);
    let result = rpc(
        &client,
        rpc_url,
        "eth_call",
        json!([{ "to": prepared.address, "data": format!("0x{}", hex::encode(data)) }, "latest"]),
    )
    .await?;
    let result = result
        .as_str()
        .ok_or_else(|| AuthError::EvmProvider("eth_call returned a non-string".to_owned()))?;
    let result = decode_hex(result)?;
    if !is_erc1271_magic(&result) {
        return Err(AuthError::InvalidSignature);
    }
    Ok(EvmContractProof {
        challenge_id: prepared.challenge_id.clone(),
    })
}

async fn rpc(
    client: &reqwest::Client,
    url: &str,
    method: &str,
    params: Value,
) -> Result<Value, AuthError> {
    let response: Value = client
        .post(url)
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if let Some(error) = response.get("error") {
        return Err(AuthError::EvmProvider(error.to_string()));
    }
    response
        .get("result")
        .cloned()
        .ok_or_else(|| AuthError::EvmProvider(format!("{method} returned no result")))
}

fn decode_signature(value: &str) -> Result<Vec<u8>, AuthError> {
    let bytes = decode_hex(value)?;
    if bytes.is_empty() || bytes.len() > MAX_CONTRACT_SIGNATURE_BYTES {
        return Err(AuthError::InvalidSignature);
    }
    Ok(bytes)
}

fn decode_hex(value: &str) -> Result<Vec<u8>, AuthError> {
    let value = value.strip_prefix("0x").ok_or(AuthError::InvalidSignature)?;
    hex::decode(value).map_err(|_| AuthError::InvalidSignature)
}

fn encode_is_valid_signature(digest: &[u8; 32], signature: &[u8]) -> Vec<u8> {
    let mut data = Vec::with_capacity(4 + 96 + signature.len().next_multiple_of(32));
    data.extend_from_slice(&ERC1271_MAGIC);
    data.extend_from_slice(digest);
    data.extend_from_slice(&[0; 28]);
    data.extend_from_slice(&64_u32.to_be_bytes());
    data.extend_from_slice(&[0; 28]);
    data.extend_from_slice(&(signature.len() as u32).to_be_bytes());
    data.extend_from_slice(signature);
    data.resize(4 + 96 + signature.len().next_multiple_of(32), 0);
    data
}

fn is_erc1271_magic(result: &[u8]) -> bool {
    result.len() == 32 && result[..4] == ERC1271_MAGIC && result[4..].iter().all(|byte| *byte == 0)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    use k256::ecdsa::SigningKey;
    use sha3::{Digest, Keccak256};

    use super::*;
    use crate::AuthStore;

    #[test]
    fn calldata_and_magic_follow_erc1271() {
        let data = encode_is_valid_signature(&[7; 32], &[1, 2, 3]);
        assert_eq!(&data[..4], &ERC1271_MAGIC);
        assert_eq!(data.len(), 4 + 96 + 32);
        assert_eq!(&data[36..64], &[0; 28]);
        assert_eq!(&data[68..96], &[0; 28]);
        let mut offset = [0_u8; 32];
        offset.copy_from_slice(&data[36..68]);
        assert_eq!(u32::from_be_bytes(offset[28..].try_into().unwrap()), 64);
        assert_eq!(u32::from_be_bytes(data[96..100].try_into().unwrap()), 3);
        assert_eq!(&data[100..103], &[1, 2, 3]);
        let mut magic = [0_u8; 32];
        magic[..4].copy_from_slice(&ERC1271_MAGIC);
        assert!(is_erc1271_magic(&magic));
        magic[31] = 1;
        assert!(!is_erc1271_magic(&magic));
        assert!(!is_erc1271_magic(&ERC1271_MAGIC));
    }

    #[tokio::test]
    async fn rpc_proof_unlocks_only_the_prepared_challenge() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut content_length = 0_usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        content_length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; content_length];
                reader.read_exact(&mut body).unwrap();
                let request: Value = serde_json::from_slice(&body).unwrap();
                let result = match request["method"].as_str().unwrap() {
                    "eth_getCode" => "0x6000",
                    "eth_call" => "0x1626ba7e00000000000000000000000000000000000000000000000000000000",
                    method => panic!("unexpected method {method}"),
                };
                let response = json!({ "jsonrpc": "2.0", "id": 1, "result": result }).to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response.len(),
                    response
                )
                .unwrap();
            }
        });

        let store = AuthStore::open_in_memory().unwrap();
        let key = SigningKey::from_bytes((&[31; 32]).into()).unwrap();
        let other = SigningKey::from_bytes((&[32; 32]).into()).unwrap();
        let point = key.verifying_key().to_encoded_point(false);
        let hash = Keccak256::digest(&point.as_bytes()[1..]);
        let address = format!("0x{}", hex::encode(&hash[12..]));
        let challenge = store.create_evm_challenge(&address, 8453).unwrap();
        let message = challenge.message.clone().unwrap();
        let prefix = format!("\x19Ethereum Signed Message:\n{}", message.len());
        let digest = Keccak256::new().chain_update(prefix).chain_update(&message).finalize();
        let (signature, recovery) = other.sign_prehash_recoverable(&digest).unwrap();
        let mut bytes = signature.to_bytes().to_vec();
        bytes.push(recovery.to_byte() + 27);
        let signature = format!("0x{}", hex::encode(bytes));

        let prepared = store
            .prepare_evm_auth(&challenge.id, &message, &signature, None)
            .unwrap();
        assert!(!prepared.is_eoa_valid());
        let proof = verify_erc1271(&url, &prepared).await.unwrap();
        let outcome = store.complete_evm_contract(prepared, proof).unwrap();
        assert_eq!(outcome.profile.wallets[0].address, address);
        assert!(store
            .verify_evm(&challenge.id, &message, &signature, None)
            .is_err());
        server.join().unwrap();
    }
}
