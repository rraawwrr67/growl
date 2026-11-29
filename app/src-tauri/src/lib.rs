//! Tauri backend: exposes the Growl P2P engine to the React UI.
//!
//! The app always runs a P2P node in the background: it seeds every
//! published file and serves download requests from the UI.

mod evm_browser;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use growl_auth::{
    AuthChallenge, AuthOutcome, AuthStore, Profile, TonAccount, TonProof, WalletNetwork,
};
use growl_core::Manifest;
use growl_p2p::{Node, NodeEvent, SeederAccounts, Web3Download};
use growl_payments::{
    verify_purchase, PaymentConfig, PaymentNetwork, PaymentProduct, PaymentStore, Purchase,
    Verification,
};
use growl_store::rewards::{LeaderboardEntry, SeederProfile};
use growl_store::{FileRole, Store};

/// Shared application state.
struct AppState {
    store: growl_p2p::node::SharedStore,
    auth: Mutex<AuthStore>,
    auth_evm_rpc_urls: HashMap<i64, String>,
    payments: growl_p2p::SharedPaymentStore,
    payment_config: PaymentConfig,
    node: tokio::sync::Mutex<Option<Node>>,
    data_dir: PathBuf,
}

/// File info as shown in the UI.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FileInfo {
    root_hash: String,
    name: String,
    size: u64,
    role: String,
    chunks_have: u64,
    chunks_total: u64,
}

/// Progress payload for the `growl://progress` event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressEvent {
    root_hash: String,
    chunks_have: u64,
    chunks_total: u64,
}

fn file_info(store: &Store, entry: &growl_store::FileEntry) -> FileInfo {
    let (have, total) = store.progress(&entry.root_hash).unwrap_or((0, 0));
    FileInfo {
        root_hash: entry.root_hash.clone(),
        name: entry.name.clone(),
        size: entry.size,
        role: entry.role.as_str().to_string(),
        chunks_have: have,
        chunks_total: total,
    }
}

#[tauri::command]
fn list_files(state: State<AppState>) -> Result<Vec<FileInfo>, String> {
    let store = state.store.lock().map_err(|e| e.to_string())?;
    let entries = store.list_files().map_err(|e| e.to_string())?;
    Ok(entries.iter().map(|e| file_info(&store, e)).collect())
}

#[tauri::command]
async fn publish_file(state: State<'_, AppState>, path: String) -> Result<FileInfo, String> {
    let path = PathBuf::from(&path);
    let manifest = Manifest::from_file(&path).map_err(|e| e.to_string())?;
    let manifests_dir = state.data_dir.join("manifests");
    manifest.save_to(&manifests_dir).map_err(|e| e.to_string())?;

    let info = {
        let store = state.store.lock().map_err(|e| e.to_string())?;
        store
            .upsert_file(&manifest, FileRole::Seeding, &path)
            .map_err(|e| e.to_string())?;
        let entry = store.get_file(&manifest.root_hash).map_err(|e| e.to_string())?;
        file_info(&store, &entry)
    };

    // Announce the new content in the DHT.
    if let Some(node) = state.node.lock().await.as_ref() {
        node.start_providing(&manifest.root_hash).await;
    }

    Ok(info)
}

#[tauri::command]
async fn get_peers(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    let node = state.node.lock().await;
    match node.as_ref() {
        Some(n) => Ok(n.connected_peers().await.iter().map(|p| p.to_string()).collect()),
        None => Ok(vec![]),
    }
}

#[tauri::command]
async fn get_peer_id(state: State<'_, AppState>) -> Result<Option<String>, String> {
    let node = state.node.lock().await;
    Ok(node.as_ref().map(|n| n.peer_id.to_string()))
}

/// Completion payload for the `growl://download-complete` event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CompletionEvent {
    path: String,
    bytes_reused: u64,
    bytes_fetched: u64,
    web3_confirmations: u64,
    web3_confirmation_failures: u64,
}

#[tauri::command]
async fn download_file(
    app: AppHandle,
    state: State<'_, AppState>,
    root_hash: String,
) -> Result<(), String> {
    let node = {
        let node = state.node.lock().await;
        node.clone().ok_or("node not running")?
    };
    spawn_download(app, node, state.store.clone(), state.data_dir.clone(), root_hash, None)
}

