//! Tauri backend: exposes the Growl P2P engine to the React UI.
//!
//! The app always runs a P2P node in the background: it seeds every
//! published file and serves download requests from the UI.

mod evm_browser;
mod game_installation;
mod game_publishing;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Child;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use growl_auth::{
    AuthChallenge, AuthOutcome, AuthStore, Profile, TonAccount, TonProof, WalletNetwork,
};
use growl_core::Manifest;
use growl_p2p::{Node, NodeEvent, SeederAccounts, Web3Download};
use growl_payments::{
    verify_purchase, PaymentConfig, PaymentNetwork, PaymentProduct, PaymentStore, Purchase, TonAsset,
    Verification,
};
use growl_store::rewards::{LeaderboardEntry, SeederProfile};
use growl_store::{FileRole, Store};

/// Shared application state.
struct AppState {
    store: growl_p2p::node::SharedStore,
    auth: Mutex<AuthStore>,
    session_token: Mutex<Option<String>>,
    auth_evm_rpc_urls: HashMap<i64, String>,
    payments: growl_p2p::SharedPaymentStore,
    payment_config: PaymentConfig,
    node: tokio::sync::Mutex<Option<Node>>,
    running_games: Mutex<HashMap<String, Child>>,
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
    price_usd_micros: Option<u64>,
    cover: Option<String>,
    entry_path: Option<String>,
    installed: bool,
    running: bool,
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
    let manifest = Manifest::from_json(&entry.manifest_json).ok();
    FileInfo {
        root_hash: entry.root_hash.clone(),
        name: manifest.as_ref().and_then(|manifest| manifest.product.clone())
            .unwrap_or_else(|| entry.name.clone()),
        size: entry.size,
        role: entry.role.as_str().to_string(),
        chunks_have: have,
        chunks_total: total,
        price_usd_micros: manifest.as_ref().and_then(|manifest| manifest.price_usd_micros),
        entry_path: manifest.as_ref().and_then(|manifest| manifest.entry_path.clone()),
        installed: entry.install_path.as_ref().is_some_and(|path| path.is_dir()),
        running: false,
        cover: manifest.and_then(|manifest| manifest.cover),
    }
}

#[tauri::command]
fn list_files(state: State<AppState>) -> Result<Vec<FileInfo>, String> {
    let store = state.store.lock().map_err(|e| e.to_string())?;
    let entries = store.list_files().map_err(|e| e.to_string())?;
    let mut files = entries.iter().map(|entry| file_info(&store, entry)).collect::<Vec<_>>();
    drop(store);
    let mut running = state.running_games.lock().map_err(|e| e.to_string())?;
    for file in &mut files {
        file.running = running
            .get_mut(&file.root_hash)
            .map(|child| matches!(child.try_wait(), Ok(None)))
            .unwrap_or(false);
        if !file.running {
            running.remove(&file.root_hash);
        }
    }
    Ok(files)
}

async fn register_publication(
    state: &State<'_, AppState>,
    manifest: Manifest,
    path: PathBuf,
) -> Result<FileInfo, String> {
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
    if let Some(node) = state.node.lock().await.as_ref() {
        node.start_providing(&manifest.root_hash).await;
    }
    Ok(info)
}

#[tauri::command]
async fn publish_file(state: State<'_, AppState>, path: String) -> Result<FileInfo, String> {
    let path = PathBuf::from(&path);
    let manifest = Manifest::from_file(&path).map_err(|e| e.to_string())?;
    register_publication(&state, manifest, path).await
}

