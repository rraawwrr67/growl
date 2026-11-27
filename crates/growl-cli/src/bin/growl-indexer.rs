use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use growl_p2p::{run_indexer, IndexerConfig};

/// Independent, verifying Growl product indexer.
#[derive(Parser)]
#[command(name = "growl-indexer", version, about = "Independent Growl IPFS product indexer")]
struct Args {
    #[arg(long, default_value_t = 4003)]
    port: u16,

    #[arg(long, default_value = "./growl-indexer-data/identity.key")]
    identity_path: PathBuf,

    #[arg(long, default_value = "./growl-indexer-data/index.db")]
    database_path: PathBuf,

    /// Kubo RPC endpoint, for example http://127.0.0.1:5001; repeatable.
    #[arg(long, required = true)]
    ipfs_api: Vec<String>,

    /// Existing bootstrap multiaddr with /p2p/<PeerId>; repeatable.
    #[arg(long)]
    bootstrap: Vec<String>,

    /// Public multiaddr without /p2p/<PeerId>; repeatable.
    #[arg(long)]
    external_address: Vec<String>,

    #[arg(long, default_value_t = 16)]
    max_concurrent_publications: usize,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();
    let args = Args::parse();
    run_indexer(IndexerConfig {
        port: args.port,
        identity_path: Some(args.identity_path),
        database_path: args.database_path,
        ipfs_api: args.ipfs_api,
        bootstrap: args.bootstrap,
        external_addresses: args.external_address,
        max_concurrent_publications: args.max_concurrent_publications,
    })
    .await
}
