use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use growl_p2p::node::SharedStore;
use growl_p2p::Node;
use growl_verification::{ReleaseCandidate, StructuralLimits, VerificationEngine};
use serde::{Deserialize, Serialize};

use crate::game_verification::SharedScanning;
use crate::verifier_identity::SharedVerifierSession;

const PREFERENCE_KEY: &str = "verifier_node_config_v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VerifierNodeConfig {
    pub enabled: bool,
    pub automatic: bool,
    pub max_cpu_percent: u8,
    pub max_ram_mb: u64,
    pub max_disk_bytes: u64,
    pub max_network_bytes_per_second: u64,
    pub max_game_bytes: u64,
    pub max_concurrent: usize,
}

impl Default for VerifierNodeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            automatic: false,
            max_cpu_percent: 50,
            max_ram_mb: 2_048,
            max_disk_bytes: 20 * 1024 * 1024 * 1024,
            max_network_bytes_per_second: 4 * 1024 * 1024,
            max_game_bytes: 2 * 1024 * 1024 * 1024,
            max_concurrent: 1,
        }
    }
}

impl VerifierNodeConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=100).contains(&self.max_cpu_percent)
            || !(128..=1024 * 1024).contains(&self.max_ram_mb)
            || self.max_disk_bytes < 128 * 1024 * 1024
            || self.max_network_bytes_per_second < 1024
            || self.max_game_bytes < 1024
            || self.max_game_bytes > self.max_disk_bytes
            || !(1..=16).contains(&self.max_concurrent)
        {
            return Err("Verifier resource limits are outside supported ranges".into());
        }
        Ok(())
    }

    fn effective_concurrency(&self) -> usize {
        let cores = std::thread::available_parallelism().map(usize::from).unwrap_or(1);
        let by_cpu = (cores * self.max_cpu_percent as usize / 100).max(1);
        self.max_concurrent.min(by_cpu)
    }
}

pub type SharedVerifierConfig = Arc<Mutex<VerifierNodeConfig>>;

pub fn load_config(store: &SharedStore) -> SharedVerifierConfig {
    let config = store
        .lock()
        .ok()
        .and_then(|store| store.preference(PREFERENCE_KEY).ok().flatten())
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();
    Arc::new(Mutex::new(config))
}