#[tauri::command]
async fn download_purchased_file(
    app: AppHandle,
    state: State<'_, AppState>,
    token: String,
    root_hash: String,
    purchase_id: String,
) -> Result<(), String> {
    let profile = authenticated_profile(&state, &token)?;
    let context = {
        let payments = state.payments.lock().map_err(|e| e.to_string())?;
        let purchase = payments.get_purchase(&purchase_id, &profile.id).map_err(|e| e.to_string())?;
        if purchase.status != growl_payments::PaymentStatus::Confirmed {
            return Err("purchase is not confirmed".into());
        }
        if purchase.product_id != root_hash {
            return Err("purchase belongs to another product".into());
        }
        Web3Download {
            payments: state.payments.clone(),
            profile_id: profile.id,
            purchase_id: purchase.id,
            network: purchase.network,
        }
    };
    let node = {
        let node = state.node.lock().await;
        node.clone().ok_or("node not running")?
    };
    spawn_download(
        app,
        node,
        state.store.clone(),
        state.data_dir.clone(),
        root_hash,
        Some(context),
    )
}

fn spawn_download(
    app: AppHandle,
    node: Node,
    store: growl_p2p::node::SharedStore,
    data_dir: PathBuf,
    root_hash: String,
    web3: Option<Web3Download>,
) -> Result<(), String> {
    let downloads_dir = data_dir.join("downloads");
    std::fs::create_dir_all(&downloads_dir).map_err(|e| e.to_string())?;

    tauri::async_runtime::spawn(async move {
        let output = downloads_dir.join(format!("{}.bin", &root_hash[..16.min(root_hash.len())]));
        let app_progress = app.clone();
        let root = root_hash.clone();
        let result = growl_p2p::download_file_with_web3(
            &node,
            &store,
            &root_hash,
            &output,
            web3,
            move |p| {
                let _ = app_progress.emit(
                    "growl://progress",
                    ProgressEvent {
                        root_hash: root.clone(),
                        chunks_have: p.chunks_have,
                        chunks_total: p.chunks_total,
                    },
                );
            },
        )
        .await;

        match &result {
            Ok(summary) => {
                let _ = app.emit(
                    "growl://download-complete",
                    CompletionEvent {
                        path: summary.path.to_string_lossy().to_string(),
                        bytes_reused: summary.bytes_reused,
                        bytes_fetched: summary.bytes_fetched,
                        web3_confirmations: summary.web3_confirmations,
                        web3_confirmation_failures: summary.web3_confirmation_failures,
                    },
                );
            }
            Err(e) => {
                let _ = app.emit("growl://download-error", e.to_string());
            }
        }
    });

    Ok(())
}

#[tauri::command]
fn get_balances(state: State<AppState>) -> Result<Vec<(String, i64)>, String> {
    let store = state.store.lock().map_err(|e| e.to_string())?;
    store.all_balances().map_err(|e| e.to_string())
}

