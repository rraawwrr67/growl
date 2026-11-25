//! Swarm downloader: fetch a manifest, then pull chunks from every
//! available peer in parallel, verify each one, and resume from SQLite
//! state after a restart.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::stream::{FuturesUnordered, StreamExt};
use tracing::{debug, info, warn};

use growl_core::{chunker::verify_chunk, hash_from_hex, Manifest};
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

/// Download the file identified by `root_hash` from the swarm.
///
/// - Fetches the manifest from peers if we don't have it locally.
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
) -> anyhow::Result<PathBuf> {
    // 1. Obtain the manifest (locally or from the swarm).
    let manifest = match load_local_manifest(store, root_hash) {
        Some(m) => m,
        None => fetch_manifest(node, root_hash).await?,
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

    // 3. Download loop until nothing is missing.
    let mut rr_counter: usize = 0;
    loop {
        let missing = {
            let store = store.lock().unwrap();
            store.missing_chunks(root_hash)?
        };
        if missing.is_empty() {
            break;
        }

        let peers = candidate_peers(node, root_hash).await;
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

        while let Some((index, peer, result)) = inflight.next().await {
            match result {
                Ok(data) => {
                    let expected = hash_from_hex(&manifest.chunk_hashes[index as usize])?;
                    match verify_chunk(index, &data, &expected) {
                        Ok(()) => {
                            write_chunk(&part_path, &manifest, index, &data)?;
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
                            // Stays missing; will be retried (maybe from another peer).
                        }
                    }
                }
                Err(e) => {
                    warn!("chunk {index} request failed: {e}");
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
    info!("download complete: {}", output.display());
    Ok(output.to_path_buf())
}

/// One chunk request (kept as a fn so it fits FuturesUnordered nicely).
async fn fetch_chunk(
    node: &Node,
    peer: libp2p::PeerId,
    root_hash: &str,
    index: u64,
) -> (u64, libp2p::PeerId, Result<Vec<u8>, String>) {
    match node.get_chunk(peer, root_hash, index).await {
        Ok(Some(data)) => (index, peer, Ok(data)),
        Ok(None) => (index, peer, Err("peer does not have the chunk".into())),
        Err(e) => (index, peer, Err(e)),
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
    // Local copy (direction: issued) — our own accounting.
    {
        let store = store.lock().unwrap();
        let _ = store.record_receipt(
            &receipt.root_hash,
            receipt.chunk_index,
            &receipt.chunk_hash,
            receipt.bytes,
            &receipt.seeder_peer,
            &receipt.downloader_peer,
            receipt.timestamp_ms,
            &receipt.signature,
            growl_store::econ::ReceiptDirection::Issued,
        );
    }
    node.submit_receipt(seeder, receipt).await;
}

fn load_local_manifest(store: &SharedStore, root_hash: &str) -> Option<Manifest> {
    let store = store.lock().unwrap();
    let entry = store.get_file(root_hash).ok()?;
    Manifest::from_json(&entry.manifest_json).ok()
}

/// Ask every known provider for the manifest until one answers.
async fn fetch_manifest(node: &Node, root_hash: &str) -> anyhow::Result<Manifest> {
    info!("fetching manifest for {root_hash}");
    let mut waited = false;
    loop {
        let peers = candidate_peers(node, root_hash).await;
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
                Err(e) => warn!("manifest request to {peer} failed: {e}"),
            }
        }
        if waited {
            anyhow::bail!("no peer has content {root_hash}");
        }
        // Wait for new peers to show up, then try once more.
        if node.wait_for_peer(NO_PEER_TIMEOUT).await.is_none() {
            anyhow::bail!("no peers discovered within {:?}", NO_PEER_TIMEOUT);
        }
        waited = true;
    }
}

/// Peers worth asking for content: DHT providers first, then every
/// connected peer as a fallback (covers LANs where only mDNS works).
async fn candidate_peers(node: &Node, root_hash: &str) -> Vec<libp2p::PeerId> {
    let mut peers = node.find_providers(root_hash, Duration::from_secs(10)).await;
    for p in node.connected_peers().await {
        if !peers.contains(&p) {
            peers.push(p);
        }
    }
    peers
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
    let mut f = std::fs::OpenOptions::new().write(true).open(path)?;
    f.seek(SeekFrom::Start(index * manifest.chunk_size as u64))?;
    f.write_all(data)?;
    Ok(())
}