pub fn save_config(
    store: &SharedStore,
    shared: &SharedVerifierConfig,
    config: VerifierNodeConfig,
) -> Result<(), String> {
    config.validate()?;
    let json = serde_json::to_string(&config).map_err(|error| error.to_string())?;
    store
        .lock()
        .map_err(|error| error.to_string())?
        .set_preference(PREFERENCE_KEY, &json)
        .map_err(|error| error.to_string())?;
    *shared.lock().map_err(|error| error.to_string())? = config;
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct VerifierCycleStats {
    pub candidates: usize,
    pub completed: usize,
    pub skipped: usize,
}

pub async fn run_verifier_cycle(
    node: &Node,
    store: &SharedStore,
    scanning: &SharedScanning,
    data_dir: &Path,
    verifier: &SharedVerifierSession,
    shared_config: &SharedVerifierConfig,
) -> Result<VerifierCycleStats, String> {
    let config = shared_config.lock().map_err(|error| error.to_string())?.clone();
    if !config.enabled || !config.automatic || crate::verifier_identity::unlocked(verifier)?.is_none() {
        return Ok(VerifierCycleStats::default());
    }
    let candidates = release_candidates(node, store, &config).await?;
    let mut stats = VerifierCycleStats {
        candidates: candidates.len(),
        ..VerifierCycleStats::default()
    };
    for candidate in candidates {
        if !shared_config.lock().map_err(|error| error.to_string())?.enabled {
            break;
        }
        match verify_candidate(node, store, scanning, data_dir, verifier, shared_config, &candidate).await {
            Ok(true) => stats.completed += 1,
            Ok(false) | Err(_) => stats.skipped += 1,
        }
        if scanning.lock().map_err(|error| error.to_string())?.len() >= config.effective_concurrency() {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
    Ok(stats)
}

pub async fn release_candidates(
    node: &Node,
    store: &SharedStore,
    config: &VerifierNodeConfig,
) -> Result<Vec<ReleaseCandidate>, String> {
    let mut candidates = store
        .lock()
        .map_err(|error| error.to_string())?
        .release_candidates(0, 64)
        .map_err(|error| error.to_string())?;
    for peer in node.connected_peers().await {
        if let Ok(remote) = node.get_release_candidates(peer, 0, 64).await {
            candidates.extend(remote);
        }
    }
    candidates.sort_by(|left, right| right.published_at_ms.cmp(&left.published_at_ms));
    candidates.dedup_by(|left, right| left.release_id == right.release_id);
    Ok(candidates
        .into_iter()
        .filter(|candidate| candidate.size <= config.max_game_bytes)
        .collect())
}

pub async fn verify_candidate(
    node: &Node,
    store: &SharedStore,
    scanning: &SharedScanning,
    data_dir: &Path,
    verifier: &SharedVerifierSession,
    shared_config: &SharedVerifierConfig,
    candidate: &ReleaseCandidate,
) -> Result<bool, String> {
    let config = shared_config.lock().map_err(|error| error.to_string())?.clone();
    if !config.enabled || candidate.size > config.max_game_bytes {
        return Ok(false);
    }
    let Some(identity) = crate::verifier_identity::unlocked(verifier)? else {
        return Err("Unlock the independent verifier identity before checking releases".into());
    };
    if store
        .lock()
        .map_err(|error| error.to_string())?
        .reports_for_subject(&candidate.release_id, &candidate.manifest_hash, 32)
        .map_err(|error| error.to_string())?
        .iter()
        .any(|report| report.report.verifier_id == identity.verifier_id())
    {
        return Ok(false);
    }
    let used_bytes = store
        .lock()
        .map_err(|error| error.to_string())?
        .list_files()
        .map_err(|error| error.to_string())?
        .iter()
        .fold(0_u64, |total, entry| total.saturating_add(entry.size));
    if used_bytes.saturating_add(candidate.size) > config.max_disk_bytes {
        return Ok(false);
    }
    if scanning.lock().map_err(|error| error.to_string())?.len() >= config.effective_concurrency() {
        return Ok(false);
    }
    let archive_path = ensure_candidate_download(node, store, data_dir, candidate, &config).await?;
    let mut limits = StructuralLimits::default();
    let ram_budget = config.max_ram_mb.saturating_mul(1024 * 1024);
    limits.max_total_unpacked_bytes = limits.max_total_unpacked_bytes.min(ram_budget.saturating_mul(4));
    limits.max_file_unpacked_bytes = limits.max_file_unpacked_bytes.min(ram_budget.saturating_mul(4));
    let engine = VerificationEngine::with_clamav().with_limits(limits);
    let _ = archive_path;
    crate::game_verification::scan_game_with_engine(
        node,
        store,
        scanning,
        data_dir,
        verifier,
        &candidate.root_hash,
        engine,
    )
    .await?;
    Ok(true)
}

async fn ensure_candidate_download(
    node: &Node,
    store: &SharedStore,
    data_dir: &Path,
    candidate: &ReleaseCandidate,
    config: &VerifierNodeConfig,
) -> Result<PathBuf, String> {
    let directory = data_dir.join("verifier-downloads");
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let output = directory.join(format!("{}.zip", &candidate.root_hash[..16]));
    let started = Instant::now();
    growl_p2p::download_file(node, store, &candidate.root_hash, &output, |progress| {
        let chunk_estimate = (candidate.size / progress.chunks_total.max(1)).max(1);
        let downloaded = progress.chunks_have.saturating_mul(chunk_estimate).min(candidate.size);
        let expected_seconds = downloaded as f64 / config.max_network_bytes_per_second as f64;
        let elapsed = started.elapsed().as_secs_f64();
        if expected_seconds > elapsed {
            std::thread::sleep(std::time::Duration::from_secs_f64((expected_seconds - elapsed).min(0.025)));
        }
    })
    .await
    .map_err(|error| error.to_string())?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_participation_produces_no_automatic_work() {
        let config = VerifierNodeConfig::default();
        assert!(!config.enabled && !config.automatic);
        assert_eq!(config.effective_concurrency(), 1);
    }

    #[tokio::test]
    async fn disabled_node_does_not_fetch_or_run_automatic_tasks() {
        let store: growl_p2p::node::SharedStore =
            Arc::new(Mutex::new(growl_store::Store::open_in_memory().unwrap()));
        let node = Node::start(
            store.clone(),
            growl_p2p::NodeConfig {
                mdns: false,
                ..growl_p2p::NodeConfig::default()
            },
        )
        .await
        .unwrap();
        let directory = std::env::temp_dir();
        let verifier = SharedVerifierSession::default();
        let config = SharedVerifierConfig::default();
        let stats = run_verifier_cycle(
            &node,
            &store,
            &SharedScanning::default(),
            &directory,
            &verifier,
            &config,
        )
        .await
        .unwrap();
        assert_eq!(stats.candidates, 0);
        assert_eq!(stats.completed, 0);
        node.shutdown().await;
    }

    #[test]
    fn resource_limits_are_validated() {
        let mut config = VerifierNodeConfig::default();
        config.max_concurrent = 0;
        assert!(config.validate().is_err());
        config.max_concurrent = 1;
        config.max_game_bytes = config.max_disk_bytes + 1;
        assert!(config.validate().is_err());
    }
}