#[tauri::command]
async fn faucet(state: State<'_, AppState>) -> Result<i64, String> {
    let peer = {
        let node = state.node.lock().await;
        node.as_ref().map(|n| n.peer_id.to_string()).ok_or("node not running")?
    };
    let store = state.store.lock().map_err(|e| e.to_string())?;
    store.credit(&peer, 1000).map_err(|e| e.to_string())?;
    store.balance(&peer).map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_seeder_profile(state: State<'_, AppState>) -> Result<SeederProfile, String> {
    let peer = {
        let node = state.node.lock().await;
        node.as_ref()
            .map(|n| n.peer_id.to_string())
            .ok_or("node not running")?
    };
    let store = state.store.lock().map_err(|e| e.to_string())?;
    store.seeder_profile(&peer).map_err(|e| e.to_string())
}

#[tauri::command]
fn get_leaderboard(
    state: State<AppState>,
    limit: Option<u32>,
) -> Result<Vec<LeaderboardEntry>, String> {
    let store = state.store.lock().map_err(|e| e.to_string())?;
    store
        .leaderboard(limit.unwrap_or(50))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_receipt_count(state: State<AppState>, root_hash: String) -> Result<usize, String> {
    let store = state.store.lock().map_err(|e| e.to_string())?;
    Ok(store.receipts_for(&root_hash).map_err(|e| e.to_string())?.len())
}

const SESSION_KEYRING_SERVICE: &str = "com.growl.app";
const SESSION_KEYRING_ACCOUNT: &str = "web3-session-v1";

fn session_entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(SESSION_KEYRING_SERVICE, SESSION_KEYRING_ACCOUNT)
        .map_err(|error| format!("system credential store is unavailable: {error}"))
}

fn persist_session(state: &AppState, token: &str) -> Result<(), String> {
    let result = (|| {
        let previous = stored_session_token()?;
        session_entry()?
            .set_password(token)
            .map_err(|error| format!("could not save the session in the system credential store: {error}"))?;
        if let Some(previous) = previous.filter(|previous| previous != token) {
            let auth = state.auth.lock().map_err(|e| e.to_string())?;
            auth.logout(&previous).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    if result.is_err() {
        if let Ok(auth) = state.auth.lock() {
            let _ = auth.logout(token);
        }
    }
    result
}

fn stored_session_token() -> Result<Option<String>, String> {
    match session_entry()?.get_password() {
        Ok(token) => Ok(Some(token)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(format!("could not read the saved session: {error}")),
    }
}

fn clear_stored_session() -> Result<(), String> {
    match session_entry()?.delete_password() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(format!("could not remove the saved session: {error}")),
    }
}

#[tauri::command]
fn create_evm_challenge(
    state: State<AppState>,
    address: String,
    chain_id: i64,
) -> Result<AuthChallenge, String> {
    let auth = state.auth.lock().map_err(|e| e.to_string())?;
    auth.create_evm_challenge(&address, chain_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn create_ton_challenge(state: State<AppState>) -> Result<AuthChallenge, String> {
    let auth = state.auth.lock().map_err(|e| e.to_string())?;
    auth.create_ton_challenge().map_err(|e| e.to_string())
}

fn seeder_accounts(profile: &Profile) -> SeederAccounts {
    let mut accounts = SeederAccounts::default();
    for wallet in &profile.wallets {
        match wallet.network {
            WalletNetwork::Evm if wallet.chain_id == 8453 => {
                accounts.evm = Some(wallet.address.clone());
            }
            WalletNetwork::Ton if wallet.chain_id == -239 => {
                accounts.ton = Some(wallet.address.clone());
            }
            _ => {}
        }
    }
    accounts
}

async fn sync_seeder_accounts(state: &State<'_, AppState>, accounts: SeederAccounts) {
    let node = state.node.lock().await;
    if let Some(node) = node.as_ref() {
        node.set_seeder_accounts(accounts);
    }
}

async fn authenticate_evm(
    app: &AppHandle,
    challenge_id: String,
    message: String,
    signature: String,
    token: Option<String>,
) -> Result<AuthOutcome, String> {
    let state = app.state::<AppState>();
    let prepared = {
        let auth = state.auth.lock().map_err(|e| e.to_string())?;
        auth.prepare_evm_auth(&challenge_id, &message, &signature, token.as_deref())
            .map_err(|e| e.to_string())?
    };
    let outcome = if prepared.is_eoa_valid() {
        let auth = state.auth.lock().map_err(|e| e.to_string())?;
        auth.complete_evm(prepared).map_err(|e| e.to_string())?
    } else {
        let chain_id = prepared.chain_id();
        let rpc_url = state.auth_evm_rpc_urls.get(&chain_id).cloned()
            .ok_or_else(|| growl_auth::AuthError::ContractVerificationUnavailable(chain_id).to_string())?;
        let contract_proof = growl_auth::verify_erc1271(&rpc_url, &prepared).await
            .map_err(|e| e.to_string())?;
        let auth = state.auth.lock().map_err(|e| e.to_string())?;
        auth.complete_evm_contract(prepared, contract_proof).map_err(|e| e.to_string())?
    };
    persist_session(&state, &outcome.token)?;
    sync_seeder_accounts(&state, seeder_accounts(&outcome.profile)).await;
    Ok(outcome)
}

#[tauri::command]
async fn verify_evm(
    app: AppHandle,
    challenge_id: String,
    message: String,
    signature: String,
    token: Option<String>,
) -> Result<AuthOutcome, String> {
    authenticate_evm(&app, challenge_id, message, signature, token).await
}

#[tauri::command]
async fn connect_evm_browser(
    app: AppHandle,
    token: Option<String>,
) -> Result<AuthOutcome, String> {
    evm_browser::connect(app, token).await
}

#[tauri::command]
async fn verify_ton(
    state: State<'_, AppState>,
    challenge_id: String,
    account: TonAccount,
    proof: TonProof,
    token: Option<String>,
) -> Result<AuthOutcome, String> {
    let outcome = {
        let auth = state.auth.lock().map_err(|e| e.to_string())?;
        auth.verify_ton(&challenge_id, &account, &proof, token.as_deref())
            .map_err(|e| e.to_string())?
    };
    persist_session(&state, &outcome.token)?;
    sync_seeder_accounts(&state, seeder_accounts(&outcome.profile)).await;
    Ok(outcome)
}

#[tauri::command]
async fn resume_stored_session(
    state: State<'_, AppState>,
) -> Result<Option<AuthOutcome>, String> {
    let Some(token) = stored_session_token()? else {
        return Ok(None);
    };
    let outcome = {
        let auth = state.auth.lock().map_err(|e| e.to_string())?;
        match auth.resume_auth_session(&token) {
            Ok(outcome) => Some(outcome),
            Err(growl_auth::AuthError::InvalidSession) => None,
            Err(error) => return Err(error.to_string()),
        }
    };
    if let Some(outcome) = &outcome {
        sync_seeder_accounts(&state, seeder_accounts(&outcome.profile)).await;
    } else {
        clear_stored_session()?;
    }
    Ok(outcome)
}

#[tauri::command]
async fn logout(state: State<'_, AppState>, token: String) -> Result<(), String> {
    {
        let auth = state.auth.lock().map_err(|e| e.to_string())?;
        auth.logout(&token).map_err(|e| e.to_string())?;
    }
    clear_stored_session()?;
    sync_seeder_accounts(&state, SeederAccounts::default()).await;
    Ok(())
}

#[tauri::command]
fn save_profile_settings(
    state: State<AppState>,
    token: String,
    settings: serde_json::Value,
) -> Result<Profile, String> {
    let auth = state.auth.lock().map_err(|e| e.to_string())?;
    auth.save_settings(&token, settings).map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PaymentCatalog {
    products: Vec<PaymentProduct>,
    evm_enabled: bool,
    ton_enabled: bool,
}

fn authenticated_profile(state: &AppState, token: &str) -> Result<Profile, String> {
    let auth = state.auth.lock().map_err(|e| e.to_string())?;
    auth.resume_session(token).map_err(|e| e.to_string())
}

#[tauri::command]
fn payment_catalog(state: State<AppState>, token: String) -> Result<PaymentCatalog, String> {
    authenticated_profile(&state, &token)?;
    let files = {
        let store = state.store.lock().map_err(|e| e.to_string())?;
        store.list_files().map_err(|e| e.to_string())?
    };
    Ok(PaymentCatalog {
        products: files.into_iter().map(|file| PaymentProduct {
            root_hash: file.root_hash,
            title: file.name,
            price_usd_micros: state.payment_config.product_price_usd_micros,
        }).collect(),
        evm_enabled: state.payment_config.ready(PaymentNetwork::Evm),
        ton_enabled: state.payment_config.ready(PaymentNetwork::Ton),
    })
}

#[tauri::command]
fn create_payment(
    state: State<AppState>,
    token: String,
    root_hash: String,
    network: PaymentNetwork,
    buyer_address: String,
) -> Result<Purchase, String> {
    let profile = authenticated_profile(&state, &token)?;
    let product = {
        let store = state.store.lock().map_err(|e| e.to_string())?;
        let file = store.get_file(&root_hash).map_err(|e| e.to_string())?;
        PaymentProduct {
            root_hash: file.root_hash,
            title: file.name,
            price_usd_micros: state.payment_config.product_price_usd_micros,
        }
    };
    let payments = state.payments.lock().map_err(|e| e.to_string())?;
    let purchase = payments.create_purchase(
        &profile, &product, network, &buyer_address, &state.payment_config,
    ).map_err(|e| e.to_string())?;
    let downloader_peer = growl_p2p::peer_id_at(&state.data_dir.join("identity.key"))
        .map_err(|e| e.to_string())?;
    payments.bind_purchase_peer(&purchase.id, &profile.id, &downloader_peer)
        .map_err(|e| e.to_string())?;
    Ok(purchase)
}

#[tauri::command]
fn list_web3_purchases(state: State<AppState>, token: String) -> Result<Vec<Purchase>, String> {
    let profile = authenticated_profile(&state, &token)?;
    let payments = state.payments.lock().map_err(|e| e.to_string())?;
    payments.list_purchases(&profile.id).map_err(|e| e.to_string())
}

#[tauri::command]
async fn submit_payment(
    state: State<'_, AppState>,
    token: String,
    purchase_id: String,
    transaction: String,
) -> Result<Purchase, String> {
    let profile = authenticated_profile(&state, &token)?;
    let purchase = {
        let payments = state.payments.lock().map_err(|e| e.to_string())?;
        payments.record_submission(&purchase_id, &profile.id, &transaction).map_err(|e| e.to_string())?
    };
    verify_and_store(&state, purchase, &profile.id).await
}

#[tauri::command]
async fn refresh_payment(
    state: State<'_, AppState>,
    token: String,
    purchase_id: String,
) -> Result<Purchase, String> {
    let profile = authenticated_profile(&state, &token)?;
    let purchase = {
        let payments = state.payments.lock().map_err(|e| e.to_string())?;
        payments.get_purchase(&purchase_id, &profile.id).map_err(|e| e.to_string())?
    };
    if !purchase.status.is_pending() { return Ok(purchase); }
    verify_and_store(&state, purchase, &profile.id).await
}

async fn verify_and_store(
    state: &State<'_, AppState>,
    purchase: Purchase,
    profile_id: &str,
) -> Result<Purchase, String> {
    let verification = match verify_purchase(&purchase, &state.payment_config).await {
        Ok(result) => result,
        Err(growl_payments::PaymentError::InvalidTransaction(reason)) => Verification::Failed(reason),
        Err(error) => return Err(error.to_string()),
    };
    let payments = state.payments.lock().map_err(|e| e.to_string())?;
    payments.apply_verification(&purchase.id, profile_id, verification).map_err(|e| e.to_string())
}

fn configured_peers(name: &str) -> Vec<String> {
    std::env::var(name)
        .ok()
        .into_iter()
        .flat_map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect()
}

pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .expect("app data dir")
                .join("node");
            std::fs::create_dir_all(&data_dir).expect("create data dir");

            let store = Store::open(&data_dir.join("state.db")).expect("open store");
            let store: growl_p2p::node::SharedStore = Arc::new(Mutex::new(store));
            let auth = AuthStore::open(&data_dir.join("auth.db")).expect("open auth store");
            let domain = std::env::var("GROWL_AUTH_DOMAIN").unwrap_or_else(|_| "growl.app".to_owned());
            let uri = std::env::var("GROWL_AUTH_URI").unwrap_or_else(|_| "https://growl.app".to_owned());
            assert!(!domain.trim().is_empty() && !domain.chars().any(char::is_whitespace), "invalid GROWL_AUTH_DOMAIN");
            assert!(uri.starts_with("https://") || uri.starts_with("http://"), "GROWL_AUTH_URI must use HTTP(S)");
            let auth = auth.with_origin(domain, uri);
            let payments = Arc::new(Mutex::new(
                PaymentStore::open(&data_dir.join("payments.db")).expect("open payment store"),
            ));
            let payment_config = PaymentConfig::from_env().expect("valid payment configuration");
            let mut auth_evm_rpc_urls = HashMap::from([(8453, payment_config.evm_rpc_url.clone())]);
            if let Ok(value) = std::env::var("GROWL_AUTH_EVM_RPCS") {
                let configured: HashMap<i64, String> = serde_json::from_str(&value)
                    .expect("GROWL_AUTH_EVM_RPCS must be a JSON object of chain ID to RPC URL");
                for (chain_id, rpc_url) in configured {
                    assert!(rpc_url.starts_with("https://") || rpc_url.starts_with("http://"), "EVM auth RPC URLs must use HTTP(S)");
                    auth_evm_rpc_urls.insert(chain_id, rpc_url);
                }
            }

            let node = tauri::async_runtime::block_on(Node::start(
                store.clone(),
                growl_p2p::NodeConfig {
                    port: 0,
                    bootstrap: configured_peers("GROWL_BOOTSTRAP"),
                    relays: configured_peers("GROWL_RELAYS"),
                    indexers: configured_peers("GROWL_INDEXERS"),
                    mdns: true,
                    identity_path: Some(data_dir.join("identity.key")),
                    peer_cache_path: Some(data_dir.join("peer-cache.json")),
                },
            ))
            .expect("start P2P node");
            tracing::info!("P2P node started: {}", node.peer_id);

            // Forward node events to the frontend.
            let mut events = node.subscribe();
            let app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    match events.recv().await {
                        Ok(NodeEvent::PeerDiscovered { peer }) => {
                            let _ = app_handle.emit("growl://peer-discovered", peer.to_string());
                        }
                        Ok(NodeEvent::PeerExpired { peer }) => {
                            let _ = app_handle.emit("growl://peer-expired", peer.to_string());
                        }
                        Ok(NodeEvent::Listening { .. }) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            app.manage(AppState {
                store,
                auth: Mutex::new(auth),
                auth_evm_rpc_urls,
                payments,
                payment_config,
                node: tokio::sync::Mutex::new(Some(node)),
                data_dir,
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_files,
            publish_file,
            get_peers,
            get_peer_id,
            download_file,
            download_purchased_file,
            get_balances,
            faucet,
            get_seeder_profile,
            get_leaderboard,
            get_receipt_count,
            create_evm_challenge,
            create_ton_challenge,
            verify_evm,
            connect_evm_browser,
            verify_ton,
            resume_stored_session,
            logout,
            save_profile_settings,
            payment_catalog,
            create_payment,
            list_web3_purchases,
            submit_payment,
            refresh_payment,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Growl");
}
