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
use growl_p2p::{Node, NodeEvent};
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
    /// Run a P2P node that serves every published file to the swarm.
    Seed {
        /// TCP port to listen on (0 = pick a free port).
        #[arg(long, default_value = "0")]
        port: u16,
        /// DHT bootstrap peer, e.g. /ip4/1.2.3.4/tcp/4001/p2p/<PeerId>.
        /// Can be passed multiple times.
        #[arg(long)]
        bootstrap: Vec<String>,
        /// Disable mDNS local discovery (pure DHT mode).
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
        /// Disable mDNS local discovery (pure DHT mode).
        #[arg(long)]
        no_mdns: bool,
    },
}

fn open_store(data_dir: &std::path::Path) -> Result<Store> {
    let db = data_dir.join("state.db");
    Ok(Store::open(&db)?)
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
        Command::Publish { file } => {
            let file = file
                .canonicalize()
                .with_context(|| format!("cannot open {}", file.display()))?;
            println!("Hashing {} ...", file.display());

            let manifest = Manifest::from_file(&file)?;
            let manifest_path = manifest.save_to(&manifests_dir)?;
            store.upsert_file(&manifest, FileRole::Seeding, &file)?;

            println!();
            println!("Published:  {}", manifest.name);
            println!("Size:       {} bytes", manifest.size);
            println!("Chunks:     {} x {} bytes", manifest.chunk_count(), manifest.chunk_size);
            println!("Root hash:  {}", manifest.root_hash);
            println!("Manifest:   {}", manifest_path.display());
            println!();
            println!("Share the root hash with a peer so they can download the file.");
        }

        Command::List => {
            let files = store.list_files()?;
            if files.is_empty() {
                println!("No files yet. Use `growl publish <FILE>` to seed one.");
                return Ok(());
            }
            println!("{:<10} {:<8} {:<12} {}", "ROLE", "CHUNKS", "SIZE", "NAME (root hash)");
            for f in files {
                let (have, total) = store.progress(&f.root_hash)?;
                println!(
                    "{:<10} {:<8} {:<12} {} ({})",
                    f.role.as_str(),
                    format!("{have}/{total}"),
                    f.size,
                    f.name,
                    &f.root_hash[..16]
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

        Command::Seed { port, bootstrap, no_mdns } => {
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
                growl_p2p::NodeConfig { port, bootstrap, mdns: !no_mdns },
            )
            .await?;

            // Announce every seeded file in the DHT.
            for f in &seeding {
                node.start_providing(&f.root_hash).await;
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

        Command::Download { root_hash, output, port, bootstrap, no_mdns } => {
            let shared = Arc::new(Mutex::new(store));
            let node = Node::start(
                shared.clone(),
                growl_p2p::NodeConfig { port, bootstrap, mdns: !no_mdns },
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
            let path = growl_p2p::download_file(&node, &shared, &root_hash, &output, |p| {
                println!("Progress: {}/{} chunks", p.chunks_have, p.chunks_total);
            })
            .await?;

            println!();
            println!(
                "Done: {} ({} bytes in {:?})",
                path.display(),
                std::fs::metadata(&path)?.len(),
                started.elapsed()
            );
            node.shutdown().await;
        }
    }

    Ok(())
}
