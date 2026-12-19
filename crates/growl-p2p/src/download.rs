//! Swarm downloader: fetch a manifest, then pull chunks from every
//! available peer in parallel, verify each one, and resume from SQLite
//! state after a restart.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::stream::{FuturesUnordered, StreamExt};
use tracing::{debug, info, warn};

use growl_core::{chunker::verify_chunk, hash_from_hex, merkle::build_proof, Manifest};
use growl_econ::{prioritize_candidates, Receipt, ReputationPolicy, TransferAttestation};
use growl_payments::{DownloadCompletion, PaymentNetwork, PaymentStatus, PaymentStore};
use growl_store::reputation::TransferFailure;
use growl_store::FileRole;

use crate::node::{Node, SharedStore};

pub type SharedPaymentStore = Arc<Mutex<PaymentStore>>;

/// Purchase context for automatic dual-signed transfer settlement.
#[derive(Clone)]
pub struct Web3Download {
    pub payments: SharedPaymentStore,
    pub profile_id: String,
    pub purchase_id: String,
    pub network: PaymentNetwork,
}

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
    /// Monetary attestations durably queued after both parties signed.
    pub web3_confirmations: u64,
    /// Transfers whose monetary attestation failed; file data remains valid.
    pub web3_confirmation_failures: u64,
    /// Commitment of the single off-chain aggregate report, if one was prepared.
    pub web3_report_root: Option<String>,
    /// Verified publisher origin, or None for a legacy unsigned manifest.
    pub publisher: Option<growl_core::PublisherVerification>,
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
    on_progress: impl FnMut(DownloadProgress),
) -> anyhow::Result<DownloadSummary> {
    download_file_with_web3(node, store, root_hash, output, None, on_progress).await
}

