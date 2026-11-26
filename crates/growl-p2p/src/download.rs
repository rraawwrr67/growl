//! Swarm downloader: fetch a manifest, then pull chunks from every
//! available peer in parallel, verify each one, and resume from SQLite
//! state after a restart.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::stream::{FuturesUnordered, StreamExt};
use tracing::{debug, info, warn};

use growl_core::{chunker::verify_chunk, hash_from_hex, Manifest};
use growl_econ::{prioritize_candidates, ReputationPolicy};
use growl_store::reputation::TransferFailure;
use growl_store::FileRole;

use crate::node::{Node, SharedStore};

/// Max chunk requests in flight at once across all peers.
const MAX_INFLIGHT: usize = 16;
/// How long to wait for peers to appear before giving up entirely.
const NO_PEER_TIMEOUT: Duration = Duration::from_secs(60);

/// Progress callback info passed to the caller after every chunk.
#[derive(Debug, Clone)]
pub struct DownloadProgress {
    pub chunks_have: u64,
    pub chunks_total: u64,
}

/// Result of a completed download.
#[derive(Debug, Clone)]
pub struct DownloadSummary {
    pub path: PathBuf,
    /// Bytes reconstructed from local chunks (previous versions, other
    /// files) — never touched the network.
    pub bytes_reused: u64,
    /// Bytes actually downloaded from peers.
    pub bytes_fetched: u64,
}

/// Download the file identified by `root_hash` from the swarm.
///
/// - Fetches the manifest from peers if we don't have it locally.
/// - Reuses chunks already present in any complete local file
///   (stage 3: updates download only what changed).
/// - Resumes from the chunks already marked present in the store.
/// - Writes into `<output>.part`, renames to `output` when complete and
///   marks the file as seeding.
///
/// `on_progress` is called after every verified chunk.
pub async fn download_file(
    node: &Node,
    store: &SharedStore,
    root_hash: &str,
    output: &Path,
    mut on_progress: impl FnMut(DownloadProgress),
) -> anyhow::Result<DownloadSummary> {
    // 1. Obtain the manifest (locally or from the swarm).
    let manifest = match load_local_manifest(store, root_hash) {
        Some(m) => m,
        None => fetch_manifest(node, store, root_hash).await?,
    };

    info!(
        "downloading {} ({} bytes, {} chunks)",
        manifest.name,
        manifest.size,
        manifest.chunk_count()
    );

    // 2. Prepare the .part file and register state (resume-safe).
    let part_path = part_path_for(output);
    {
        let store = store.lock().unwrap();
        store.upsert_file(&manifest, FileRole::Downloading, &part_path)?;
    }
    ensure_part_file(&part_path, manifest.size)?;

    // 3. Reuse chunks already present in other local files
    //    (previous versions of the same product, or any other file).
    let bytes_reused = reuse_local_chunks(store, &manifest, &part_path, &mut on_progress)?;

    // 4. Download loop until nothing is missing.
    let mut bytes_fetched: u64 = 0;
    let mut rr_counter: usize = 0;
    loop {
        let missing = {
            let store = store.lock().unwrap();
            store.missing_chunks(root_hash)?
        };
        if missing.is_empty() {
            break;
        }

        let peers = candidate_peers(node, store, root_hash, rr_counter).await;
        if peers.is_empty() {
            info!("no peers, waiting...");
            if node.wait_for_peer(NO_PEER_TIMEOUT).await.is_none() {
                anyhow::bail!(
                    "no peers available after {:?}; {} chunks still missing",
                    NO_PEER_TIMEOUT,
                    missing.len()
                );
            }
            continue;
        }

        let mut inflight: FuturesUnordered<_> = FuturesUnordered::new();
        let mut queue = missing.into_iter();

        // Fill the inflight window.
        for _ in 0..MAX_INFLIGHT {
            if let Some(index) = queue.next() {
                let peer = peers[rr_counter % peers.len()];
                rr_counter += 1;
                inflight.push(fetch_chunk(node, peer, root_hash, index));
            }
        }

        while let Some((index, peer, result, elapsed)) = inflight.next().await {
            match result {
                Ok(data) => {
                    let expected = hash_from_hex(&manifest.chunk_hashes[index as usize])?;
                    match verify_chunk(index, &data, &expected) {
                        Ok(()) => {
                            write_chunk(&part_path, &manifest, index, &data)?;
                            bytes_fetched += data.len() as u64;
                            {
                                let store = store.lock().unwrap();
                                if let Err(e) = store.record_transfer_timing(
                                    &peer.to_string(),
                                    data.len() as u64,
                                    elapsed.as_millis() as u64,
                                    growl_econ::now_ms(),
                                ) {
                                    warn!("failed to record transfer timing: {e}");
                                }
                            }
                            issue_receipt(node, store, &manifest, index, peer, data.len() as u64)
                                .await;
                            let (have, total) = {
                                let store = store.lock().unwrap();
                                store.mark_chunk_have(root_hash, index)?;
                                store.progress(root_hash)?
                            };
                            on_progress(DownloadProgress {
                                chunks_have: have,
                                chunks_total: total,
                            });
                        }
                        Err(e) => {
                            warn!("chunk {index} failed verification: {e}");
                            record_failure(store, peer, TransferFailure::Failed);
                            // Stays missing; will be retried (maybe from another peer).
                        }
                    }
                }
                Err((e, failure)) => {
                    warn!("chunk {index} request failed: {e}");
                    record_failure(store, peer, failure);
                    // Stays missing; retried on the next pass.
                }
            }
            // Refill the window.
            if let Some(next_index) = queue.next() {
                let peer = peers[rr_counter % peers.len()];
                rr_counter += 1;
                inflight.push(fetch_chunk(node, peer, root_hash, next_index));
            }
        }
    }

    // 4. Finalize: rename .part -> output and mark as seeding.
    std::fs::rename(&part_path, output)?;
    {
        let store = store.lock().unwrap();
        store.mark_complete(root_hash, output)?;
    }
    info!(
        "download complete: {} (reused {} bytes, fetched {} bytes)",
        output.display(),
        bytes_reused,
        bytes_fetched
    );
    Ok(DownloadSummary {
        path: output.to_path_buf(),
        bytes_reused,
        bytes_fetched,
    })
}

