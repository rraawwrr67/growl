//! Tauri backend: exposes the Growl P2P engine to the React UI.
//!
//! The app always runs a P2P node in the background: it seeds every
//! published file and serves download requests from the UI.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use growl_auth::{AuthChallenge, AuthOutcome, AuthStore, Profile, TonAccount, TonProof};
use growl_core::Manifest;
use growl_p2p::{Node, NodeEvent};
use growl_store::rewards::{LeaderboardEntry, SeederProfile};
use growl_store::{FileRole, Store};

/// Shared application state.
struct AppState {
    store: growl_p2p::node::SharedStore,
    auth: Mutex<AuthStore>,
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
    let store = state.store.clone();
    let downloads_dir = state.data_dir.join("downloads");
    std::fs::create_dir_all(&downloads_dir).map_err(|e| e.to_string())?;

    tauri::async_runtime::spawn(async move {
        // Resolve output name from a local manifest copy if we have one,
        // otherwise from the hash; the final name is fixed once the
        // manifest arrives — for simplicity we use the hash name until then.
        let output = downloads_dir.join(format!("{}.bin", &root_hash[..16.min(root_hash.len())]));
        let app_progress = app.clone();
        let root = root_hash.clone();
        let result = growl_p2p::download_file(&node, &store, &root_hash, &output, move |p| {
            let _ = app_progress.emit(
                "growl://progress",
                ProgressEvent {
                    root_hash: root.clone(),
                    chunks_have: p.chunks_have,
                    chunks_total: p.chunks_total,
                },
            );
        })
        .await;

        match &result {
            Ok(summary) => {
                let _ = app.emit(
                    "growl://download-complete",
                    CompletionEvent {
                        path: summary.path.to_string_lossy().to_string(),
                        bytes_reused: summary.bytes_reused,
                        bytes_fetched: summary.bytes_fetched,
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

#[tauri::command]
fn verify_evm(
    state: State<AppState>,
    challenge_id: String,
    message: String,
    signature: String,
    token: Option<String>,
) -> Result<AuthOutcome, String> {
    let auth = state.auth.lock().map_err(|e| e.to_string())?;
    auth.verify_evm(&challenge_id, &message, &signature, token.as_deref())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn verify_ton(
    state: State<AppState>,
    challenge_id: String,
    account: TonAccount,
    proof: TonProof,
    token: Option<String>,
) -> Result<AuthOutcome, String> {
    let auth = state.auth.lock().map_err(|e| e.to_string())?;
    auth.verify_ton(&challenge_id, &account, &proof, token.as_deref())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn resume_session(state: State<AppState>, token: String) -> Result<Profile, String> {
    let auth = state.auth.lock().map_err(|e| e.to_string())?;
    auth.resume_session(&token).map_err(|e| e.to_string())
}

#[tauri::command]
fn logout(state: State<AppState>, token: String) -> Result<(), String> {
    let auth = state.auth.lock().map_err(|e| e.to_string())?;
    auth.logout(&token).map_err(|e| e.to_string())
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
            let auth = match (option_env!("GROWL_AUTH_DOMAIN"), option_env!("GROWL_AUTH_URI")) {
                (Some(domain), Some(uri)) => auth.with_origin(domain, uri),
                _ => auth,
            };

            let node = tauri::async_runtime::block_on(Node::start(
                store.clone(),
                growl_p2p::NodeConfig {
                    port: 0,
                    bootstrap: vec![],
                    relays: vec![],
                    mdns: true,
                    identity_path: Some(data_dir.join("identity.key")),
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
            get_balances,
            faucet,
            get_seeder_profile,
            get_leaderboard,
            get_receipt_count,
            create_evm_challenge,
            create_ton_challenge,
            verify_evm,
            verify_ton,
            resume_session,
            logout,
            save_profile_settings,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Growl");
}
