//! Standalone, resource-limited Circuit Relay v2 server.
//!
//! The relay has no access to the content store. It also serves identify,
//! AutoNAT v1 and Kademlia so it can be used as a bootstrap node.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{ensure, Context};
use futures::StreamExt;
use libp2p::swarm::{NetworkBehaviour, SwarmEvent};
use libp2p::{autonat, identify, kad, noise, relay, tcp, yamux, Multiaddr};
use libp2p_connection_limits::ConnectionLimits;
use tracing::{debug, info};

use crate::node::{load_or_generate_identity, parse_bootstrap_addr};

const MAX_PENDING_INCOMING: u32 = 32;
const MAX_PENDING_OUTGOING: u32 = 32;
const MAX_ESTABLISHED_INCOMING: u32 = 96;
const MAX_ESTABLISHED_OUTGOING: u32 = 32;
const MAX_ESTABLISHED_TOTAL: u32 = 128;
const MAX_ESTABLISHED_PER_PEER: u32 = 2;
const MAX_NEGOTIATING_INBOUND_STREAMS: usize = 32;

/// Configuration for the standalone relay process.
#[derive(Debug, Clone)]
pub struct RelayConfig {
    pub port: u16,
    /// The relay's own identity. No user identity or content is loaded.
    pub identity_path: Option<PathBuf>,
    /// Public addresses advertised in reservations, without `/p2p/<PeerId>`.
    pub external_addresses: Vec<String>,
    /// Any existing DHT members. Joining through one of many independent
    /// bootstrap hints lets other nodes discover this relay through Identify.
    pub bootstrap: Vec<String>,
    pub max_reservations: usize,
    pub max_circuits: usize,
    pub max_circuits_per_peer: usize,
    pub reservation_duration: Duration,
    pub max_circuit_duration: Duration,
    pub max_circuit_bytes: u64,
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            port: 4001,
            identity_path: None,
            external_addresses: vec![],
            bootstrap: vec![],
            max_reservations: 64,
            max_circuits: 16,
            max_circuits_per_peer: 2,
            reservation_duration: Duration::from_secs(30 * 60),
            max_circuit_duration: Duration::from_secs(5 * 60),
            max_circuit_bytes: 16 * 1024 * 1024,
        }
    }
}

impl RelayConfig {
    fn validate(&self) -> anyhow::Result<()> {
        ensure!(self.max_reservations > 0, "max_reservations must be positive");
        ensure!(self.max_circuits > 0, "max_circuits must be positive");
        ensure!(
            self.max_circuits_per_peer > 0,
            "max_circuits_per_peer must be positive"
        );
        ensure!(
            !self.reservation_duration.is_zero(),
            "reservation_duration must be positive"
        );
        ensure!(
            !self.max_circuit_duration.is_zero(),
            "max_circuit_duration must be positive"
        );
        ensure!(self.max_circuit_bytes > 0, "max_circuit_bytes must be positive");
        Ok(())
    }
}

#[derive(NetworkBehaviour)]
struct RelayBehaviour {
    relay: relay::Behaviour,
    identify: identify::Behaviour,
    autonat: autonat::Behaviour,
    kad: kad::Behaviour<kad::store::MemoryStore>,
    limits: libp2p_connection_limits::Behaviour,
}