#[tauri::command]
async fn inspect_game_source(
    directory_path: Option<String>,
    file_paths: Vec<String>,
) -> Result<Vec<game_publishing::SourceFileInfo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        game_publishing::inspect(directory_path.as_deref(), &file_paths)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn publish_game(
    state: State<'_, AppState>,
    input: game_publishing::GamePublicationInput,
) -> Result<FileInfo, String> {
    let data_dir = state.data_dir.clone();
    let prepared = tauri::async_runtime::spawn_blocking(move || {
        game_publishing::prepare(&data_dir, input)
    })
    .await
    .map_err(|error| error.to_string())??;
    let install_path = if let Some(entry_path) = prepared.manifest.entry_path.clone() {
        let data_dir = state.data_dir.clone();
        let root_hash = prepared.manifest.root_hash.clone();
        let archive_path = prepared.archive_path.clone();
        Some(
            tauri::async_runtime::spawn_blocking(move || {
                game_installation::install(&archive_path, &data_dir, &root_hash, &entry_path)
            })
            .await
            .map_err(|error| error.to_string())??,
        )
    } else {
        None
    };
    let mut info = register_publication(&state, prepared.manifest, prepared.archive_path).await?;
    if let Some(install_path) = install_path {
        let store = state.store.lock().map_err(|error| error.to_string())?;
        store.set_game_installation(&info.root_hash, &install_path).map_err(|error| error.to_string())?;
        info.installed = true;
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
    web3_report_root: Option<String>,
    installed: bool,
    install_error: Option<String>,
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
    let extension = store.lock().ok()
        .and_then(|store| store.get_file(&root_hash).ok())
        .and_then(|entry| Manifest::from_json(&entry.manifest_json).ok())
        .and_then(|manifest| {
            PathBuf::from(manifest.name).extension().map(|value| value.to_string_lossy().into_owned())
        })
        .filter(|extension| !extension.is_empty() && extension.len() <= 8
            && extension.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "bin".to_owned());

    tauri::async_runtime::spawn(async move {
        let output = downloads_dir.join(format!(
            "{}.{}",
            &root_hash[..16.min(root_hash.len())],
            extension,
        ));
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
                let entry_path = store.lock().ok()
                    .and_then(|store| store.get_file(&root_hash).ok())
                    .and_then(|entry| Manifest::from_json(&entry.manifest_json).ok())
                    .and_then(|manifest| manifest.entry_path);
                let (installed, install_error) = if let Some(entry_path) = entry_path {
                    let archive_path = summary.path.clone();
                    let install_data_dir = data_dir.clone();
                    let install_root = root_hash.clone();
                    match tauri::async_runtime::spawn_blocking(move || {
                        game_installation::install(
                            &archive_path,
                            &install_data_dir,
                            &install_root,
                            &entry_path,
                        )
                    })
                    .await
                    {
                        Ok(Ok(install_path)) => {
                            let result = store.lock().ok()
                                .map(|store| store.set_game_installation(&root_hash, &install_path));
                            match result {
                                Some(Ok(())) => (true, None),
                                Some(Err(error)) => (false, Some(error.to_string())),
                                None => (false, Some("Could not record game installation".into())),
                            }
                        }
                        Ok(Err(error)) => (false, Some(error)),
                        Err(error) => (false, Some(error.to_string())),
                    }
                } else {
                    (false, None)
                };
                let _ = app.emit(
                    "growl://download-complete",
                    CompletionEvent {
                        path: summary.path.to_string_lossy().to_string(),
                        bytes_reused: summary.bytes_reused,
                        bytes_fetched: summary.bytes_fetched,
                        web3_confirmations: summary.web3_confirmations,
                        web3_confirmation_failures: summary.web3_confirmation_failures,
                        web3_report_root: summary.web3_report_root.clone(),
                        installed,
                        install_error,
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
fn prepare_partial_settlement(
    state: State<AppState>,
    token: String,
    purchase_id: String,
    accept_reviewed_findings: bool,
) -> Result<growl_payments::SettlementReport, String> {
    let profile = authenticated_profile(&state, &token)?;
    let purchase = {
        let payments = state.payments.lock().map_err(|error| error.to_string())?;
        payments.get_purchase(&purchase_id, &profile.id).map_err(|error| error.to_string())?
    };
    let manifest = {
        let store = state.store.lock().map_err(|error| error.to_string())?;
        let entry = store.get_file(&purchase.product_id).map_err(|error| error.to_string())?;
        Manifest::from_json(&entry.manifest_json).map_err(|error| error.to_string())?
    };
    state.payments.lock().map_err(|error| error.to_string())?
        .prepare_settlement_report(
            &profile.id,
            &purchase_id,
            &manifest,
            growl_payments::DownloadCompletion::ExpiredPartial,
            accept_reviewed_findings,
            growl_payments::now_ms().map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn export_settlement_evidence(
    state: State<AppState>,
    token: String,
    purchase_id: String,
) -> Result<growl_payments::SettlementEvidence, String> {
    let profile = authenticated_profile(&state, &token)?;
    state.payments.lock().map_err(|error| error.to_string())?
        .export_settlement_evidence(&profile.id, &purchase_id)
        .map_err(|error| error.to_string())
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

fn activate_session(state: &AppState, token: &str) -> Result<(), String> {
    let result = (|| {
        let auth = state.auth.lock().map_err(|e| e.to_string())?;
        auth.logout_other_sessions(token).map_err(|e| e.to_string())?;
        drop(auth);
        let mut active = state.session_token.lock().map_err(|e| e.to_string())?;
        *active = Some(token.to_owned());
        Ok(())
    })();
    if result.is_err() {
        if let Ok(auth) = state.auth.lock() {
            let _ = auth.logout(token);
        }
    }
    result
}

fn active_session_token(state: &AppState) -> Result<Option<String>, String> {
    Ok(state.session_token.lock().map_err(|e| e.to_string())?.clone())
}

fn clear_active_session(state: &AppState) -> Result<(), String> {
    state.session_token.lock().map_err(|e| e.to_string())?.take();
    Ok(())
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
    let challenge = auth.create_ton_challenge().map_err(|e| e.to_string())?;
    tracing::info!("TON auth: challenge created");
    Ok(challenge)
}

fn seeder_accounts(profile: &Profile) -> SeederAccounts {
    let mut accounts = SeederAccounts::default();
    for wallet in &profile.wallets {
        match wallet.network {
            WalletNetwork::Evm if wallet.chain_id == 8453 => {
                accounts.evm = Some(wallet.address.clone());
            }
            WalletNetwork::Ton if matches!(wallet.chain_id, -239 | -3) => {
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
    activate_session(&state, &outcome.token)?;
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
    tracing::info!("TON auth: proof received from TON Connect");
    let outcome = {
        let auth = state.auth.lock().map_err(|e| e.to_string())?;
        match auth.verify_ton(&challenge_id, &account, &proof, token.as_deref()) {
            Ok(outcome) => outcome,
            Err(error) => {
                tracing::warn!("TON auth: proof rejected: {error}");
                return Err(error.to_string());
            }
        }
    };
    activate_session(&state, &outcome.token)?;
    sync_seeder_accounts(&state, seeder_accounts(&outcome.profile)).await;
    tracing::info!("TON auth: proof verified, memory session activated");
    Ok(outcome)
}

#[tauri::command]
async fn resume_memory_session(
    state: State<'_, AppState>,
) -> Result<Option<AuthOutcome>, String> {
    let Some(token) = active_session_token(&state)? else {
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
        clear_active_session(&state)?;
    }
    Ok(outcome)
}

#[tauri::command]
async fn logout(state: State<'_, AppState>, token: String) -> Result<(), String> {
    {
        let auth = state.auth.lock().map_err(|e| e.to_string())?;
        auth.logout(&token).map_err(|e| e.to_string())?;
    }
    clear_active_session(&state)?;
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
    ton_chain_id: i64,
    ton_asset: String,
}

fn authenticated_profile(state: &AppState, token: &str) -> Result<Profile, String> {
    let auth = state.auth.lock().map_err(|e| e.to_string())?;
    auth.resume_session(token).map_err(|e| e.to_string())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GameLaunchResult {
    pid: u32,
}

#[tauri::command]
fn launch_game(
    state: State<AppState>,
    token: String,
    root_hash: String,
) -> Result<GameLaunchResult, String> {
    authenticated_profile(&state, &token)?;
    let (install_path, entry_path) = {
        let store = state.store.lock().map_err(|error| error.to_string())?;
        let entry = store.get_file(&root_hash).map_err(|error| error.to_string())?;
        if entry.role != FileRole::Seeding {
            return Err("Game download is not complete".into());
        }
        let manifest = Manifest::from_json(&entry.manifest_json).map_err(|error| error.to_string())?;
        let install_path = entry.install_path.ok_or("Game is not installed")?;
        let entry_path = manifest.entry_path.ok_or("This publication has no launch file")?;
        (install_path, entry_path)
    };
    let executable = game_installation::resolve_entry(&install_path, &entry_path)?;
    let mut running = state.running_games.lock().map_err(|error| error.to_string())?;
    if let Some(child) = running.get_mut(&root_hash) {
        if matches!(child.try_wait(), Ok(None)) {
            return Err("Game is already running".into());
        }
    }
    running.remove(&root_hash);
    let child = game_installation::launch(&executable)?;
    let pid = child.id();
    running.insert(root_hash, child);
    Ok(GameLaunchResult { pid })
}

#[tauri::command]
fn stop_game(state: State<AppState>, token: String, root_hash: String) -> Result<(), String> {
    authenticated_profile(&state, &token)?;
    let child = state.running_games.lock().map_err(|error| error.to_string())?.remove(&root_hash);
    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }
    Ok(())
}

fn payment_product(file: &growl_store::FileEntry, config: &PaymentConfig) -> PaymentProduct {
    let manifest = Manifest::from_json(&file.manifest_json).ok();
    PaymentProduct {
        root_hash: file.root_hash.clone(),
        title: manifest.as_ref().and_then(|manifest| manifest.product.clone())
            .unwrap_or_else(|| file.name.clone()),
        price_usd_micros: manifest.and_then(|manifest| manifest.price_usd_micros)
            .unwrap_or(config.product_price_usd_micros),
    }
}

#[tauri::command]
fn payment_catalog(state: State<AppState>, token: String) -> Result<PaymentCatalog, String> {
    authenticated_profile(&state, &token)?;
    let files = {
        let store = state.store.lock().map_err(|e| e.to_string())?;
        store.list_files().map_err(|e| e.to_string())?
    };
    Ok(PaymentCatalog {
        products: files.iter()
            .map(|file| payment_product(file, &state.payment_config))
            .collect(),
        evm_enabled: state.payment_config.ready(PaymentNetwork::Evm),
        ton_enabled: state.payment_config.ready(PaymentNetwork::Ton),
        ton_chain_id: state.payment_config.ton_chain_id,
        ton_asset: match state.payment_config.ton_asset {
            TonAsset::NativeTon => "TON".to_owned(),
            TonAsset::Jetton if state.payment_config.ton_chain_id == -3 => "USDTT".to_owned(),
            TonAsset::Jetton => "USDT".to_owned(),
        },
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
        payment_product(&file, &state.payment_config)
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
            let domain = std::env::var("GROWL_AUTH_DOMAIN")
                .unwrap_or_else(|_| "rraawwrr67.github.io".to_owned());
            let uri = std::env::var("GROWL_AUTH_URI")
                .unwrap_or_else(|_| "https://rraawwrr67.github.io/growl-ton-assets".to_owned());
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
                session_token: Mutex::new(None),
                auth_evm_rpc_urls,
                payments,
                payment_config,
                node: tokio::sync::Mutex::new(Some(node)),
                running_games: Mutex::new(HashMap::new()),
                data_dir,
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_files,
            publish_file,
            inspect_game_source,
            publish_game,
            launch_game,
            stop_game,
            get_peers,
            get_peer_id,
            download_file,
            download_purchased_file,
            prepare_partial_settlement,
            export_settlement_evidence,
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
            resume_memory_session,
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


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marketplace_metadata_reaches_store_file_info_and_payment_product() {
        let chunk_hash = growl_core::hash_to_hex(&growl_core::sha256(b"game archive"));
        let mut manifest = Manifest {
            version: 1,
            name: "Test_Game.zip".into(),
            size: 12,
            chunk_size: 1024,
            chunk_hashes: vec![chunk_hash],
            root_hash: growl_core::hash_to_hex(&growl_core::sha256(b"game archive")),
            algo: "fixed".into(),
            product: Some("Test Game".into()),
            content_version: Some(1),
            price_usd_micros: Some(4_990_000),
            cover: Some("data:image/png;base64,AAAA".into()),
            entry_path: None,
            chunk_lengths: vec![],
        };
        manifest.validate().unwrap();
        let store = Store::open_in_memory().unwrap();
        store.upsert_file(&manifest, FileRole::Seeding, &PathBuf::from("game.zip")).unwrap();
        let entry = store.get_file(&manifest.root_hash).unwrap();

        let info = file_info(&store, &entry);
        let product = payment_product(&entry, &PaymentConfig::default());

        assert_eq!(info.name, "Test Game");
        assert_eq!(info.price_usd_micros, Some(4_990_000));
        assert_eq!(info.cover.as_deref(), Some("data:image/png;base64,AAAA"));
        assert_eq!(product.title, "Test Game");
        assert_eq!(product.price_usd_micros, 4_990_000);
        assert_eq!(product.root_hash, manifest.root_hash);

        manifest.price_usd_micros = Some(9_990_000);
        store.upsert_file(&manifest, FileRole::Seeding, &PathBuf::from("game.zip")).unwrap();
        let updated = store.get_file(&manifest.root_hash).unwrap();
        assert_eq!(
            payment_product(&updated, &PaymentConfig::default()).price_usd_micros,
            9_990_000,
        );
    }
}
