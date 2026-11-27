use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use growl_p2p::{run_bootstrap, BootstrapConfig};

/// Independent Growl Kademlia bootstrap node.
#[derive(Parser)]
#[command(name = "growl-bootstrap", version, about = "Independent Growl DHT bootstrap node")]
struct Args {
    #[arg(long, default_value_t = 4002)]
    port: u16,

    #[arg(long, default_value = "./growl-bootstrap-data/identity.key")]
    identity_path: PathBuf,

    /// Public multiaddr without /p2p/<PeerId>; repeatable.
    #[arg(long)]
    external_address: Vec<String>,

    /// Existing bootstrap multiaddr with /p2p/<PeerId>; repeatable.
    #[arg(long)]
    bootstrap: Vec<String>,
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
    run_bootstrap(BootstrapConfig {
        port: args.port,
        identity_path: Some(args.identity_path),
        external_addresses: args.external_address,
        bootstrap: args.bootstrap,
    })
    .await
}