/// Run a relay until Ctrl+C. Resource limits apply to every remote peer;
/// relayed circuits remain available when a DCUtR upgrade fails.
pub async fn run_relay(config: RelayConfig) -> anyhow::Result<()> {
    config.validate()?;
    let identity = load_or_generate_identity(config.identity_path.as_deref())?;
    let peer_id = identity.public().to_peer_id();

    let mut swarm = libp2p::SwarmBuilder::with_existing_identity(identity)
        .with_tokio()
        .with_tcp(
            tcp::Config::default(),
            noise::Config::new,
            yamux::Config::default,
        )?
        .with_behaviour(|key| {
            let peer_id = key.public().to_peer_id();
            let mut kad = kad::Behaviour::new(
                peer_id,
                kad::store::MemoryStore::new(peer_id),
            );
            kad.set_mode(Some(kad::Mode::Server));

            let relay_config = relay::Config {
                max_reservations: config.max_reservations,
                max_reservations_per_peer: 1,
                reservation_duration: config.reservation_duration,
                max_circuits: config.max_circuits,
                max_circuits_per_peer: config.max_circuits_per_peer,
                max_circuit_duration: config.max_circuit_duration,
                max_circuit_bytes: config.max_circuit_bytes,
                // Keep libp2p's per-peer and per-IP reservation/circuit limiters.
                ..relay::Config::default()
            };

            RelayBehaviour {
                relay: relay::Behaviour::new(peer_id, relay_config),
                identify: identify::Behaviour::new(
                    identify::Config::new_with_signed_peer_record(
                        "/growl-relay/1.0.0".to_string(),
                        key,
                    )
                    .with_push_listen_addr_updates(true)
                    .with_cache_size(256),
                ),
                autonat: autonat::Behaviour::new(peer_id, autonat::Config::default()),
                kad,
                limits: libp2p_connection_limits::Behaviour::new(connection_limits()),
            }
        })?
        .with_swarm_config(|cfg| {
            cfg.with_max_negotiating_inbound_streams(MAX_NEGOTIATING_INBOUND_STREAMS)
                .with_idle_connection_timeout(Duration::from_secs(60))
        })
        .build();

    swarm.listen_on(format!("/ip4/0.0.0.0/tcp/{}", config.port).parse()?)?;

    for value in &config.external_addresses {
        let address: Multiaddr = value
            .parse()
            .with_context(|| format!("invalid external address {value:?}"))?;
        ensure!(
            !address.iter().any(|p| p == libp2p::multiaddr::Protocol::P2pCircuit),
            "external relay address cannot contain /p2p-circuit"
        );
        swarm.add_external_address(address);
    }
    for value in &config.bootstrap {
        let (peer, address) = parse_bootstrap_addr(value)
            .with_context(|| format!("invalid bootstrap address {value:?}"))?;
        swarm.behaviour_mut().kad.add_address(&peer, address.clone());
        swarm.behaviour_mut().autonat.add_server(peer, Some(address));
    }
    if !config.bootstrap.is_empty() {
        if let Err(error) = swarm.behaviour_mut().kad.bootstrap() {
            debug!("relay DHT join has not started: {error:?}");
        }
    }

    println!("Relay Peer ID: {peer_id}");
    if config.external_addresses.is_empty() {
        println!("Set --external-address to the public /ip4/<IP>/tcp/<port> address for Internet use.");
    }
    let _ = std::io::stdout().flush();

    loop {
        tokio::select! {
            event = swarm.select_next_some() => {
                match event {
                    SwarmEvent::NewListenAddr { address, .. } => {
                        info!("relay listening on {address}");
                        println!("Listening on {address}");
                        let _ = std::io::stdout().flush();
                    }
                    SwarmEvent::Behaviour(RelayBehaviourEvent::Relay(event)) => {
                        info!("relay: {event:?}");
                    }
                    SwarmEvent::Behaviour(RelayBehaviourEvent::Autonat(event)) => {
                        debug!("autonat: {event:?}");
                    }
                    SwarmEvent::IncomingConnectionError { error, .. } => {
                        debug!("incoming connection rejected or failed: {error}");
                    }
                    _ => {}
                }
            }
            result = tokio::signal::ctrl_c() => {
                result.context("listen for Ctrl+C")?;
                info!("relay shutting down");
                break;
            }
        }
    }

    Ok(())
}

fn connection_limits() -> ConnectionLimits {
    ConnectionLimits::default()
        .with_max_pending_incoming(Some(MAX_PENDING_INCOMING))
        .with_max_pending_outgoing(Some(MAX_PENDING_OUTGOING))
        .with_max_established_incoming(Some(MAX_ESTABLISHED_INCOMING))
        .with_max_established_outgoing(Some(MAX_ESTABLISHED_OUTGOING))
        .with_max_established(Some(MAX_ESTABLISHED_TOTAL))
        .with_max_established_per_peer(Some(MAX_ESTABLISHED_PER_PEER))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_defaults_are_bounded() {
        let config = RelayConfig::default();
        assert!(config.validate().is_ok());
        assert!(config.max_reservations <= MAX_ESTABLISHED_INCOMING as usize);
        assert!(config.max_circuits_per_peer <= config.max_circuits);
        assert!(!config.max_circuit_duration.is_zero());
        assert!(config.max_circuit_bytes > 0);
    }

    #[test]
    fn relay_rejects_unbounded_circuit_configuration() {
        let config = RelayConfig {
            max_circuit_bytes: 0,
            ..RelayConfig::default()
        };
        assert!(config.validate().is_err());
    }
}