/// Copy chunks that any other complete local file already contains.
/// Returns the number of bytes reused without touching the network.
fn reuse_local_chunks(
    store: &SharedStore,
    manifest: &Manifest,
    part_path: &Path,
    on_progress: &mut impl FnMut(DownloadProgress),
) -> anyhow::Result<u64> {
    let missing: Vec<u64> = {
        let store = store.lock().unwrap();
        store.missing_chunks(&manifest.root_hash)?
    };
    let mut reused: u64 = 0;

    for index in missing {
        let hash = &manifest.chunk_hashes[index as usize];
        // Never "reuse" from our own incomplete .part file.
        let found = {
            let store = store.lock().unwrap();
            store.find_chunk(hash)?
        };
        let Some((src_root, src_index)) = found else { continue };
        if src_root == manifest.root_hash {
            continue;
        }

        let data = {
            let store = store.lock().unwrap();
            let entry = store.get_file(&src_root)?;
            let src_manifest = Manifest::from_json(&entry.manifest_json)?;
            read_local_chunk(&entry.local_path, &src_manifest, src_index)
        };
        let Some(data) = data else { continue };

        // Verify before trusting the local copy.
        let expected = hash_from_hex(hash)?;
        if verify_chunk(index, &data, &expected).is_err() {
            warn!("local reuse: chunk {index} failed verification, fetching from network");
            continue;
        }

        write_chunk(part_path, manifest, index, &data)?;
        reused += data.len() as u64;
        let (have, total) = {
            let store = store.lock().unwrap();
            store.mark_chunk_have(&manifest.root_hash, index)?;
            store.progress(&manifest.root_hash)?
        };
        on_progress(DownloadProgress {
            chunks_have: have,
            chunks_total: total,
        });
    }

    if reused > 0 {
        info!("reused {reused} bytes from local files");
    }
    Ok(reused)
}

fn read_local_chunk(path: &Path, manifest: &Manifest, index: u64) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let len = manifest.chunk_len(index)? as usize;
    let offset = manifest.chunk_offset(index)?;
    let mut f = std::fs::File::open(path).ok()?;
    f.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = vec![0u8; len];
    f.read_exact(&mut buf).ok()?;
    Some(buf)
}

type FetchOutcome = Result<Vec<u8>, (String, TransferFailure)>;

/// One chunk request (kept as a fn so it fits FuturesUnordered nicely).
async fn fetch_chunk(
    node: &Node,
    peer: libp2p::PeerId,
    root_hash: &str,
    index: u64,
) -> (u64, libp2p::PeerId, FetchOutcome, Duration) {
    let started = std::time::Instant::now();
    let result = match node.get_chunk(peer, root_hash, index).await {
        Ok(Some(data)) => Ok(data),
        Ok(None) => Err((
            "peer does not have the chunk".into(),
            TransferFailure::Failed,
        )),
        Err(e) => Err((e, TransferFailure::Interrupted)),
    };
    (index, peer, result, started.elapsed())
}