/// Download with an optional confirmed purchase and automatic settlement queueing.
pub async fn download_file_with_web3(
    node: &Node,
    store: &SharedStore,
    root_hash: &str,
    output: &Path,
    web3: Option<Web3Download>,
    mut on_progress: impl FnMut(DownloadProgress),
) -> anyhow::Result<DownloadSummary> {
    if let Some(context) = &web3 {
        let purchase = {
            let payments = context.payments.lock().map_err(|error| anyhow::anyhow!(error.to_string()))?;
            payments.get_purchase(&context.purchase_id, &context.profile_id)
        }?;
        anyhow::ensure!(purchase.status == PaymentStatus::Confirmed, "purchase is not confirmed");
        anyhow::ensure!(purchase.product_id == root_hash, "purchase belongs to another product");
        anyhow::ensure!(purchase.network == context.network, "purchase network mismatch");
    }

    // 1. Obtain the manifest (locally or from the swarm).
    let manifest = match load_local_manifest(store, root_hash) {
        Some(m) => m,
        None => fetch_manifest(node, store, root_hash, NO_PEER_TIMEOUT).await?,
    };

    let publisher = manifest.verify_publisher()?;
    info!(
        "downloading {} ({} bytes, {} chunks, publisher origin: {})",
        manifest.name,
        manifest.size,
        manifest.chunk_count(),
        if publisher.is_some() { "signature verified" } else { "legacy unsigned" },
    );

    let existing = store.lock().unwrap().get_file(root_hash).ok();
    if let Some(entry) = existing.filter(|entry| entry.role == FileRole::Seeding) {
        anyhow::ensure!(
            local_file_is_verified(&entry.local_path, &manifest),
            "existing local copy failed integrity verification"
        );
        on_progress(DownloadProgress {
            chunks_have: manifest.chunk_count(),
            chunks_total: manifest.chunk_count(),
        });
        info!("using the verified local copy; no network transfer is needed");
        return Ok(DownloadSummary {
            path: entry.local_path,
            bytes_reused: manifest.size,
            bytes_fetched: 0,
            web3_confirmations: 0,
            web3_confirmation_failures: 0,
            web3_report_root: None,
            publisher,
        });
    }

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
    let mut web3_confirmations: u64 = 0;
    let mut web3_confirmation_failures: u64 = 0;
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
                            if let Some(queued) = issue_receipt(
                                node,
                                store,
                                &manifest,
                                index,
                                peer,
                                data.len() as u64,
                                web3.as_ref(),
                            )
                            .await
                            {
                                if queued {
                                    web3_confirmations += 1;
                                } else {
                                    web3_confirmation_failures += 1;
                                }
                            }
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
    let web3_report_root = if let Some(context) = &web3 {
        let prepared = {
            let payments = context.payments.lock().map_err(|error| anyhow::anyhow!(error.to_string()))?;
            payments.prepare_settlement_report(
                &context.profile_id,
                &context.purchase_id,
                &manifest,
                DownloadCompletion::Completed,
                false,
                growl_payments::now_ms()?,
            )
        };
        match prepared {
            Ok(report) => Some(report.report_root),
            Err(error) => {
                warn!("download is complete, but aggregate report is not ready: {error}");
                None
            }
        }
    } else {
        None
    };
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
        web3_confirmations,
        web3_confirmation_failures,
        web3_report_root,
        publisher,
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

fn local_file_is_verified(path: &Path, manifest: &Manifest) -> bool {
    (0..manifest.chunk_count()).all(|index| {
        let Some(data) = read_local_chunk(path, manifest, index) else { return false };
        let Ok(expected) = hash_from_hex(&manifest.chunk_hashes[index as usize]) else { return false };
        verify_chunk(index, &data, &expected).is_ok()
    })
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
/// Web3 mode returns whether a dual-signed attestation reached the durable queue.
async fn issue_receipt(
    node: &Node,
    store: &SharedStore,
    manifest: &Manifest,
    index: u64,
    seeder: libp2p::PeerId,
    bytes: u64,
    web3: Option<&Web3Download>,
) -> Option<bool> {
    let draft = growl_econ::ReceiptDraft {
        root_hash: manifest.root_hash.clone(),
        chunk_index: index,
        chunk_hash: manifest.chunk_hashes[index as usize].clone(),
        bytes,
        seeder_peer: seeder.to_string(),
        timestamp_ms: growl_econ::now_ms(),
    };
    let receipt = match Receipt::sign(draft, node.identity()) {
        Ok(receipt) => receipt,
        Err(_) => {
            warn!("failed to sign receipt for chunk {index}");
            return web3.map(|_| false);
        }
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
    match web3 {
        Some(context) => Some(settle_transfer(node, context, manifest, seeder, receipt).await),
        None => {
            node.submit_receipt(seeder, receipt).await;
            None
        }
    }
}

async fn settle_transfer(
    node: &Node,
    context: &Web3Download,
    manifest: &Manifest,
    seeder: libp2p::PeerId,
    receipt: Receipt,
) -> bool {
    let result = async {
        let attestation = node
            .submit_transfer_receipt(
                seeder,
                receipt.clone(),
                context.purchase_id.clone(),
                context.network,
            )
            .await?;
        countersign_and_record(context, manifest, attestation, &receipt, node.identity())
    }
    .await;
    match result {
        Ok(()) => {
            debug!("Web3 transfer confirmation queued for chunk {}", receipt.chunk_index);
            true
        }
        Err(error) => {
            warn!("Web3 confirmation failed for chunk {}: {error}", receipt.chunk_index);
            false
        }
    }
}

/// Bind the response to the exact request before adding the buyer's final signature.
fn countersign_and_record(
    context: &Web3Download,
    manifest: &Manifest,
    mut attestation: TransferAttestation,
    expected_receipt: &Receipt,
    downloader: &libp2p::identity::Keypair,
) -> Result<(), String> {
    if attestation.purchase_id != context.purchase_id.to_ascii_lowercase()
        || attestation.receipt.signing_bytes() != expected_receipt.signing_bytes()
    {
        return Err("seeder response does not match the requested purchase or receipt".into());
    }
    attestation.countersign(downloader).map_err(|error| error.to_string())?;
    let leaves = manifest
        .chunk_hashes
        .iter()
        .map(|hash| hash_from_hex(hash).map_err(|error| error.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let proof = build_proof(&leaves, expected_receipt.chunk_index).map_err(|error| error.to_string())?;
    let payments = context.payments.lock().map_err(|error| error.to_string())?;
    payments
        .record_transfer_confirmation(
            &context.profile_id,
            manifest,
            &proof,
            &attestation,
            growl_econ::now_ms(),
        )
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn load_local_manifest(store: &SharedStore, root_hash: &str) -> Option<Manifest> {
    let store = store.lock().unwrap();
    let entry = store.get_file(root_hash).ok()?;
    let manifest = Manifest::from_json(&entry.manifest_json).ok()?;
    manifest.validate().ok()?;
    Some(manifest)
}

/// Ask known providers for the manifest, retrying until `deadline`.
/// Peers may be known but not yet connected, or may transiently fail —
/// so we retry the whole candidate set until the timeout elapses.
async fn fetch_manifest(
    node: &Node,
    store: &SharedStore,
    root_hash: &str,
    timeout: Duration,
) -> anyhow::Result<Manifest> {
    info!("fetching manifest for {root_hash}");
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let peers = candidate_peers(node, store, root_hash, 0).await;
        for peer in &peers {
            match node.get_manifest(*peer, root_hash).await {
                Ok(Some(m)) => {
                    if m.root_hash != root_hash {
                        debug!("{peer} sent a manifest with the wrong root hash");
                        continue;
                    }
                    if let Err(error) = m.validate() {
                        debug!("{peer} sent an invalid manifest: {error}");
                        continue;
                    }
                    return Ok(m);
                }
                Ok(None) => debug!("{peer} does not have {root_hash}"),
                Err(e) => debug!("manifest request to {peer} failed: {e}"),
            }
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!("no peer has a valid manifest for content {root_hash} within {timeout:?}");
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

#[cfg(test)]
mod tests {
    use growl_auth::{Profile, WalletIdentity, WalletNetwork};
    use growl_core::{merkle_root, sha256};
    use growl_econ::{ReceiptDraft};
    use growl_payments::{PaymentConfig, PaymentProduct, Verification};
    use growl_store::Store;
    use libp2p::identity::Keypair;

    use super::*;

    #[test]
    fn countersign_binds_the_response_and_queues_each_chunk_once() {
        let buyer = Keypair::generate_ed25519();
        let seeder = Keypair::generate_ed25519();
        let payments = Arc::new(Mutex::new(PaymentStore::open_in_memory().unwrap()));
        let profile = Profile {
            id: "profile-a".into(),
            created_at_ms: 1,
            settings: serde_json::json!({}),
            wallets: vec![WalletIdentity {
                network: WalletNetwork::Evm,
                address: format!("0x{}", "11".repeat(20)),
                chain_id: 8453,
                created_at_ms: 1,
                last_verified_ms: 1,
            }],
        };
        let leaves: Vec<_> = (0..3u64).map(|index| sha256(&index.to_be_bytes())).collect();
        let root = growl_core::hash_to_hex(&merkle_root(&leaves).unwrap());
        let manifest = Manifest {
            version: 1,
            name: "product.bin".into(),
            size: 12,
            chunk_size: 4,
            chunk_hashes: leaves.iter().map(growl_core::hash_to_hex).collect(),
            root_hash: root.clone(),
            algo: "fixed".into(),
            product: None,
            content_version: None,
            price_usd_micros: None,
            cover: None,
            entry_path: None,
            chunk_lengths: vec![],
            product_type: None,
            platforms: vec![],
            publisher: None,
        };
        let config = PaymentConfig {
            evm_payment_contract: Some(format!("0x{}", "33".repeat(20))),
            evm_seller_address: Some(format!("0x{}", "55".repeat(20))),
            ..PaymentConfig::default()
        };
        let product = PaymentProduct {
            root_hash: root,
            title: "Product".into(),
            price_usd_micros: 100_000_000,
        };
        let purchase = {
            let payments = payments.lock().unwrap();
            let purchase = payments
                .create_purchase(
                    &profile, &product, PaymentNetwork::Evm, &profile.wallets[0].address, &config,
                )
                .unwrap();
            payments
                .bind_purchase_peer(&purchase.id, &profile.id, &buyer.public().to_peer_id().to_string())
                .unwrap();
            let transaction = format!("0x{}", "77".repeat(32));
            payments.record_submission(&purchase.id, &profile.id, &transaction).unwrap();
            payments
                .apply_verification(
                    &purchase.id,
                    &profile.id,
                    Verification::Confirmed {
                        tx_hash: transaction,
                        block_number: Some(100),
                        confirmations: 5,
                    },
                )
                .unwrap();
            purchase
        };
        let context = Web3Download {
            payments,
            profile_id: profile.id,
            purchase_id: purchase.id.clone(),
            network: PaymentNetwork::Evm,
        };
        let receipt = |index| {
            Receipt::sign(
                ReceiptDraft {
                    root_hash: manifest.root_hash.clone(),
                    chunk_index: index,
                    chunk_hash: manifest.chunk_hashes[index as usize].clone(),
                    bytes: 4,
                    seeder_peer: seeder.public().to_peer_id().to_string(),
                    timestamp_ms: growl_econ::now_ms(),
                },
                &buyer,
            )
            .unwrap()
        };
        let expected_receipt = receipt(0);
        let account = format!("0x{}", "88".repeat(20));
        let mismatched = TransferAttestation::co_sign(
            purchase.id.clone(),
            receipt(1),
            account.clone(),
            &seeder,
        )
        .unwrap();
        assert!(countersign_and_record(
            &context,
            &manifest,
            mismatched,
            &expected_receipt,
            &buyer,
        )
        .is_err());

        let attestation = TransferAttestation::co_sign(
            purchase.id,
            expected_receipt.clone(),
            account,
            &seeder,
        )
        .unwrap();
        countersign_and_record(
            &context,
            &manifest,
            attestation.clone(),
            &expected_receipt,
            &buyer,
        )
        .unwrap();
        countersign_and_record(&context, &manifest, attestation, &expected_receipt, &buyer).unwrap();

        let report = context
            .payments
            .lock()
            .unwrap()
            .prepare_settlement_report(
                &context.profile_id,
                &context.purchase_id,
                &manifest,
                DownloadCompletion::ExpiredPartial,
                false,
                growl_payments::now_ms().unwrap() + growl_payments::DOWNLOAD_SETTLEMENT_WINDOW_MS,
            )
            .unwrap();
        assert_eq!(report.receipts.len(), 1);
        assert_eq!(report.receipts[0].chunk_hash, manifest.chunk_hashes[0]);
    }

    #[tokio::test]
    async fn three_p2p_seeders_create_899_offchain_receipts_and_one_report() {
        let directory = std::env::temp_dir().join(format!(
            "growl-three-seeders-{}-{}", std::process::id(), growl_econ::now_ms(),
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let source = directory.join("game.bin");
        let payload = (0..899 * 4).map(|index| (index % 251) as u8).collect::<Vec<_>>();
        std::fs::write(&source, &payload).unwrap();
        let mut manifest = Manifest::from_file_with_chunk_size(&source, 4).unwrap();
        manifest.product = Some("game".into());
        manifest.content_version = Some(1);
        let report_path = std::env::var("GROWL_TESTNET_REPORT").ok();
        let network = if report_path.is_some() { PaymentNetwork::Ton } else { PaymentNetwork::Evm };
        let buyer_address = std::env::var("GROWL_TESTNET_BUYER")
            .unwrap_or_else(|_| format!("0:{}", "11".repeat(32)));
        let seeder_accounts = ["77", "88", "99"].map(|value| {
            std::env::var(match value { "77" => "GROWL_TESTNET_SEEDER_A", "88" => "GROWL_TESTNET_SEEDER_B",
                _ => "GROWL_TESTNET_SEEDER_C" }).unwrap_or_else(|_| format!("0:{}", value.repeat(32)))
        });
        let mut nodes: Vec<Node> = Vec::new();
        let mut ports = Vec::new();
        for _ in 0..3 {
            ports.push(std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port());
        }
        for index in 0..3 {
            let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
            store.lock().unwrap().upsert_file(&manifest, FileRole::Seeding, &source).unwrap();
            let bootstrap = if index == 0 { vec![] } else { vec![format!(
                "/ip4/127.0.0.1/tcp/{}/p2p/{}", ports[0], nodes[0].peer_id,
            )] };
            let node = Node::start(store, crate::NodeConfig {
                port: ports[index], bootstrap, mdns: false, ..crate::NodeConfig::default()
            }).await.unwrap();
            node.set_seeder_accounts(crate::SeederAccounts {
                evm: (network == PaymentNetwork::Evm)
                    .then(|| format!("0x{}", hex::encode([0x88 + index as u8; 20]))),
                ton: (network == PaymentNetwork::Ton).then(|| seeder_accounts[index].clone()),
            });
            node.start_providing(&manifest.root_hash).await;
            nodes.push(node);
        }
        let buyer_store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        let buyer_node = Node::start(buyer_store.clone(), crate::NodeConfig {
            bootstrap: vec![format!("/ip4/127.0.0.1/tcp/{}/p2p/{}", ports[0], nodes[0].peer_id)],
            mdns: false, ..crate::NodeConfig::default()
        }).await.unwrap();
        buyer_node.wait_for_peer(Duration::from_secs(10)).await;

        let payments = Arc::new(Mutex::new(PaymentStore::open_in_memory().unwrap()));
        let profile = Profile {
            id: "profile-p2p".into(), created_at_ms: 1, settings: serde_json::json!({}),
            wallets: vec![WalletIdentity {
                network: match network { PaymentNetwork::Evm => WalletNetwork::Evm, PaymentNetwork::Ton => WalletNetwork::Ton },
                address: if network == PaymentNetwork::Ton { buyer_address.clone() } else { format!("0x{}", "11".repeat(20)) },
                chain_id: if network == PaymentNetwork::Ton { -3 } else { 8453 },
                created_at_ms: 1, last_verified_ms: 1,
            }],
        };
        let config = PaymentConfig {
            evm_payment_contract: Some(format!("0x{}", "33".repeat(20))),
            evm_seller_address: Some(format!("0x{}", "55".repeat(20))),
            ton_payment_contract: Some(format!("0:{}", "33".repeat(32))),
            ton_seller_address: Some(buyer_address.clone()),
            ton_chain_id: -3,
            ton_asset: growl_payments::TonAsset::NativeTon,
            ..PaymentConfig::default()
        };
        let product = PaymentProduct {
            root_hash: manifest.root_hash.clone(), title: "Product".into(),
            price_usd_micros: if network == PaymentNetwork::Ton { 10_000_000 } else { 100_000_000 },
        };
        let purchase = payments.lock().unwrap().create_purchase(
            &profile, &product, network, &profile.wallets[0].address, &config,
        ).unwrap();
        {
            let store = payments.lock().unwrap();
            store.bind_purchase_peer(&purchase.id, &profile.id, &buyer_node.peer_id.to_string()).unwrap();
            let transaction = if network == PaymentNetwork::Ton {
                "te6ccgEBAQEAAgAAAA==".to_owned()
            } else {
                format!("0x{}", "77".repeat(32))
            };
            store.record_submission(&purchase.id, &profile.id, &transaction).unwrap();
            store.apply_verification(&purchase.id, &profile.id, Verification::Confirmed {
                tx_hash: transaction, block_number: Some(100), confirmations: 5,
            }).unwrap();
        }
        let context = Web3Download {
            payments: payments.clone(), profile_id: profile.id.clone(),
            purchase_id: purchase.id.clone(), network,
        };
        let output = directory.join("downloaded.bin");
        let summary = tokio::time::timeout(Duration::from_secs(120), download_file_with_web3(
            &buyer_node, &buyer_store, &manifest.root_hash, &output, Some(context), |_| {},
        )).await.unwrap().unwrap();
        assert_eq!(summary.web3_confirmations, 899);
        assert_eq!(summary.web3_confirmation_failures, 0);
        let evidence = payments.lock().unwrap()
            .export_settlement_evidence(&profile.id, &purchase.id).unwrap();
        assert_eq!(evidence.report.receipts.len(), 899);
        assert_eq!(evidence.report.seeders.len(), 3);
        growl_payments::verify_settlement_evidence(&manifest, &evidence).unwrap();
        if let Some(path) = report_path {
            std::fs::write(path, serde_json::to_vec_pretty(&evidence).unwrap()).unwrap();
        }

        buyer_node.shutdown().await;
        for node in nodes { node.shutdown().await; }
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn downloader_rejects_forged_publisher_and_downloads_valid_release() {
        let directory = std::env::temp_dir().join(format!(
            "growl-publisher-download-{}",
            Keypair::generate_ed25519().public().to_peer_id(),
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let source = directory.join("game.bin");
        let payload = b"signed game payload";
        std::fs::write(&source, payload).unwrap();
        let key = growl_core::PublisherKeypair::generate();
        let profile = key
            .sign_profile(growl_core::ProfileDraft {
                display_name: "Independent Studio".into(),
                description: String::new(),
                external_links: vec![],
                created_at_ms: 1,
            })
            .unwrap();
        let signed = Manifest::from_file_with_chunk_size(&source, 4)
            .unwrap()
            .sign_release(&key, profile, 2, None)
            .unwrap();
        let mut forged = signed.clone();
        forged.cover = Some("data:image/png;base64,forged".into());

        let seeder_store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        seeder_store
            .lock()
            .unwrap()
            .upsert_file(&forged, FileRole::Seeding, &source)
            .unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let seeder = Node::start(
            seeder_store.clone(),
            crate::NodeConfig {
                port,
                mdns: false,
                ..crate::NodeConfig::default()
            },
        )
        .await
        .unwrap();
        seeder.start_providing(&signed.root_hash).await;
        let buyer_store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        let buyer = Node::start(
            buyer_store.clone(),
            crate::NodeConfig {
                bootstrap: vec![format!("/ip4/127.0.0.1/tcp/{port}/p2p/{}", seeder.peer_id)],
                mdns: false,
                ..crate::NodeConfig::default()
            },
        )
        .await
        .unwrap();
        buyer.wait_for_peer(Duration::from_secs(10)).await;

        let rejected = fetch_manifest(
            &buyer,
            &buyer_store,
            &signed.root_hash,
            Duration::from_millis(500),
        )
        .await;
        assert!(rejected.is_err());

        seeder_store
            .lock()
            .unwrap()
            .upsert_file(&signed, FileRole::Seeding, &source)
            .unwrap();
        let output = directory.join("downloaded.bin");
        let summary = tokio::time::timeout(
            Duration::from_secs(30),
            download_file(&buyer, &buyer_store, &signed.root_hash, &output, |_| {}),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(std::fs::read(output).unwrap(), payload);
        assert_eq!(
            summary.publisher.unwrap().publisher_id,
            key.publisher_id(),
        );

        buyer.shutdown().await;
        seeder.shutdown().await;
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn local_copy_must_match_every_manifest_chunk() {
        let leaves = vec![sha256(b"abcd"), sha256(b"efgh")];
        let manifest = Manifest {
            version: 1,
            name: "local.bin".into(),
            size: 8,
            chunk_size: 4,
            chunk_hashes: leaves.iter().map(growl_core::hash_to_hex).collect(),
            root_hash: growl_core::hash_to_hex(&merkle_root(&leaves).unwrap()),
            algo: "fixed".into(),
            product: None,
            content_version: None,
            price_usd_micros: None,
            cover: None,
            entry_path: None,
            chunk_lengths: vec![],
            product_type: None,
            platforms: vec![],
            publisher: None,
        };
        let path = std::env::temp_dir().join(format!(
            "growl-local-copy-{}",
            Keypair::generate_ed25519().public().to_peer_id(),
        ));
        std::fs::write(&path, b"abcdefgh").unwrap();
        assert!(local_file_is_verified(&path, &manifest));
        std::fs::write(&path, b"abcdWXYZ").unwrap();
        assert!(!local_file_is_verified(&path, &manifest));
        std::fs::remove_file(path).unwrap();
    }
}
