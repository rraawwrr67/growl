//! `growl` — CLI for the stage-1 prototype.
//!
//! Commands:
//!   growl publish <FILE>            hash a file, create + register a manifest
//!   growl list                      list files known to this node
//!   growl info <ROOT_HASH>          show manifest + download progress
//!   growl verify <FILE>             re-hash a file and check it against
//!                                   its manifest (integrity self-check)
//!   growl seed                      run a P2P node serving all published files
//!   growl download <ROOT_HASH>      download a file from the swarm

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use growl_core::Manifest;
use growl_p2p::{IpfsClient, MetadataDraft, Node, NodeEvent, PublishedProduct};
use growl_store::{FileRole, Store};

#[derive(Parser)]
#[command(name = "growl", version, about = "Growl — decentralized P2P marketplace prototype")]
struct Cli {
    /// Directory for node state (SQLite db, manifests).
    /// Defaults to `./growl-data` so the prototype is self-contained.
    #[arg(long, global = true, default_value = "./growl-data")]
    data_dir: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Hash a file, create a manifest, start seeding it.
    Publish {
        /// Path to the file to publish.
        file: PathBuf,
        /// Product name this file is a release of (enables versioning).
        #[arg(long)]
        product: Option<String>,
        /// Product version number.
        #[arg(long)]
        version: Option<u64>,
        /// Use content-defined chunking (FastCDC) — enables cheap
        /// delta updates. Implied when --product is given.
        #[arg(long)]
        cdc: bool,
        /// Public title used in IPFS metadata (defaults to the file name).
        #[arg(long)]
        title: Option<String>,
        /// Public description stored in IPFS metadata.
        #[arg(long, default_value = "")]
        description: String,
        /// Searchable metadata tag; repeatable.
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// Kubo RPC endpoint. Requires --product and --version; repeatable.
        /// Use endpoints operated independently of one another.
        #[arg(long)]
        ipfs_api: Vec<String>,
        /// Confirmed pins required for each document (default: min(2, endpoints)).
        #[arg(long)]
        ipfs_write_quorum: Option<usize>,
    },
    /// Repair or extend IPFS pins without changing publication CIDs.
    Replicate {
        /// Hex root hash of an existing IPFS publication.
        root_hash: String,
        /// Independent Kubo RPC endpoint; repeatable.
        #[arg(long, required = true)]
        ipfs_api: Vec<String>,
        /// Confirmed pins required for each document (default: min(2, endpoints)).
        #[arg(long)]
        ipfs_write_quorum: Option<usize>,
    },
    /// List all files this node knows about.
    List,
    /// Show manifest and progress for one file.
    Info {
        /// Hex root hash (content ID).
        root_hash: String,
    },
    /// Re-hash a local file and verify every chunk against the manifest.
    Verify {
        /// Path to the local copy to check.
        file: PathBuf,
        /// Hex root hash of the manifest to check against.
        root_hash: String,
    },
    /// Mint test currency to an account (default: this node's peer id).
    Faucet {
        /// Amount to mint.
        #[arg(long, default_value = "1000")]
        amount: i64,
        /// Account to credit (default: this node's peer id).
        #[arg(long)]
        account: Option<String>,
    },
    /// Test purchase: split the price 90/10 (author / distribution pool).
    Buy {
        /// Hex root hash of the content.
        root_hash: String,
        /// Price in test units.
        #[arg(long, default_value = "100")]
        price: u64,
        /// Buyer account (default: "buyer").
        #[arg(long, default_value = "buyer")]
        buyer: String,
        /// Author account to credit with 90% (default: "author").
        #[arg(long, default_value = "author")]
        author: String,
    },
    /// Show receipts (proof of transfer) for a content ID.
    Ledger {
        /// Hex root hash (omit to list all).
        root_hash: Option<String>,
    },
    /// Distribute the unsettled pool of a purchase among seeders
    /// proportionally to receipt-confirmed bytes.
    Settle {
        /// Hex root hash of the purchased content.
        root_hash: String,
    },
    /// Show test-currency balances.
    Balance,
    /// Show this node's seeder profile and the local reputation leaderboard.
    Rating {
        /// Maximum number of leaderboard rows.
        #[arg(long, default_value = "20")]
        limit: u32,
    },
    /// Run a P2P node that serves every published file to the swarm.
    Seed {
        /// TCP port to listen on (0 = pick a free port).
        #[arg(long, default_value = "0")]
        port: u16,
        /// DHT bootstrap peer, e.g. /ip4/1.2.3.4/tcp/4001/p2p/<PeerId>.
        /// Can be passed multiple times.
        #[arg(long)]
        bootstrap: Vec<String>,
        /// Circuit Relay v2 address including /p2p/<PeerId>; repeatable.
        #[arg(long)]
        relay: Vec<String>,
        /// Independent indexer address including /p2p/<PeerId>; repeatable.
        #[arg(long)]
        indexer: Vec<String>,
        /// Verified TON address that receives this node's purchase rewards.
        #[arg(long)]
        ton_account: Option<String>,
        /// Disable mDNS local discovery (pure DHT mode).
        #[arg(long)]
        no_mdns: bool,
    },
    /// Search independent indexes and verify every result through IPFS.
    Search {
        /// Product, title, description, tag, author or root hash substring.
        query: String,
        /// Independent indexer address including /p2p/<PeerId>; repeatable.
        #[arg(long, required = true)]
        indexer: Vec<String>,
        /// Kubo RPC endpoint used to verify results; repeatable.
        #[arg(long, required = true)]
        ipfs_api: Vec<String>,
        #[arg(long, default_value = "20")]
        limit: u32,
        #[arg(long, default_value = "0")]
        port: u16,
        #[arg(long)]
        bootstrap: Vec<String>,
        #[arg(long)]
        relay: Vec<String>,
        #[arg(long)]
        no_mdns: bool,
    },
    /// Download a file from the swarm by its content ID.
    Download {
        /// Hex root hash (content ID) of the file.
        root_hash: String,
        /// Output path. Defaults to ./<original file name>.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// TCP port to listen on (0 = pick a free port).
        #[arg(long, default_value = "0")]
        port: u16,
        /// DHT bootstrap peer, e.g. /ip4/1.2.3.4/tcp/4001/p2p/<PeerId>.
        #[arg(long)]
        bootstrap: Vec<String>,
        /// Circuit Relay v2 address including /p2p/<PeerId>; repeatable.
        #[arg(long)]
        relay: Vec<String>,
        /// Disable mDNS local discovery (pure DHT mode).
        #[arg(long)]
        no_mdns: bool,
    },
}

