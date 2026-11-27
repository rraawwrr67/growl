//! Standalone Kademlia bootstrap node with no content or indexing privileges.
//!
//! Operators can run any number of these processes. Clients choose their own
//! list, and bootstrap nodes can join one another to form a shared DHT.

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use futures::StreamExt;
use libp2p::swarm::{NetworkBehaviour, SwarmEvent};
use libp2p::{autonat, identify, kad, noise, tcp, yamux, Multiaddr};
use libp2p_connection_limits::ConnectionLimits;
use tracing::{debug, info, warn};

use crate::node::{load_or_generate_identity, parse_bootstrap_addr};

#[derive(Debug, Clone)]
pub struct BootstrapConfig {
    pub port: u16,
    pub identity_path: Option<PathBuf>,
    pub external_addresses: Vec<String>,
    /// Existing bootstrap nodes used to join a wider DHT.
    pub bootstrap: Vec<String>,
}

impl Default for BootstrapConfig {
    fn default() -> Self {
        Self {
            port: 4002,
            identity_path: None,
            external_addresses: vec![],
            bootstrap: vec![],
        }
    }
}

#[derive(NetworkBehaviour)]
struct BootstrapBehaviour {
    identify: identify::Behaviour,
    autonat: autonat::Behaviour,
    kad: kad::Behaviour<kad::store::MemoryStore>,
    limits: libp2p_connection_limits::Behaviour,
}

/// Run a resource-limited bootstrap node until Ctrl+C.
pub async fn run_bootstrap(config: BootstrapConfig) -> anyhow::Result<()> {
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
            BootstrapBehaviour {
                identify: identify::Behaviour::new(
                    identify::Config::new_with_signed_peer_record(
                        "/growl-bootstrap/1.0.0".into(),
                        key,
                    )
                    .with_push_listen_addr_updates(true)
                    .with_cache_size(256),
                ),
                autonat: autonat::Behaviour::new(peer_id, autonat::Config::default()),
                kad,
                limits: libp2p_connection_limits::Behaviour::new(bootstrap_limits()),
            }
        })?
        .with_swarm_config(|cfg| {
            cfg.with_max_negotiating_inbound_streams(32)
                .with_idle_connection_timeout(Duration::from_secs(120))
        })
        .build();

    swarm.listen_on(format!("/ip4/0.0.0.0/tcp/{}", config.port).parse()?)?;
    for value in &config.external_addresses {
        let address = value
            .parse::<Multiaddr>()
            .with_context(|| format!("invalid external address {value:?}"))?;
        swarm.add_external_address(address);
    }
    for value in &config.bootstrap {
        let (peer, address) = parse_bootstrap_addr(value)?;
        swarm.behaviour_mut().kad.add_address(&peer, address.clone());
        swarm.behaviour_mut().autonat.add_server(peer, Some(address));
    }
    if !config.bootstrap.is_empty() {
        if let Err(error) = swarm.behaviour_mut().kad.bootstrap() {
            warn!("bootstrap DHT join failed: {error:?}");
        }
    }

    println!("Bootstrap Peer ID: {peer_id}");
    let _ = std::io::stdout().flush();
    loop {
        tokio::select! {
            event = swarm.select_next_some() => {
                match event {
                    SwarmEvent::NewListenAddr { address, .. } => {
                        info!("bootstrap listening on {address}");
                        println!("Listening on {address}");
                        let _ = std::io::stdout().flush();
                    }
                    SwarmEvent::Behaviour(BootstrapBehaviourEvent::Autonat(
                        autonat::Event::StatusChanged { new: autonat::NatStatus::Public(address), .. },
                    )) => swarm.add_external_address(address),
                    SwarmEvent::Behaviour(BootstrapBehaviourEvent::Kad(event)) => {
                        debug!("bootstrap DHT: {event:?}");
                    }
                    _ => {}
                }
            }
            result = tokio::signal::ctrl_c() => {
                result.context("listen for Ctrl+C")?;
                info!("bootstrap shutting down");
                break;
            }
        }
    }
    Ok(())
}

fn bootstrap_limits() -> ConnectionLimits {
    ConnectionLimits::default()
        .with_max_pending_incoming(Some(32))
        .with_max_pending_outgoing(Some(32))
        .with_max_established_incoming(Some(128))
        .with_max_established_outgoing(Some(64))
        .with_max_established(Some(160))
        .with_max_established_per_peer(Some(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_defaults_have_no_operator_address() {
        let config = BootstrapConfig::default();
        assert!(config.bootstrap.is_empty());
        assert!(config.external_addresses.is_empty());
        assert!(config.identity_path.is_none());
    }
}
