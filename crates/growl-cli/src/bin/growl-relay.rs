use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use clap::Parser;
use growl_p2p::{run_relay, RelayConfig};

/// Dedicated Growl Circuit Relay v2 server.
#[derive(Parser)]
#[command(name = "growl-relay", version, about = "Resource-limited Growl Circuit Relay v2 server")]
struct Args {
    /// TCP port to listen on.
    #[arg(long, default_value_t = 4001)]
    port: u16,

    /// Path to this relay's persistent identity key.
    #[arg(long, default_value = "./growl-relay-data/identity.key")]
    identity_path: PathBuf,

    /// Public multiaddr without /p2p/<PeerId>; can be passed multiple times.
    #[arg(long)]
    external_address: Vec<String>,

    /// Any existing DHT member with /p2p/<PeerId>; repeatable.
    #[arg(long)]
    bootstrap: Vec<String>,

    #[arg(long, default_value_t = 64)]
    max_reservations: usize,

    #[arg(long, default_value_t = 16)]
    max_circuits: usize,

    #[arg(long, default_value_t = 2)]
    max_circuits_per_peer: usize,

    /// Reservation lifetime in seconds.
    #[arg(long, default_value_t = 1800)]
    reservation_duration_secs: u64,

    /// Maximum lifetime of one relayed circuit in seconds.
    #[arg(long, default_value_t = 300)]
    max_circuit_duration_secs: u64,

    /// Maximum bytes copied in both directions by one circuit.
    #[arg(long, default_value_t = 16 * 1024 * 1024)]
    max_circuit_bytes: u64,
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
    run_relay(RelayConfig {
        port: args.port,
        identity_path: Some(args.identity_path),
        external_addresses: args.external_address,
        bootstrap: args.bootstrap,
        max_reservations: args.max_reservations,
        max_circuits: args.max_circuits,
        max_circuits_per_peer: args.max_circuits_per_peer,
        reservation_duration: Duration::from_secs(args.reservation_duration_secs),
        max_circuit_duration: Duration::from_secs(args.max_circuit_duration_secs),
        max_circuit_bytes: args.max_circuit_bytes,
    })
    .await
}