fn record_failure(store: &SharedStore, peer: libp2p::PeerId, failure: TransferFailure) {
    let store = store.lock().unwrap();
    if let Err(e) = store.record_transfer_failure(&peer.to_string(), failure, growl_econ::now_ms()) {
        warn!("failed to record transfer failure: {e}");
    }
}

/// Sign and send a receipt for a verified chunk; keep a local copy.
async fn issue_receipt(
    node: &Node,
    store: &SharedStore,
    manifest: &Manifest,
    index: u64,
    seeder: libp2p::PeerId,
    bytes: u64,
) {
    let draft = growl_econ::ReceiptDraft {
        root_hash: manifest.root_hash.clone(),
        chunk_index: index,
        chunk_hash: manifest.chunk_hashes[index as usize].clone(),
        bytes,
        seeder_peer: seeder.to_string(),
        timestamp_ms: growl_econ::now_ms(),
    };
    let Ok(receipt) = growl_econ::Receipt::sign(draft, node.identity()) else {
        warn!("failed to sign receipt for chunk {index}");
        return;
    };
    // Local copy updates the same observable seeder statistics as the
    // seeder's own copy. A retry remains idempotent in SQLite.
    {
        let store = store.lock().unwrap();
        if let Err(e) = store.record_receipt_with_reward(
            &receipt,
            growl_store::econ::ReceiptDirection::Issued,
        ) {
            warn!("failed to record local seeder reward: {e}");
        }
    }
    node.submit_receipt(seeder, receipt).await;
}

fn load_local_manifest(store: &SharedStore, root_hash: &str) -> Option<Manifest> {
    let store = store.lock().unwrap();
    let entry = store.get_file(root_hash).ok()?;
    Manifest::from_json(&entry.manifest_json).ok()
}

/// Ask known providers for the manifest, retrying until `deadline`.
/// Peers may be known but not yet connected, or may transiently fail —
/// so we retry the whole candidate set until the timeout elapses.
async fn fetch_manifest(
    node: &Node,
    store: &SharedStore,
    root_hash: &str,
) -> anyhow::Result<Manifest> {
    info!("fetching manifest for {root_hash}");
    let deadline = tokio::time::Instant::now() + NO_PEER_TIMEOUT;
    loop {
        let peers = candidate_peers(node, store, root_hash, 0).await;
        for peer in &peers {
            match node.get_manifest(*peer, root_hash).await {
                Ok(Some(m)) => {
                    anyhow::ensure!(
                        m.root_hash == root_hash,
                        "peer sent a manifest with the wrong root hash"
                    );
                    return Ok(m);
                }
                Ok(None) => debug!("{peer} does not have {root_hash}"),
                Err(e) => debug!("manifest request to {peer} failed: {e}"),
            }
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!("no peer has content {root_hash} within {:?}", NO_PEER_TIMEOUT);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Peers worth asking for content: DHT providers plus connected peers.
/// Reliable and active seeders lead, while every fourth slot explores a
/// newcomer. The cursor rotates newcomers between candidate snapshots.
async fn candidate_peers(
    node: &Node,
    store: &SharedStore,
    root_hash: &str,
    exploration_cursor: usize,
) -> Vec<libp2p::PeerId> {
    let mut peers = node.find_providers(root_hash, Duration::from_secs(10)).await;
    for p in node.connected_peers().await {
        if !peers.contains(&p) {
            peers.push(p);
        }
    }

    let metrics = {
        let store = store.lock().unwrap();
        store
            .reputation_metrics(growl_econ::now_ms())
            .unwrap_or_default()
    };
    let by_string = peers
        .into_iter()
        .map(|peer| (peer.to_string(), peer))
        .collect::<std::collections::HashMap<_, _>>();
    let candidates = by_string.keys().cloned().collect::<Vec<_>>();
    prioritize_candidates(
        &candidates,
        &metrics,
        ReputationPolicy::default(),
        exploration_cursor,
    )
    .into_iter()
    .filter_map(|peer| by_string.get(&peer).copied())
    .collect()
}

fn part_path_for(output: &Path) -> PathBuf {
    let mut p = output.as_os_str().to_owned();
    p.push(".part");
    PathBuf::from(p)
}

fn ensure_part_file(path: &Path, size: u64) -> anyhow::Result<()> {
    if !path.exists() {
        let f = std::fs::File::create(path)?;
        f.set_len(size)?;
    }
    Ok(())
}

fn write_chunk(path: &Path, manifest: &Manifest, index: u64, data: &[u8]) -> anyhow::Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    let offset = manifest
        .chunk_offset(index)
        .ok_or_else(|| anyhow::anyhow!("chunk index {index} out of range"))?;
    let mut f = std::fs::OpenOptions::new().write(true).open(path)?;
    f.seek(SeekFrom::Start(offset))?;
    f.write_all(data)?;
    Ok(())
}