fn open_store(data_dir: &std::path::Path) -> Result<Store> {
    let db = data_dir.join("state.db");
    Ok(Store::open(&db)?)
}

fn save_publication(data_dir: &std::path::Path, publication: &PublishedProduct) -> Result<PathBuf> {
    publication.validate_shape()?;
    let directory = data_dir.join("publications");
    std::fs::create_dir_all(&directory)?;
    let path = directory.join(format!("{}.json", publication.metadata.root_hash));
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, serde_json::to_vec_pretty(publication)?)?;
    std::fs::rename(&temporary, &path)?;
    Ok(path)
}

fn load_publication(data_dir: &std::path::Path, root_hash: &str) -> Result<Option<PublishedProduct>> {
    let path = data_dir.join("publications").join(format!("{root_hash}.json"));
    if !path.exists() {
        return Ok(None);
    }
    let publication: PublishedProduct = serde_json::from_slice(&std::fs::read(path)?)?;
    publication.validate_shape()?;
    if publication.metadata.root_hash != root_hash {
        anyhow::bail!("publication file root hash mismatch");
    }
    Ok(Some(publication))
}

/// Shorten a peer id for display: keep head and tail.
fn short_peer(peer: &str) -> String {
    if peer.len() <= 16 {
        peer.to_string()
    } else {
        format!("{}…{}", &peer[..8], &peer[peer.len() - 4..])
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cli = Cli::parse();
    let store = open_store(&cli.data_dir)?;
    let manifests_dir = cli.data_dir.join("manifests");

    match cli.command {
        Command::Publish {
            file,
            product,
            version,
            cdc,
            title,
            description,
            tags,
            ipfs_api,
            ipfs_write_quorum,
        } => {
            let file = file
                .canonicalize()
                .with_context(|| format!("cannot open {}", file.display()))?;
            println!("Hashing {} ...", file.display());

            let use_cdc = cdc || product.is_some();
            let manifest = if use_cdc {
                Manifest::from_file_cdc(
                    &file,
                    growl_core::CdcParams::default(),
                    product.clone(),
                    version,
                )?
            } else {
                Manifest::from_file(&file)?
            };
            let manifest_path = manifest.save_to(&manifests_dir)?;
            store.upsert_file(&manifest, FileRole::Seeding, &file)?;

            println!();
            println!("Published:  {}", manifest.name);
            if let (Some(p), Some(v)) = (&manifest.product, manifest.content_version) {
                println!("Product:    {p} v{v}");
            }
            println!("Algorithm:  {}", manifest.algo);
            println!("Size:       {} bytes", manifest.size);
            println!("Chunks:     {}", manifest.chunk_count());
            println!("Root hash:  {}", manifest.root_hash);
            println!("Manifest:   {}", manifest_path.display());

            if !ipfs_api.is_empty() {
                anyhow::ensure!(
                    manifest.product.is_some() && manifest.content_version.is_some(),
                    "--ipfs-api requires --product and --version"
                );
                let content = match ipfs_write_quorum {
                    Some(quorum) => IpfsClient::with_write_quorum(ipfs_api, quorum)?,
                    None => IpfsClient::new(ipfs_api)?,
                };
                let author_peer = growl_p2p::peer_id_at(&cli.data_dir.join("identity.key"))?
                    .parse::<libp2p::PeerId>()?;
                let publication = growl_p2p::publish_product(
                    &content,
                    &manifest,
                    &author_peer,
                    MetadataDraft {
                        title,
                        description,
                        tags,
                    },
                )
                .await?;
                let publication_path = save_publication(&cli.data_dir, &publication)?;
                println!("Manifest CID: {}", publication.metadata.manifest_cid);
                println!("Metadata CID: {}", publication.metadata_cid);
                println!(
                    "IPFS pins: at least {} of {} endpoints confirmed each document",
                    content.write_quorum(),
                    content.endpoint_count()
                );
                if content.write_quorum() == 1 {
                    println!("Warning: one pin is not durable replication; add independent endpoints and run `growl replicate`.");
                }
                println!("Publication:  {}", publication_path.display());
                println!("Start `growl seed --indexer <ADDR>` to announce it independently.");
            } else {
                println!();
                println!("Share the root hash with a peer so they can download the file.");
            }
        }

        Command::Replicate {
            root_hash,
            ipfs_api,
            ipfs_write_quorum,
        } => {
            let publication = load_publication(&cli.data_dir, &root_hash)?
                .ok_or_else(|| anyhow::anyhow!("no IPFS publication found for {root_hash}"))?;
            let entry = store.get_file(&root_hash)?;
            let manifest = Manifest::from_json(&entry.manifest_json)?;
            let content = match ipfs_write_quorum {
                Some(quorum) => IpfsClient::with_write_quorum(ipfs_api, quorum)?,
                None => IpfsClient::new(ipfs_api)?,
            };
            let verified = growl_p2p::repair_publication(&content, &publication, &manifest).await?;
            println!("Replicated and verified {}", verified.manifest.root_hash);
            println!("Manifest CID: {}", verified.publication.metadata.manifest_cid);
            println!("Metadata CID: {}", verified.publication.metadata_cid);
            println!(
                "IPFS pins: at least {} of {} endpoints confirmed each document",
                content.write_quorum(),
                content.endpoint_count()
            );
        }

        Command::List => {
            let files = store.list_files()?;
            if files.is_empty() {
                println!("No files yet. Use `growl publish <FILE>` to seed one.");
                return Ok(());
            }
            println!("{:<10} {:<8} {:<12} {} ({})", "ROLE", "CHUNKS", "SIZE", "NAME", "ROOT HASH");
            for f in files {
                let (have, total) = store.progress(&f.root_hash)?;
                println!(
                    "{:<10} {:<8} {:<12} {} ({})",
                    f.role.as_str(),
                    format!("{have}/{total}"),
                    f.size,
                    f.name,
                    f.root_hash
                );
            }
        }

        Command::Info { root_hash } => {
            let entry = store.get_file(&root_hash)?;
            let (have, total) = store.progress(&root_hash)?;
            let manifest = Manifest::from_json(&entry.manifest_json)?;

            println!("Name:       {}", entry.name);
            println!("Root hash:  {}", entry.root_hash);
            println!("Size:       {} bytes", entry.size);
            println!("Chunk size: {} bytes", entry.chunk_size);
            println!("Role:       {}", entry.role.as_str());
            println!("Progress:   {have}/{total} chunks");
            println!("Local path: {}", entry.local_path.display());
            println!("Manifest v{}", manifest.version);
        }

        Command::Verify { file, root_hash } => {
            let entry = store.get_file(&root_hash)?;
            let manifest = Manifest::from_json(&entry.manifest_json)?;
            println!(
                "Verifying {} against manifest {} ...",
                file.display(),
                &root_hash[..16]
            );

            let (size, chunks) =
                growl_core::chunk_file(&file, manifest.chunk_size as usize)?;
            anyhow::ensure!(
                size == manifest.size,
                "size mismatch: expected {}, got {}",
                manifest.size,
                size
            );
            anyhow::ensure!(
                chunks.len() as u64 == manifest.chunk_count(),
                "chunk count mismatch"
            );

            for (c, expected_hex) in chunks.iter().zip(manifest.chunk_hashes.iter()) {
                let actual = growl_core::hash_to_hex(&c.hash);
                anyhow::ensure!(
                    actual == *expected_hex,
                    "chunk {} corrupted: expected {}, got {}",
                    c.index,
                    expected_hex,
                    actual
                );
            }

            let root = growl_core::merkle_root(
                &chunks.iter().map(|c| c.hash).collect::<Vec<_>>(),
            )?;
            anyhow::ensure!(
                growl_core::hash_to_hex(&root) == manifest.root_hash,
                "merkle root mismatch"
            );

            println!("OK: all {} chunks and the Merkle root match.", chunks.len());
        }

        Command::Seed { port, bootstrap, relay, indexer, ton_account, no_mdns } => {
            let files = store.list_files()?;
            let seeding: Vec<_> = files.iter().filter(|f| f.role == FileRole::Seeding).collect();
            if seeding.is_empty() {
                println!("Nothing to seed yet. Use `growl publish <FILE>` first.");
                return Ok(());
            }
            println!("Seeding {} file(s):", seeding.len());
            for f in &seeding {
                println!("  {} ({})", f.name, &f.root_hash[..16]);
            }

            let shared = Arc::new(Mutex::new(store));
            let node = Node::start(
                shared,
                growl_p2p::NodeConfig {
                    port,
                    bootstrap,
                    relays: relay,
                    indexers: indexer.clone(),
                    mdns: !no_mdns,
                    identity_path: Some(cli.data_dir.join("identity.key")),
                    peer_cache_path: Some(cli.data_dir.join("peer-cache.json")),
                },
            )
            .await?;
            let ton = ton_account
                .map(|account| growl_payments::normalize_ton_address(&account))
                .transpose()?;
            node.set_seeder_accounts(growl_p2p::SeederAccounts { evm: None, ton });

            // DHT provider records and IPFS index announcements are independent:
            // either discovery path remains useful when the other is unavailable.
            for f in &seeding {
                node.start_providing(&f.root_hash).await;
                if indexer.is_empty() {
                    continue;
                }
                match load_publication(&cli.data_dir, &f.root_hash) {
                    Ok(Some(publication)) => {
                        for address in &indexer {
                            let indexer_peer = growl_p2p::peer_id_from_addr(address)?;
                            match node.index_product(indexer_peer, publication.clone()).await {
                                Ok(()) => println!("Indexed {} at {indexer_peer}", f.name),
                                Err(error) => eprintln!(
                                    "Indexer {indexer_peer} rejected {}: {error}; DHT seeding continues",
                                    f.name
                                ),
                            }
                        }
                    }
                    Ok(None) => eprintln!(
                        "No IPFS publication for {}; DHT provider record is still announced",
                        f.name
                    ),
                    Err(error) => eprintln!(
                        "Cannot load publication for {}: {error}; DHT seeding continues",
                        f.name
                    ),
                }
            }

            println!();
            println!("Peer ID: {}", node.peer_id);
            println!("Node is up. Press Ctrl+C to stop.");

            let mut events = node.subscribe();
            loop {
                match events.recv().await {
                    Ok(NodeEvent::Listening { address }) => {
                        println!("Listening on {address}");
                    }
                    Ok(NodeEvent::PeerDiscovered { peer }) => {
                        println!("Peer discovered: {peer}");
                    }
                    Ok(NodeEvent::PeerExpired { peer }) => {
                        println!("Peer gone: {peer}");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }

        Command::Search {
            query,
            indexer,
            ipfs_api,
            limit,
            port,
            bootstrap,
            relay,
            no_mdns,
        } => {
            let content = IpfsClient::new(ipfs_api)?;
            let node = Node::start(
                Arc::new(Mutex::new(store)),
                growl_p2p::NodeConfig {
                    port,
                    bootstrap,
                    relays: relay,
                    indexers: indexer.clone(),
                    mdns: !no_mdns,
                    identity_path: Some(cli.data_dir.join("identity.key")),
                    peer_cache_path: Some(cli.data_dir.join("peer-cache.json")),
                },
            )
            .await?;
            let mut seen = std::collections::HashSet::new();
            let mut successful_indexes = 0usize;
            let mut verified_results = 0usize;

            for address in &indexer {
                let indexer_peer = growl_p2p::peer_id_from_addr(address)?;
                match node.search_index(indexer_peer, query.clone(), limit).await {
                    Ok(products) => {
                        successful_indexes += 1;
                        for indexed in products {
                            if !seen.insert(indexed.publication.metadata_cid.clone()) {
                                continue;
                            }
                            match growl_p2p::verify_publication(&content, &indexed.publication).await {
                                Ok(verified) => {
                                    verified_results += 1;
                                    let metadata = &verified.publication.metadata;
                                    println!("{} — {} v{}", metadata.title, metadata.product, metadata.content_version);
                                    println!("  File:     {} ({} bytes)", verified.manifest.name, verified.manifest.size);
                                    println!("  Root:     {}", verified.manifest.root_hash);
                                    println!("  Metadata: {}", verified.publication.metadata_cid);
                                    println!("  Author:   {}", metadata.author_peer);
                                    if !metadata.tags.is_empty() {
                                        println!("  Tags:     {}", metadata.tags.join(", "));
                                    }
                                    println!();
                                }
                                Err(error) => eprintln!(
                                    "Rejected result {} from {indexer_peer}: {error}",
                                    indexed.publication.metadata_cid
                                ),
                            }
                        }
                    }
                    Err(error) => eprintln!("Indexer {indexer_peer} unavailable: {error}"),
                }
            }
            node.shutdown().await;
            anyhow::ensure!(successful_indexes > 0, "no independent indexer responded");
            if verified_results == 0 {
                println!("No verified products found.");
            } else {
                println!("{verified_results} verified result(s). Download by root hash with `growl download`.");
            }
        }

        Command::Download { root_hash, output, port, bootstrap, relay, no_mdns } => {
            let shared = Arc::new(Mutex::new(store));
            let node = Node::start(
                shared.clone(),
                growl_p2p::NodeConfig {
                    port,
                    bootstrap,
                    relays: relay,
                    indexers: vec![],
                    mdns: !no_mdns,
                    identity_path: Some(cli.data_dir.join("identity.key")),
                    peer_cache_path: Some(cli.data_dir.join("peer-cache.json")),
                },
            )
            .await?;
            println!("Peer ID: {}", node.peer_id);
            println!("Looking for peers with content {}...", &root_hash[..16.min(root_hash.len())]);

            // Determine the output path: explicit, or the name from the manifest
            // once we have it. download_file resolves the manifest itself; for
            // the default name we peek at the store first, fall back to the hash.
            let output = match output {
                Some(p) => p,
                None => {
                    let name = {
                        let guard = shared.lock().unwrap();
                        guard
                            .get_file(&root_hash)
                            .ok()
                            .and_then(|e| Manifest::from_json(&e.manifest_json).ok())
                            .map(|m| m.name)
                    };
                    PathBuf::from(name.unwrap_or_else(|| format!("{}.bin", &root_hash[..16])))
                }
            };

            let started = std::time::Instant::now();
            let summary = growl_p2p::download_file(&node, &shared, &root_hash, &output, |p| {
                println!("Progress: {}/{} chunks", p.chunks_have, p.chunks_total);
            })
            .await?;

            println!();
            println!(
                "Done: {} ({} bytes in {:?})",
                summary.path.display(),
                std::fs::metadata(&summary.path)?.len(),
                started.elapsed()
            );
            println!(
                "Reused locally: {} bytes · Downloaded: {} bytes",
                summary.bytes_reused, summary.bytes_fetched
            );
            node.shutdown().await;
        }

        Command::Faucet { amount, account } => {
            // Default account: this node's identity (peer id).
            let account = match account {
                Some(a) => a,
                None => growl_p2p::peer_id_at(&cli.data_dir.join("identity.key"))?,
            };
            store.credit(&account, amount)?;
            println!("Minted {amount} to {account}");
            println!("Balance: {}", store.balance(&account)?);
        }

        Command::Buy { root_hash, price, buyer, author } => {
            let (author_share, pool) = growl_econ::split_price(price);
            let id = store.record_purchase(&root_hash, &buyer, price, author_share, pool)?;
            store.credit(&author, author_share as i64)?;
            println!("Purchase #{id} recorded:");
            println!("  Content:  {}...", &root_hash[..16.min(root_hash.len())]);
            println!("  Price:    {price}");
            println!("  Author:   {author_share} (90%) -> credited to '{author}'");
            println!("  Pool:     {pool} (10%) -> locked until `growl settle`");
            println!("  Buyer:    '{buyer}' balance is now {}", store.balance(&buyer)?);
        }

        Command::Ledger { root_hash } => {
            let roots: Vec<String> = match root_hash {
                Some(r) => vec![r],
                None => store.list_files()?.into_iter().map(|f| f.root_hash).collect(),
            };
            let mut any = false;
            for root in roots {
                let receipts = store.receipts_for(&root)?;
                if receipts.is_empty() {
                    continue;
                }
                any = true;
                println!("Content {}...", &root[..16.min(root.len())]);
                println!("  {:>6} {:>10} {:>8} {:>9}  {}", "CHUNK", "BYTES", "DIR", "SEEDER", "DOWNLOADER");
                for r in receipts {
                    println!(
                        "  {:>6} {:>10} {:>8} {:>9}  {}",
                        r.chunk_index,
                        r.bytes,
                        r.direction.as_str(),
                        short_peer(&r.seeder_peer),
                        short_peer(&r.downloader_peer),
                    );
                }
            }
            if !any {
                println!("No receipts yet. Receipts appear when chunks are downloaded.");
            }
        }

        Command::Settle { root_hash } => {
            let purchase = store
                .unsettled_purchase(&root_hash)?
                .ok_or_else(|| anyhow::anyhow!("no unsettled purchase for this content"))?;
            let contribs = store.contributions(&root_hash)?;
            if contribs.is_empty() {
                println!("No received receipts yet — nothing to distribute.");
                return Ok(());
            }
            let pairs: Vec<(String, u64)> = contribs
                .iter()
                .map(|c| (c.seeder_peer.clone(), c.bytes))
                .collect();
            let payouts = growl_econ::distribute_pool(purchase.pool, &pairs);

            let with_bytes: Vec<(String, u64, u64)> = payouts
                .iter()
                .map(|(peer, amount)| {
                    let bytes = pairs.iter().find(|(p, _)| p == peer).map(|(_, b)| *b).unwrap_or(0);
                    (peer.clone(), bytes, *amount)
                })
                .collect();
            store.settle_purchase(purchase.id, &with_bytes)?;

            println!(
                "Settled purchase #{} (pool {}):",
                purchase.id, purchase.pool
            );
            let mut total = 0u64;
            for (peer, bytes, amount) in &with_bytes {
                println!("  {} -> {} units ({} bytes served)", short_peer(peer), amount, bytes);
                total += amount;
            }
            println!(
                "  remainder stays in pool: {}",
                purchase.pool - total
            );
        }

        Command::Balance => {
            let balances = store.all_balances()?;
            if balances.is_empty() {
                println!("No balances yet. Use `growl faucet` to mint test units.");
                return Ok(());
            }
            println!("{:<60} {:>10}", "ACCOUNT", "BALANCE");
            for (account, balance) in balances {
                println!("{:<60} {:>10}", account, balance);
            }
        }

        Command::Rating { limit } => {
            let peer = growl_p2p::peer_id_at(&cli.data_dir.join("identity.key"))?;
            let profile = store.seeder_profile(&peer)?;
            println!("Seeder profile: {peer}");
            println!("  Bonus balance: {}", profile.bonus_balance);
            println!("  Rating:        {}/1000", profile.rating);
            println!("  Reliability:   {}%", profile.success_rate);
            println!("  Availability:  {}%", profile.availability);
            println!("  Speed:         {} bytes/s", profile.speed_bps);
            println!("  Completed:     {} seeds", profile.completed_seeds);
            println!("  Failures:      {} failed, {} interrupted", profile.failed_transfers, profile.interrupted_transfers);
            println!("  Useful for:    {} distinct downloaders", profile.unique_downloaders);
            println!("  Newcomer:      {}", if profile.is_newcomer { "yes (exploration eligible)" } else { "no" });
            println!("  Reward points: {}", profile.reputation);
            println!("  Confirmed:     {} bytes", profile.confirmed_bytes);
            println!(
                "  Today:         {} bytes, +{} bonus, +{} reputation",
                profile.today_bytes, profile.today_bonus, profile.today_reputation
            );
            println!(
                "  Rank:          {}",
                profile.rank.map_or("unranked".into(), |r| r.to_string())
            );
            println!();
            let board = store.leaderboard(limit)?;
            if board.is_empty() {
                println!("No rated seeders yet. Verified transfers will appear here.");
            } else {
                println!("{:<5} {:<60} {:>12} {:>10} {:>16}", "RANK", "SEEDER", "BONUSES", "RATING", "BYTES");
                for row in board {
                    println!(
                        "{:<5} {:<60} {:>12} {:>10} {:>16}",
                        row.rank, row.peer, row.bonus_balance, row.rating, row.confirmed_bytes
                    );
                }
            }
        }
    }

    Ok(())
}
