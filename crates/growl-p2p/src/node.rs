//! The libp2p node: swarm setup, discovery (mDNS + Kademlia DHT),
//! request serving and a command-based async API for the rest of the app.
//!
//! Discovery layers:
//! - mDNS finds peers on the local network (great for dev and LAN).
//! - Kademlia DHT provides global content discovery: seeding nodes
//!   publish *provider records* keyed by the content root hash, and
//!   downloaders resolve those records to find who has the file.
//! - `identify` feeds observed listen addresses into the DHT.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt;
use libp2p::swarm::behaviour::toggle::Toggle;
use libp2p::swarm::{NetworkBehaviour, SwarmEvent};
use libp2p::{
    autonat, dcutr, identify, kad, mdns, multiaddr::Protocol, noise, relay, request_response, tcp,
    yamux, Multiaddr, PeerId, StreamProtocol, Swarm,
};
use libp2p_connection_limits::ConnectionLimits;
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};

use growl_core::Manifest;
use growl_econ::{Receipt, TransferAttestation};
use growl_payments::PaymentNetwork;
use growl_store::econ::ReceiptDirection;
use growl_store::Store;

use crate::protocol::{
    GrowlRequest, GrowlResponse, IndexRequest, IndexResponse, IndexedProduct,
    VerificationRequest, VerificationResponse, INDEX_PROTOCOL_NAME, PROTOCOL_NAME,
    VERIFICATION_PROTOCOL_NAME,
};
use crate::peer_cache::PeerCache;
use crate::PublishedProduct;

/// Shared handle to the local store (rusqlite Connection is Send, not Sync).
pub type SharedStore = Arc<Mutex<Store>>;
type SharedSeederAccounts = Arc<Mutex<SeederAccounts>>;

/// Verified wallet addresses this node may sign as payout destinations.
/// Empty accounts disable monetary attestations without affecting ordinary receipts.
#[derive(Debug, Clone, Default)]
pub struct SeederAccounts {
    pub evm: Option<String>,
    pub ton: Option<String>,
}

impl SeederAccounts {
    fn get(&self, network: PaymentNetwork) -> Option<String> {
        match network {
            PaymentNetwork::Evm => self.evm.clone(),
            PaymentNetwork::Ton => self.ton.clone(),
        }
    }
}

/// How often we retry provider announcements that failed because the
/// routing table was empty (e.g. node started before any peer was known).
const REANNOUNCE_INTERVAL: Duration = Duration::from_secs(30);
const PEER_CACHE_FLUSH_INTERVAL: Duration = Duration::from_secs(15);
const MAX_DISCOVERED_RELAYS: usize = 8;
const RELAY_HOP_PROTOCOL: &str = "/libp2p/circuit/relay/0.2.0/hop";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REQUEST_BYTES: u64 = 64 * 1024;
const MAX_RESPONSE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_CONCURRENT_STREAMS: usize = 64;
const MAX_PENDING_OUTBOUND_REQUESTS: usize = 256;
const MAX_NEGOTIATING_INBOUND_STREAMS: usize = 32;
const MAX_PENDING_INCOMING: u32 = 32;
const MAX_PENDING_OUTGOING: u32 = 32;
const MAX_ESTABLISHED_INCOMING: u32 = 64;
const MAX_ESTABLISHED_OUTGOING: u32 = 64;
const MAX_ESTABLISHED_TOTAL: u32 = 96;
const MAX_ESTABLISHED_PER_PEER: u32 = 4;
const MAX_REQUESTS_PER_PEER_PER_SECOND: u32 = 120;
const MAX_REJECTED_REQUESTS_BEFORE_DISCONNECT: u32 = 16;

const MAX_INDEX_REQUEST_BYTES: u64 = 2 * 1024 * 1024;
const MAX_INDEX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_VERIFICATION_REQUEST_BYTES: u64 = 8 * 1024 * 1024 + 64 * 1024;
const MAX_VERIFICATION_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(NetworkBehaviour)]
pub struct GrowlBehaviour {
    mdns: Toggle<mdns::tokio::Behaviour>,
    kad: kad::Behaviour<kad::store::MemoryStore>,
    identify: identify::Behaviour,
    autonat: autonat::Behaviour,
    relay_client: relay::client::Behaviour,
    dcutr: dcutr::Behaviour,
    exchange: request_response::json::Behaviour<GrowlRequest, GrowlResponse>,
    index: request_response::json::Behaviour<IndexRequest, IndexResponse>,
    verification: request_response::json::Behaviour<VerificationRequest, VerificationResponse>,
    limits: libp2p_connection_limits::Behaviour,
}

/// Startup options for a node.
#[derive(Debug, Clone, Default)]
pub struct NodeConfig {
    /// TCP port to listen on (0 = OS-assigned).
    pub port: u16,
    /// Bootstrap peers as multiaddrs, e.g. "/ip4/1.2.3.4/tcp/4001/p2p/<PeerId>".
    pub bootstrap: Vec<String>,
    /// Circuit Relay v2 servers. The node requests a reservation on each one
    /// and advertises the resulting `/p2p-circuit` address as a fallback.
    pub relays: Vec<String>,
    /// Independent product indexers as multiaddrs with `/p2p/<PeerId>`.
    /// Any subset can be used; none is required for DHT provider discovery.
    pub indexers: Vec<String>,
    /// Enable mDNS local-network discovery (default true).
    pub mdns: bool,
    /// Where the node identity (Ed25519 keypair) is persisted. Stable
    /// identity matters for the economy: receipts reference peer ids.
    pub identity_path: Option<PathBuf>,
    /// Bounded address book used to rejoin the DHT after a restart. Cached
    /// addresses are hints only; Noise and Identify still authenticate peers.
    pub peer_cache_path: Option<PathBuf>,
}

/// Events the node surfaces to the UI/CLI layer.
#[derive(Debug, Clone)]
pub enum NodeEvent {
    Listening { address: Multiaddr },
    PeerDiscovered { peer: PeerId },
    PeerExpired { peer: PeerId },
}

enum Command {
    GetManifest {
        peer: PeerId,
        root_hash: String,
        reply: oneshot::Sender<Result<Option<Manifest>, String>>,
    },
    GetChunk {
        peer: PeerId,
        root_hash: String,
        index: u64,
        reply: oneshot::Sender<Result<Option<Vec<u8>>, String>>,
    },
    SubmitReceipt {
        peer: PeerId,
        receipt: Receipt,
    },
    SubmitTransferReceipt {
        peer: PeerId,
        receipt: Receipt,
        purchase_id: String,
        network: PaymentNetwork,
        reply: oneshot::Sender<Result<TransferAttestation, String>>,
    },
    PublishVerificationReport {
        report: growl_verification::VerificationReport,
    },
    GetVerificationReports {
        peer: PeerId,
        release_id: String,
        manifest_hash: String,
        limit: u32,
        reply: oneshot::Sender<Result<Vec<growl_verification::VerificationReport>, String>>,
    },
    GetReleaseCandidates {
        peer: PeerId,
        since_ms: u64,
        limit: u32,
        reply: oneshot::Sender<Result<Vec<growl_verification::ReleaseCandidate>, String>>,
    },
    PublishVerifierEvent {
        event: growl_verification::VerifierKeyEvent,
    },
    GetVerifierEvents {
        peer: PeerId,
        verifier_id: String,
        reply: oneshot::Sender<Result<Vec<growl_verification::VerifierKeyEvent>, String>>,
    },
    PublishAntiSpamEvent {
        event: growl_antispam::AntiSpamEvent,
    },
    GetAntiSpamEvents {
        peer: PeerId,
        subject_id: String,
        after_event_id: Option<String>,
        limit: u32,
        reply: oneshot::Sender<Result<Vec<growl_antispam::AntiSpamEvent>, String>>,
    },
    ConnectedPeers {
        reply: oneshot::Sender<Vec<PeerId>>,
    },
    ListenAddresses {
        reply: oneshot::Sender<Vec<Multiaddr>>,
    },
    StartProviding {
        root_hash: String,
    },
    FindProviders {
        root_hash: String,
        reply: oneshot::Sender<Vec<PeerId>>,
    },
    IndexProduct {
        indexer: PeerId,
        publication: PublishedProduct,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SearchIndex {
        indexer: PeerId,
        query: String,
        limit: u32,
        reply: oneshot::Sender<Result<Vec<IndexedProduct>, String>>,
    },
    Shutdown,
}

enum PendingKind {
    Manifest(oneshot::Sender<Result<Option<Manifest>, String>>),
    Chunk(oneshot::Sender<Result<Option<Vec<u8>>, String>>),
    /// Fire-and-forget receipt delivery.
    Receipt,
    TransferReceipt(oneshot::Sender<Result<TransferAttestation, String>>),
    Index(oneshot::Sender<Result<(), String>>),
    Search(oneshot::Sender<Result<Vec<IndexedProduct>, String>>),
    VerificationPublish,
    VerificationReports(oneshot::Sender<Result<Vec<growl_verification::VerificationReport>, String>>),
    ReleaseCandidates(oneshot::Sender<Result<Vec<growl_verification::ReleaseCandidate>, String>>),
    VerifierEvents(oneshot::Sender<Result<Vec<growl_verification::VerifierKeyEvent>, String>>),
    AntiSpamEvents(oneshot::Sender<Result<Vec<growl_antispam::AntiSpamEvent>, String>>),
}

struct ProviderSearch {
    providers: HashSet<PeerId>,
    reply: oneshot::Sender<Vec<PeerId>>,
}

/// A running P2P node. Owns the swarm event loop; interact with it
/// through the async methods, which forward commands to the loop.
/// Cheap to clone — clones share the same underlying node.
#[derive(Clone)]
pub struct Node {
    pub peer_id: PeerId,
    identity: libp2p::identity::Keypair,
    cmd_tx: mpsc::Sender<Command>,
    event_tx: tokio::sync::broadcast::Sender<NodeEvent>,
    seeder_accounts: SharedSeederAccounts,
    task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl Node {
    /// Build a node, start listening and spawn the event loop.
    /// Serves every file registered in `store`.
    pub async fn start(store: SharedStore, config: NodeConfig) -> anyhow::Result<Self> {
        let bootstrap = config.bootstrap.clone();
        let relays = config.relays.clone();
        let mdns_enabled = config.mdns;
        let peer_cache = match PeerCache::load(config.peer_cache_path.clone()) {
            Ok(cache) => cache,
            Err(error) => {
                warn!("cannot restore peer cache: {error}; starting with configured peers");
                PeerCache::empty(config.peer_cache_path.clone())
            }
        };
        let identity = load_or_generate_identity(config.identity_path.as_deref())?;

        let mut swarm = libp2p::SwarmBuilder::with_existing_identity(identity.clone())
            .with_tokio()
            .with_tcp(
                tcp::Config::default(),
                noise::Config::new,
                yamux::Config::default,
            )?
            .with_relay_client(noise::Config::new, yamux::Config::default)?
            .with_behaviour(|key, relay_client| {
                let peer_id = key.public().to_peer_id();

                let mdns_behaviour = if mdns_enabled {
                    mdns::tokio::Behaviour::new(mdns::Config::default(), peer_id).ok()
                } else {
                    None
                };

                let mut kad = kad::Behaviour::new(
                    peer_id,
                    kad::store::MemoryStore::new(peer_id),
                );
                // Server mode: we answer DHT queries and store provider records.
                kad.set_mode(Some(kad::Mode::Server));

                let identify = identify::Behaviour::new(
                    identify::Config::new_with_signed_peer_record(
                        "/growl/1.0.0".to_string(),
                        key,
                    )
                    .with_push_listen_addr_updates(true)
                    .with_cache_size(256),
                );

                let codec = request_response::json::codec::Codec::<GrowlRequest, GrowlResponse>::default()
                    .set_request_size_maximum(MAX_REQUEST_BYTES)
                    .set_response_size_maximum(MAX_RESPONSE_BYTES);
                let exchange = request_response::json::Behaviour::with_codec(
                    codec,
                    [(
                        StreamProtocol::new(PROTOCOL_NAME),
                        request_response::ProtocolSupport::Full,
                    )],
                    request_response::Config::default()
                        .with_request_timeout(REQUEST_TIMEOUT)
                        .with_max_concurrent_streams(MAX_CONCURRENT_STREAMS),
                );
                let index_codec = request_response::json::codec::Codec::<IndexRequest, IndexResponse>::default()
                    .set_request_size_maximum(MAX_INDEX_REQUEST_BYTES)
                    .set_response_size_maximum(MAX_INDEX_RESPONSE_BYTES);
                let index = request_response::json::Behaviour::with_codec(
                    index_codec,
                    [(
                        StreamProtocol::new(INDEX_PROTOCOL_NAME),
                        request_response::ProtocolSupport::Full,
                    )],
                    request_response::Config::default()
                        .with_request_timeout(Duration::from_secs(60))
                        .with_max_concurrent_streams(32),
                );
                let verification_codec = request_response::json::codec::Codec::<VerificationRequest, VerificationResponse>::default()
                    .set_request_size_maximum(MAX_VERIFICATION_REQUEST_BYTES)
                    .set_response_size_maximum(MAX_VERIFICATION_RESPONSE_BYTES);
                let verification = request_response::json::Behaviour::with_codec(
                    verification_codec,
                    [(
                        StreamProtocol::new(VERIFICATION_PROTOCOL_NAME),
                        request_response::ProtocolSupport::Full,
                    )],
                    request_response::Config::default()
                        .with_request_timeout(Duration::from_secs(60))
                        .with_max_concurrent_streams(32),
                );

                GrowlBehaviour {
                    mdns: Toggle::from(mdns_behaviour),
                    kad,
                    identify,
                    autonat: autonat::Behaviour::new(
                        peer_id,
                        autonat::Config {
                            timeout: REQUEST_TIMEOUT,
                            ..autonat::Config::default()
                        },
                    ),
                    relay_client,
                    dcutr: dcutr::Behaviour::new(peer_id),
                    exchange,
                    index,
                    verification,
                    limits: libp2p_connection_limits::Behaviour::new(connection_limits()),
                }
            })?
            .with_swarm_config(|cfg| {
                cfg.with_max_negotiating_inbound_streams(MAX_NEGOTIATING_INBOUND_STREAMS)
                    .with_idle_connection_timeout(Duration::from_secs(120))
            })
            .build();

        swarm.listen_on(format!("/ip4/0.0.0.0/tcp/{}", config.port).parse()?)?;

        // A restart can use any recently observed peer as a bootstrap hint.
        // No cached or configured address is treated as a trusted operator.
        let cached_peers = peer_cache.entries();
        let mut has_bootstrap_hints = !cached_peers.is_empty();
        let mut pending_relays = HashMap::new();
        for cached in cached_peers.iter().take(MAX_DISCOVERED_RELAYS * 4) {
            let Ok(peer) = cached.peer.parse::<PeerId>() else {
                continue;
            };
            for value in &cached.addresses {
                if let Ok(address) = value.parse::<Multiaddr>() {
                    swarm.behaviour_mut().kad.add_address(&peer, address);
                }
            }
            if cached.relay && pending_relays.len() < MAX_DISCOVERED_RELAYS {
                if let Some(address) = cached.addresses.first().and_then(|value| value.parse::<Multiaddr>().ok()) {
                    swarm.behaviour_mut().autonat.add_server(peer, Some(address.clone()));
                    pending_relays.insert(peer, address);
                }
            }
        }

        // Feed explicitly configured peers into the same distributed routing table.
        for addr_str in &bootstrap {
            match parse_bootstrap_addr(addr_str) {
                Ok((peer, addr)) => {
                    info!("bootstrap peer: {peer} at {addr}");
                    has_bootstrap_hints = true;
                    swarm.behaviour_mut().kad.add_address(&peer, addr.clone());
                    swarm.behaviour_mut().autonat.add_server(peer, Some(addr));
                }
                Err(e) => warn!("invalid bootstrap address {addr_str:?}: {e}"),
            }
        }

        // Reserve only after the direct relay connection is established. Starting
        // a reservation while Kademlia is dialing the same peer races two dials
        // and can close the relay listener before the reservation is sent.
        for addr_str in &relays {
            let (relay_peer, relay_addr) = parse_bootstrap_addr(addr_str)
                .map_err(|e| anyhow::anyhow!("invalid relay address {addr_str:?}: {e}"))?;
            info!("will request relay reservation from {relay_peer} at {relay_addr}");
            has_bootstrap_hints = true;
            swarm
                .behaviour_mut()
                .kad
                .add_address(&relay_peer, relay_addr.clone());
            swarm
                .behaviour_mut()
                .autonat
                .add_server(relay_peer, Some(relay_addr.clone()));
            pending_relays.insert(relay_peer, relay_addr);
        }

        for addr_str in &config.indexers {
            let (indexer, address) = parse_bootstrap_addr(addr_str)
                .map_err(|e| anyhow::anyhow!("invalid indexer address {addr_str:?}: {e}"))?;
            info!("independent indexer: {indexer} at {address}");
            has_bootstrap_hints = true;
            swarm.add_peer_address(indexer, address.clone());
            swarm.behaviour_mut().kad.add_address(&indexer, address.clone());
            swarm.behaviour_mut().autonat.add_server(indexer, Some(address));
        }

        if has_bootstrap_hints {
            if let Err(e) = swarm.behaviour_mut().kad.bootstrap() {
                warn!("kad bootstrap failed: {e:?}");
            }
        }

        let peer_id = *swarm.local_peer_id();
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let (event_tx, _) = tokio::sync::broadcast::channel(256);
        let seeder_accounts = SharedSeederAccounts::default();

        let task = tokio::spawn(event_loop(
            swarm,
            store,
            identity.clone(),
            seeder_accounts.clone(),
            cmd_rx,
            event_tx.clone(),
            pending_relays,
            peer_cache,
        ));

        Ok(Node {
            peer_id,
            identity,
            cmd_tx,
            event_tx,
            seeder_accounts,
            task: Arc::new(Mutex::new(Some(task))),
        })
    }

    /// The node's persistent identity (used to sign receipts).
    pub fn identity(&self) -> &libp2p::identity::Keypair {
        &self.identity
    }

    /// Replace payout accounts after wallet login, linking or logout.
    pub fn set_seeder_accounts(&self, accounts: SeederAccounts) {
        *self.seeder_accounts.lock().unwrap() = accounts;
    }

    /// Subscribe to node events (new listen addresses, peer discovery).
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<NodeEvent> {
        self.event_tx.subscribe()
    }

    /// Currently known peers.
    pub async fn connected_peers(&self) -> Vec<PeerId> {
        let (tx, rx) = oneshot::channel();
        let _ = self.cmd_tx.send(Command::ConnectedPeers { reply: tx }).await;
        rx.await.unwrap_or_default()
    }

    /// Current direct and relayed listen addresses, including reservations
    /// completed before an event subscriber was attached.
    pub async fn listen_addresses(&self) -> Vec<Multiaddr> {
        let (tx, rx) = oneshot::channel();
        let _ = self.cmd_tx.send(Command::ListenAddresses { reply: tx }).await;
        rx.await.unwrap_or_default()
    }

    /// Wait until at least one peer is known (or `timeout` elapses).
    pub async fn wait_for_peer(&self, timeout: Duration) -> Option<PeerId> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let peers = self.connected_peers().await;
            if let Some(p) = peers.first() {
                return Some(*p);
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Ask `peer` for the manifest of `root_hash`.
    pub async fn get_manifest(
        &self,
        peer: PeerId,
        root_hash: &str,
    ) -> Result<Option<Manifest>, String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::GetManifest {
                peer,
                root_hash: root_hash.to_string(),
                reply: tx,
            })
            .await
            .map_err(|_| "node is down".to_string())?;
        rx.await.map_err(|_| "node is down".to_string())?
    }

    /// Ask `peer` for chunk `index` of `root_hash`.
    pub async fn get_chunk(
        &self,
        peer: PeerId,
        root_hash: &str,
        index: u64,
    ) -> Result<Option<Vec<u8>>, String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::GetChunk {
                peer,
                root_hash: root_hash.to_string(),
                index,
                reply: tx,
            })
            .await
            .map_err(|_| "node is down".to_string())?;
        rx.await.map_err(|_| "node is down".to_string())?
    }

    /// Deliver a signed receipt to `peer` (fire-and-forget).
    pub async fn submit_receipt(&self, peer: PeerId, receipt: Receipt) {
        let _ = self
            .cmd_tx
            .send(Command::SubmitReceipt { peer, receipt })
            .await;
    }

    /// Request the seeder-signed stage of a purchase-bound attestation.
    pub async fn submit_transfer_receipt(
        &self,
        peer: PeerId,
        receipt: Receipt,
        purchase_id: String,
        network: PaymentNetwork,
    ) -> Result<TransferAttestation, String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::SubmitTransferReceipt {
                peer,
                receipt,
                purchase_id,
                network,
                reply: tx,
            })
            .await
            .map_err(|_| "node is down".to_string())?;
        rx.await.map_err(|_| "node is down".to_string())?
    }

    pub async fn publish_verification_report(
        &self,
        report: growl_verification::VerificationReport,
    ) -> Result<(), String> {
        if !report.is_v2() {
            return Err("only v2 reports with an independent verifier identity can be published".into());
        }
        self.cmd_tx
            .send(Command::PublishVerificationReport { report })
            .await
            .map_err(|_| "node is down".to_string())
    }

    pub async fn get_verification_reports(
        &self,
        peer: PeerId,
        release_id: String,
        manifest_hash: String,
        limit: u32,
    ) -> Result<Vec<growl_verification::VerificationReport>, String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::GetVerificationReports {
                peer,
                release_id,
                manifest_hash,
                limit,
                reply: tx,
            })
            .await
            .map_err(|_| "node is down".to_string())?;
        rx.await.map_err(|_| "node is down".to_string())?
    }

    pub async fn get_release_candidates(
        &self,
        peer: PeerId,
        since_ms: u64,
        limit: u32,
    ) -> Result<Vec<growl_verification::ReleaseCandidate>, String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::GetReleaseCandidates {
                peer,
                since_ms,
                limit,
                reply: tx,
            })
            .await
            .map_err(|_| "node is down".to_string())?;
        rx.await.map_err(|_| "node is down".to_string())?
    }

    pub async fn publish_verifier_event(
        &self,
        event: growl_verification::VerifierKeyEvent,
    ) -> Result<(), String> {
        self.cmd_tx
            .send(Command::PublishVerifierEvent { event })
            .await
            .map_err(|_| "node is down".to_string())
    }

    pub async fn get_verifier_events(
        &self,
        peer: PeerId,
        verifier_id: String,
    ) -> Result<Vec<growl_verification::VerifierKeyEvent>, String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::GetVerifierEvents {
                peer,
                verifier_id,
                reply: tx,
            })
            .await
            .map_err(|_| "node is down".to_string())?;
        rx.await.map_err(|_| "node is down".to_string())?
    }

    pub async fn publish_antispam_event(
        &self,
        event: growl_antispam::AntiSpamEvent,
    ) -> Result<(), String> {
        self.cmd_tx
            .send(Command::PublishAntiSpamEvent { event })
            .await
            .map_err(|_| "node is down".to_string())
    }

    pub async fn get_antispam_events(
        &self,
        peer: PeerId,
        subject_id: String,
        after_event_id: Option<String>,
        limit: u32,
    ) -> Result<Vec<growl_antispam::AntiSpamEvent>, String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::GetAntiSpamEvents {
                peer,
                subject_id,
                after_event_id,
                limit,
                reply: tx,
            })
            .await
            .map_err(|_| "node is down".to_string())?;
        rx.await.map_err(|_| "node is down".to_string())?
    }

    /// Announce in the DHT that we provide `root_hash`.
    pub async fn start_providing(&self, root_hash: &str) {
        let _ = self
            .cmd_tx
            .send(Command::StartProviding {
                root_hash: root_hash.to_string(),
            })
            .await;
    }

    /// Find providers of `root_hash` via the DHT (waits until the query
    /// finishes or `timeout` elapses, whichever comes first).
    pub async fn find_providers(&self, root_hash: &str, timeout: Duration) -> Vec<PeerId> {
        let (tx, rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(Command::FindProviders {
                root_hash: root_hash.to_string(),
                reply: tx,
            })
            .await
            .is_err()
        {
            return vec![];
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(providers)) => providers,
            _ => vec![],
        }
    }

    /// Announce a content-addressed publication to one independent indexer.
    pub async fn index_product(
        &self,
        indexer: PeerId,
        publication: PublishedProduct,
    ) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::IndexProduct {
                indexer,
                publication,
                reply: tx,
            })
            .await
            .map_err(|_| "node is down".to_string())?;
        rx.await.map_err(|_| "node is down".to_string())?
    }

    /// Search one independent indexer. Results remain untrusted until the
    /// caller resolves them through `verify_publication`.
    pub async fn search_index(
        &self,
        indexer: PeerId,
        query: String,
        limit: u32,
    ) -> Result<Vec<IndexedProduct>, String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::SearchIndex {
                indexer,
                query,
                limit,
                reply: tx,
            })
            .await
            .map_err(|_| "node is down".to_string())?;
        rx.await.map_err(|_| "node is down".to_string())?
    }

    /// Stop the node.
    pub async fn shutdown(self) {
        let _ = self.cmd_tx.send(Command::Shutdown).await;
        let task = self.task.lock().unwrap().take();
        if let Some(task) = task {
            let _ = task.await;
        }
    }
}

/// Peer id string of the identity persisted at `path` (generated if absent).
pub fn peer_id_at(path: &std::path::Path) -> anyhow::Result<String> {
    let key = load_or_generate_identity(Some(path))?;
    Ok(key.public().to_peer_id().to_string())
}

/// Extract the authenticated peer identity from a configured node address.
pub fn peer_id_from_addr(address: &str) -> anyhow::Result<PeerId> {
    parse_bootstrap_addr(address).map(|(peer, _)| peer)
}

/// "/ip4/1.2.3.4/tcp/4001/p2p/<PeerId>" -> (PeerId, "/ip4/1.2.3.4/tcp/4001")
pub(crate) fn parse_bootstrap_addr(s: &str) -> anyhow::Result<(PeerId, Multiaddr)> {
    let mut addr: Multiaddr = s.parse()?;
    let mut peer = None;
    // Strip a trailing /p2p/<PeerId> (possibly several) from the address.
    while let Some(proto) = addr.pop() {
        if let Protocol::P2p(id) = proto {
            peer = Some(id);
        } else {
            addr.push(proto);
            break;
        }
    }
    let peer = peer.ok_or_else(|| anyhow::anyhow!("missing /p2p/<PeerId> suffix"))?;
    Ok((peer, addr))
}

fn kad_key(root_hash: &str) -> Option<kad::RecordKey> {
    let bytes = hex::decode(root_hash).ok()?;
    Some(kad::RecordKey::new(&bytes))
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

fn is_relayed(address: &Multiaddr) -> bool {
    address.iter().any(|p| p == Protocol::P2pCircuit)
}

fn relay_peer_from_address(address: &Multiaddr) -> Option<PeerId> {
    let mut last_peer = None;
    for protocol in address.iter() {
        match protocol {
            Protocol::P2pCircuit => return last_peer,
            Protocol::P2p(peer) => last_peer = Some(peer),
            _ => {}
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestDecision {
    Allowed,
    RateLimited,
    Disconnect,
}

#[derive(Default)]
struct RequestRateLimiter {
    peers: HashMap<PeerId, RequestWindow>,
}

struct RequestWindow {
    started: Instant,
    accepted: u32,
    rejected: u32,
}

impl RequestRateLimiter {
    fn check(&mut self, peer: PeerId) -> RequestDecision {
        let now = Instant::now();
        let window = self.peers.entry(peer).or_insert_with(|| RequestWindow {
            started: now,
            accepted: 0,
            rejected: 0,
        });
        if now.duration_since(window.started) >= Duration::from_secs(1) {
            window.started = now;
            window.accepted = 0;
            window.rejected = 0;
        }

        if window.accepted < MAX_REQUESTS_PER_PEER_PER_SECOND {
            window.accepted += 1;
            window.rejected = 0;
            return RequestDecision::Allowed;
        }

        window.rejected = window.rejected.saturating_add(1);
        if window.rejected >= MAX_REJECTED_REQUESTS_BEFORE_DISCONNECT {
            RequestDecision::Disconnect
        } else {
            RequestDecision::RateLimited
        }
    }

    fn remove(&mut self, peer: &PeerId) {
        self.peers.remove(peer);
    }
}

async fn event_loop(
    mut swarm: Swarm<GrowlBehaviour>,
    store: SharedStore,
    identity: libp2p::identity::Keypair,
    seeder_accounts: SharedSeederAccounts,
    mut cmd_rx: mpsc::Receiver<Command>,
    event_tx: tokio::sync::broadcast::Sender<NodeEvent>,
    mut pending_relays: HashMap<PeerId, Multiaddr>,
    mut peer_cache: PeerCache,
) {
    let mut relay_addresses = pending_relays.clone();
    let mut requested_relays: HashSet<PeerId> = HashSet::new();
    let mut peers: HashSet<PeerId> = HashSet::new();
    let mut pending: HashMap<request_response::OutboundRequestId, PendingKind> = HashMap::new();
    let mut index_pending: HashMap<request_response::OutboundRequestId, PendingKind> = HashMap::new();
    let mut verification_pending: HashMap<request_response::OutboundRequestId, PendingKind> = HashMap::new();
    let mut provider_searches: HashMap<kad::QueryId, ProviderSearch> = HashMap::new();
    let mut request_limits = RequestRateLimiter::default();
    // Content we want to announce; retried until the DHT accepts it.
    let mut to_announce: HashSet<String> = HashSet::new();
    // In-flight start_providing queries -> root hash.
    let mut announce_queries: HashMap<kad::QueryId, String> = HashMap::new();
    let mut reannounce = tokio::time::interval(REANNOUNCE_INTERVAL);
    reannounce.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut cache_flush = tokio::time::interval(PEER_CACHE_FLUSH_INTERVAL);
    cache_flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut relay_retry = tokio::time::interval(REANNOUNCE_INTERVAL);
    relay_retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Do not race the initial Kademlia dial; subsequent ticks retry lost relays.
    relay_retry.tick().await;

    loop {
        tokio::select! {
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    Command::GetManifest { peer, root_hash, reply } => {
                        if pending.len() >= MAX_PENDING_OUTBOUND_REQUESTS {
                            let _ = reply.send(Err("too many pending outbound requests".to_string()));
                            continue;
                        }
                        let id = swarm.behaviour_mut().exchange.send_request(
                            &peer,
                            GrowlRequest::GetManifest { root_hash },
                        );
                        pending.insert(id, PendingKind::Manifest(reply));
                    }
                    Command::GetChunk { peer, root_hash, index, reply } => {
                        if pending.len() >= MAX_PENDING_OUTBOUND_REQUESTS {
                            let _ = reply.send(Err("too many pending outbound requests".to_string()));
                            continue;
                        }
                        let id = swarm.behaviour_mut().exchange.send_request(
                            &peer,
                            GrowlRequest::GetChunk { root_hash, index },
                        );
                        pending.insert(id, PendingKind::Chunk(reply));
                    }
                    Command::SubmitReceipt { peer, receipt } => {
                        if pending.len() >= MAX_PENDING_OUTBOUND_REQUESTS {
                            warn!("dropping receipt for {peer}: too many pending outbound requests");
                            continue;
                        }
                        let id = swarm
                            .behaviour_mut()
                            .exchange
                            .send_request(&peer, GrowlRequest::SubmitReceipt { receipt });
                        pending.insert(id, PendingKind::Receipt);
                    }
                    Command::SubmitTransferReceipt { peer, receipt, purchase_id, network, reply } => {
                        if pending.len() >= MAX_PENDING_OUTBOUND_REQUESTS {
                            let _ = reply.send(Err("too many pending outbound requests".to_string()));
                            continue;
                        }
                        let id = swarm.behaviour_mut().exchange.send_request(
                            &peer,
                            GrowlRequest::SubmitTransferReceipt { receipt, purchase_id, network },
                        );
                        pending.insert(id, PendingKind::TransferReceipt(reply));
                    }
                    Command::PublishVerificationReport { report } => {
                        for peer in peers.iter().copied() {
                            if verification_pending.len() >= MAX_PENDING_OUTBOUND_REQUESTS {
                                warn!("dropping verification report for {peer}: too many requests");
                                break;
                            }
                            let id = swarm.behaviour_mut().verification.send_request(
                                &peer,
                                VerificationRequest::PublishReport { report: report.clone() },
                            );
                            verification_pending.insert(id, PendingKind::VerificationPublish);
                        }
                    }
                    Command::GetVerificationReports { peer, release_id, manifest_hash, limit, reply } => {
                        if verification_pending.len() >= MAX_PENDING_OUTBOUND_REQUESTS {
                            let _ = reply.send(Err("too many pending verification requests".into()));
                            continue;
                        }
                        let id = swarm.behaviour_mut().verification.send_request(
                            &peer,
                            VerificationRequest::GetReports { release_id, manifest_hash, limit },
                        );
                        verification_pending.insert(id, PendingKind::VerificationReports(reply));
                    }
                    Command::GetReleaseCandidates { peer, since_ms, limit, reply } => {
                        if verification_pending.len() >= MAX_PENDING_OUTBOUND_REQUESTS {
                            let _ = reply.send(Err("too many pending verification requests".into()));
                            continue;
                        }
                        let id = swarm.behaviour_mut().verification.send_request(
                            &peer,
                            VerificationRequest::GetReleaseCandidates { since_ms, limit },
                        );
                        verification_pending.insert(id, PendingKind::ReleaseCandidates(reply));
                    }
                    Command::PublishVerifierEvent { event } => {
                        for peer in peers.iter().copied() {
                            if verification_pending.len() >= MAX_PENDING_OUTBOUND_REQUESTS {
                                warn!("dropping verifier event for {peer}: too many requests");
                                break;
                            }
                            let id = swarm.behaviour_mut().verification.send_request(
                                &peer,
                                VerificationRequest::PublishVerifierEvent { event: event.clone() },
                            );
                            verification_pending.insert(id, PendingKind::VerificationPublish);
                        }
                    }
                    Command::GetVerifierEvents { peer, verifier_id, reply } => {
                        if verification_pending.len() >= MAX_PENDING_OUTBOUND_REQUESTS {
                            let _ = reply.send(Err("too many pending verification requests".into()));
                            continue;
                        }
                        let id = swarm.behaviour_mut().verification.send_request(
                            &peer,
                            VerificationRequest::GetVerifierEvents { verifier_id },
                        );
                        verification_pending.insert(id, PendingKind::VerifierEvents(reply));
                    }
                    Command::PublishAntiSpamEvent { event } => {
                        for peer in peers.iter().copied() {
                            if verification_pending.len() >= MAX_PENDING_OUTBOUND_REQUESTS {
                                warn!("dropping anti-spam event for {peer}: too many requests");
                                break;
                            }
                            let id = swarm.behaviour_mut().verification.send_request(
                                &peer,
                                VerificationRequest::PublishAntiSpamEvent { event: event.clone() },
                            );
                            verification_pending.insert(id, PendingKind::VerificationPublish);
                        }
                    }
                    Command::GetAntiSpamEvents { peer, subject_id, after_event_id, limit, reply } => {
                        if verification_pending.len() >= MAX_PENDING_OUTBOUND_REQUESTS {
                            let _ = reply.send(Err("too many pending anti-spam requests".into()));
                            continue;
                        }
                        let id = swarm.behaviour_mut().verification.send_request(
                            &peer,
                            VerificationRequest::GetAntiSpamEvents { subject_id, after_event_id, limit },
                        );
                        verification_pending.insert(id, PendingKind::AntiSpamEvents(reply));
                    }
                    Command::ConnectedPeers { reply } => {
                        let _ = reply.send(peers.iter().copied().collect());
                    }
                    Command::ListenAddresses { reply } => {
                        let _ = reply.send(swarm.listeners().cloned().collect());
                    }
                    Command::StartProviding { root_hash } => {
                        announce(&mut swarm, &mut to_announce, &mut announce_queries, &root_hash);
                    }
                    Command::FindProviders { root_hash, reply } => {
                        match kad_key(&root_hash) {
                            Some(key) => {
                                let id = swarm.behaviour_mut().kad.get_providers(key);
                                provider_searches.insert(id, ProviderSearch {
                                    providers: HashSet::new(),
                                    reply,
                                });
                            }
                            None => {
                                let _ = reply.send(vec![]);
                            }
                        }
                    }
                    Command::IndexProduct { indexer, publication, reply } => {
                        if index_pending.len() >= MAX_PENDING_OUTBOUND_REQUESTS {
                            let _ = reply.send(Err("too many pending index requests".into()));
                            continue;
                        }
                        let id = swarm.behaviour_mut().index.send_request(
                            &indexer,
                            IndexRequest::Publish { publication },
                        );
                        index_pending.insert(id, PendingKind::Index(reply));
                    }
                    Command::SearchIndex { indexer, query, limit, reply } => {
                        if index_pending.len() >= MAX_PENDING_OUTBOUND_REQUESTS {
                            let _ = reply.send(Err("too many pending index requests".into()));
                            continue;
                        }
                        let id = swarm.behaviour_mut().index.send_request(
                            &indexer,
                            IndexRequest::Search { query, limit },
                        );
                        index_pending.insert(id, PendingKind::Search(reply));
                    }
                    Command::Shutdown => {
                        info!("node shutting down");
                        if let Err(error) = peer_cache.flush() {
                            warn!("cannot persist peer cache: {error}");
                        }
                        return;
                    }
                }
            }

            _ = reannounce.tick() => {
                let pending_announces: Vec<String> = to_announce.iter().cloned().collect();
                for root_hash in pending_announces {
                    announce(&mut swarm, &mut to_announce, &mut announce_queries, &root_hash);
                }
            }

            _ = cache_flush.tick() => {
                if let Err(error) = peer_cache.flush() {
                    warn!("cannot persist peer cache: {error}");
                }
            }

            _ = relay_retry.tick() => {
                let retries: Vec<_> = pending_relays
                    .iter()
                    .filter(|(peer, _)| !requested_relays.contains(peer))
                    .map(|(peer, address)| (*peer, address.clone()))
                    .collect();
                for (peer, address) in retries {
                    if swarm.connected_peers().any(|connected| connected == &peer) {
                        if requested_relays.len() >= MAX_DISCOVERED_RELAYS {
                            continue;
                        }
                        let circuit = address
                            .clone()
                            .with(Protocol::P2p(peer))
                            .with(Protocol::P2pCircuit);
                        match swarm.listen_on(circuit) {
                            Ok(_) => {
                                requested_relays.insert(peer);
                                pending_relays.remove(&peer);
                            }
                            Err(error) => debug!("cannot renew relay reservation with {peer}: {error}"),
                        }
                    } else {
                        let dial = address.with(Protocol::P2p(peer));
                        if let Err(error) = swarm.dial(dial) {
                            debug!("cannot retry relay {peer}: {error}");
                        }
                    }
                }
            }

            event = swarm.select_next_some() => {
                match event {
                    SwarmEvent::NewListenAddr { address, .. } => {
                        info!("listening on {address}");
                        if is_relayed(&address) {
                            // Keep advertising the fallback route even if a later DCUtR attempt fails.
                            swarm.add_external_address(address.clone());
                        }
                        let _ = event_tx.send(NodeEvent::Listening { address });
                    }

                    SwarmEvent::ExpiredListenAddr { address, .. } => {
                        if is_relayed(&address) {
                            swarm.remove_external_address(&address);
                            if let Some(peer) = relay_peer_from_address(&address) {
                                requested_relays.remove(&peer);
                                if let Some(relay_address) = relay_addresses.get(&peer) {
                                    pending_relays.insert(peer, relay_address.clone());
                                }
                            }
                        }
                    }

                    SwarmEvent::ConnectionEstablished { peer_id, endpoint, .. } => {
                        observe_peer(&store, &peer_id, true);
                        if peers.insert(peer_id) {
                            let _ = event_tx.send(NodeEvent::PeerDiscovered { peer: peer_id });
                        }
                        if !endpoint.is_relayed() {
                            peer_cache.observe(
                                peer_id,
                                endpoint.get_remote_address(),
                                relay_addresses.contains_key(&peer_id),
                                growl_econ::now_ms(),
                            );
                            if requested_relays.len() < MAX_DISCOVERED_RELAYS {
                                if let Some(relay_addr) = pending_relays.remove(&peer_id) {
                                    let circuit_addr = relay_addr
                                        .clone()
                                        .with(Protocol::P2p(peer_id))
                                        .with(Protocol::P2pCircuit);
                                    match swarm.listen_on(circuit_addr) {
                                        Ok(_) => {
                                            requested_relays.insert(peer_id);
                                        }
                                        Err(error) => {
                                            warn!("cannot request relay reservation from {peer_id}: {error}");
                                            pending_relays.insert(peer_id, relay_addr);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    SwarmEvent::ConnectionClosed { peer_id, num_established, .. } => {
                        // Keep the peer known if mDNS still sees it; the DHT
                        // will rediscover it anyway. Only surface expiry via mDNS.
                        debug!("connection closed to {peer_id}");
                        if num_established == 0 {
                            request_limits.remove(&peer_id);
                            requested_relays.remove(&peer_id);
                            if let Some(address) = relay_addresses.get(&peer_id) {
                                pending_relays.insert(peer_id, address.clone());
                            }
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Mdns(mdns::Event::Discovered(list))) => {
                        for (peer, addr) in list {
                            debug!("mDNS discovered {peer} at {addr}");
                            observe_peer(&store, &peer, true);
                            peer_cache.observe(
                                peer,
                                &addr,
                                relay_addresses.contains_key(&peer),
                                growl_econ::now_ms(),
                            );
                            swarm.add_peer_address(peer, addr.clone());
                            swarm.behaviour_mut().kad.add_address(&peer, addr);
                            if peers.insert(peer) {
                                let _ = event_tx.send(NodeEvent::PeerDiscovered { peer });
                            }
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Mdns(mdns::Event::Expired(list))) => {
                        for (peer, _) in list {
                            observe_peer(&store, &peer, false);
                            if peers.remove(&peer) {
                                let _ = event_tx.send(NodeEvent::PeerExpired { peer });
                            }
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Identify(
                        identify::Event::Received { peer_id, info, .. },
                    )) => {
                        let is_relay = info
                            .protocols
                            .iter()
                            .any(|protocol| protocol.to_string() == RELAY_HOP_PROTOCOL);
                        debug!("identify from {peer_id}: {} addrs, relay={is_relay}", info.listen_addrs.len());
                        for addr in info.listen_addrs.iter().take(32) {
                            peer_cache.observe(peer_id, addr, is_relay, growl_econ::now_ms());
                            swarm.behaviour_mut().kad.add_address(&peer_id, addr.clone());
                        }
                        if is_relay {
                            if let Some(address) = info.listen_addrs.iter().find(|addr| !is_relayed(addr)).cloned() {
                                relay_addresses.insert(peer_id, address.clone());
                                swarm.behaviour_mut().autonat.add_server(peer_id, Some(address));
                            }
                            if !requested_relays.contains(&peer_id)
                                && requested_relays.len() < MAX_DISCOVERED_RELAYS
                            {
                                if let Some(relay_addr) = relay_addresses.get(&peer_id).cloned() {
                                    let circuit_addr = relay_addr
                                        .clone()
                                        .with(Protocol::P2p(peer_id))
                                        .with(Protocol::P2pCircuit);
                                    match swarm.listen_on(circuit_addr) {
                                        Ok(_) => {
                                            info!("discovered relay {peer_id}; requesting reservation");
                                            requested_relays.insert(peer_id);
                                            pending_relays.remove(&peer_id);
                                        }
                                        Err(error) => {
                                            warn!("cannot use discovered relay {peer_id}: {error}");
                                            pending_relays.insert(peer_id, relay_addr);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Autonat(
                        autonat::Event::StatusChanged { old, new },
                    )) => {
                        info!("NAT status changed: {old:?} -> {new:?}");
                        if let autonat::NatStatus::Public(address) = new {
                            swarm.add_external_address(address);
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::RelayClient(event)) => {
                        match event {
                            relay::client::Event::ReservationReqAccepted {
                                relay_peer_id,
                                renewal,
                                limit,
                            } => info!(
                                "relay reservation accepted by {relay_peer_id} (renewal: {renewal}, limit: {limit:?})"
                            ),
                            relay::client::Event::OutboundCircuitEstablished {
                                relay_peer_id,
                                limit,
                            } => debug!(
                                "outbound circuit via {relay_peer_id} established (limit: {limit:?})"
                            ),
                            relay::client::Event::InboundCircuitEstablished {
                                src_peer_id,
                                limit,
                            } => debug!(
                                "inbound circuit from {src_peer_id} established (limit: {limit:?})"
                            ),
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Dcutr(event)) => {
                        match event.result {
                            Ok(_) => info!("direct connection upgraded through relay with {}", event.remote_peer_id),
                            Err(error) => warn!(
                                "hole punching with {} failed: {error}; keeping the relayed route",
                                event.remote_peer_id
                            ),
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Kad(kad::Event::OutboundQueryProgressed {
                        id,
                        result: kad::QueryResult::GetProviders(result),
                        ..
                    })) => {
                        match result {
                            Ok(kad::GetProvidersOk::FoundProviders { providers, .. }) => {
                                if let Some(search) = provider_searches.get_mut(&id) {
                                    search.providers.extend(providers);
                                }
                            }
                            Ok(kad::GetProvidersOk::FinishedWithNoAdditionalRecord { .. }) => {
                                if let Some(search) = provider_searches.remove(&id) {
                                    let _ = search.reply.send(search.providers.into_iter().collect());
                                }
                            }
                            Err(e) => {
                                debug!("get_providers failed: {e:?}");
                                if let Some(search) = provider_searches.remove(&id) {
                                    let _ = search.reply.send(search.providers.into_iter().collect());
                                }
                            }
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Kad(kad::Event::RoutingUpdated {
                        peer, addresses, ..
                    })) => {
                        debug!("kad routing updated with {peer}");
                        for address in addresses.iter() {
                            peer_cache.observe(
                                peer,
                                address,
                                relay_addresses.contains_key(&peer),
                                growl_econ::now_ms(),
                            );
                        }
                        observe_peer(&store, &peer, true);
                        if peers.insert(peer) {
                            let _ = event_tx.send(NodeEvent::PeerDiscovered { peer });
                        }
                        // New DHT peer — retry any pending announcements.
                        let pending_announces: Vec<String> = to_announce.iter().cloned().collect();
                        for root_hash in pending_announces {
                            announce(&mut swarm, &mut to_announce, &mut announce_queries, &root_hash);
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Kad(kad::Event::OutboundQueryProgressed {
                        id,
                        result: kad::QueryResult::StartProviding(result),
                        ..
                    })) => {
                        if let Some(root_hash) = announce_queries.remove(&id) {
                            match result {
                                Ok(_) => {
                                    info!("provider record stored for {root_hash}");
                                    to_announce.remove(&root_hash);
                                }
                                Err(e) => {
                                    debug!("provider query for {root_hash} failed: {e:?}, will retry");
                                }
                            }
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Index(
                        request_response::Event::Message { message, .. },
                    )) => match message {
                        request_response::Message::Request { channel, .. } => {
                            let _ = swarm.behaviour_mut().index.send_response(
                                channel,
                                IndexResponse::Rejected {
                                    reason: "this node is not an indexer".into(),
                                },
                            );
                        }
                        request_response::Message::Response { request_id, response } => {
                            if let Some(kind) = index_pending.remove(&request_id) {
                                deliver_index_response(kind, response);
                            }
                        }
                    },

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Index(
                        request_response::Event::OutboundFailure { request_id, error, .. },
                    )) => {
                        if let Some(kind) = index_pending.remove(&request_id) {
                            let message = format!("index request failed: {error:?}");
                            match kind {
                                PendingKind::Index(tx) => { let _ = tx.send(Err(message)); }
                                PendingKind::Search(tx) => { let _ = tx.send(Err(message)); }
                                _ => {}
                            }
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Verification(
                        request_response::Event::Message { peer, message, .. },
                    )) => match message {
                        request_response::Message::Request { request, channel, .. } => {
                            let decision = request_limits.check(peer);
                            let response = if decision == RequestDecision::Allowed {
                                serve_verification_request(&store, request)
                            } else {
                                VerificationResponse::RateLimited
                            };
                            if swarm.behaviour_mut().verification.send_response(channel, response).is_err() {
                                debug!("verification response channel for {peer} is already closed");
                            }
                            if decision == RequestDecision::Disconnect {
                                let _ = swarm.disconnect_peer_id(peer);
                            }
                        }
                        request_response::Message::Response { request_id, response } => {
                            if let Some(kind) = verification_pending.remove(&request_id) {
                                deliver_verification_response(kind, response);
                            }
                        }
                    },
                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Verification(
                        request_response::Event::OutboundFailure { request_id, error, .. },
                    )) => {
                        if let Some(kind) = verification_pending.remove(&request_id) {
                            let message = format!("verification request failed: {error:?}");
                            match kind {
                                PendingKind::VerificationReports(tx) => { let _ = tx.send(Err(message)); }
                                PendingKind::ReleaseCandidates(tx) => { let _ = tx.send(Err(message)); }
                                PendingKind::VerifierEvents(tx) => { let _ = tx.send(Err(message)); }
                                PendingKind::AntiSpamEvents(tx) => { let _ = tx.send(Err(message)); }
                                PendingKind::VerificationPublish => debug!("{message}"),
                                _ => {}
                            }
                        }
                    }
                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Verification(
                        request_response::Event::InboundFailure { peer, error, .. },
                    )) => {
                        debug!("inbound verification failure from {peer}: {error:?}");
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Exchange(
                        request_response::Event::Message { peer, message, .. },
                    )) => match message {
                        request_response::Message::Request { request, channel, .. } => {
                            let decision = request_limits.check(peer);
                            let response = if decision == RequestDecision::Allowed {
                                serve_request(
                                    &store,
                                    &identity,
                                    swarm.local_peer_id(),
                                    &peer,
                                    &seeder_accounts,
                                    request,
                                )
                            } else {
                                GrowlResponse::RateLimited
                            };
                            if swarm.behaviour_mut().exchange.send_response(channel, response).is_err() {
                                debug!("response channel for {peer} is already closed");
                            }
                            if decision == RequestDecision::Disconnect {
                                warn!("disconnecting {peer}: request rate limit repeatedly exceeded");
                                let _ = swarm.disconnect_peer_id(peer);
                            }
                        }
                        request_response::Message::Response { request_id, response } => {
                            if let Some(kind) = pending.remove(&request_id) {
                                deliver_response(kind, response);
                            }
                        }
                    },

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Exchange(
                        request_response::Event::OutboundFailure { request_id, error, .. },
                    )) => {
                        if let Some(kind) = pending.remove(&request_id) {
                            let msg = format!("outbound failure: {error:?}");
                            match kind {
                                PendingKind::Manifest(tx) => { let _ = tx.send(Err(msg)); }
                                PendingKind::Chunk(tx) => { let _ = tx.send(Err(msg)); }
                                PendingKind::Receipt => {
                                    debug!("receipt delivery failed: {msg}");
                                }
                                PendingKind::TransferReceipt(tx) => { let _ = tx.send(Err(msg)); }
                                _ => {}
                            }
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Exchange(
                        request_response::Event::InboundFailure { peer, error, .. },
                    )) => {
                        warn!("inbound failure from {peer}: {error:?}");
                    }

                    _ => {}
                }
            }
        }
    }
}

fn serve_verification_request(
    store: &SharedStore,
    request: VerificationRequest,
) -> VerificationResponse {
    match request {
        VerificationRequest::PublishReport { report } => {
            if !report.is_v2() {
                return VerificationResponse::Rejected {
                    reason: "only v2 reports are accepted".into(),
                };
            }
            match serde_json::to_vec(&report) {
                Ok(bytes) if bytes.len() > growl_verification::MAX_REPORT_BYTES => {
                    return VerificationResponse::Rejected {
                        reason: "report exceeds the size limit".into(),
                    };
                }
                Err(error) => {
                    return VerificationResponse::Rejected {
                        reason: error.to_string(),
                    };
                }
                _ => {}
            }
            let result = store
                .lock()
                .map_err(|error| error.to_string())
                .and_then(|store| {
                    store
                        .save_verification_report(&report)
                        .map_err(|error| error.to_string())
                });
            match result {
                Ok(()) => VerificationResponse::Accepted,
                Err(reason) => VerificationResponse::Rejected { reason },
            }
        }
        VerificationRequest::GetReports { release_id, manifest_hash, limit } => {
            let result = store
                .lock()
                .map_err(|error| error.to_string())
                .and_then(|store| {
                    store
                        .reports_for_subject(&release_id, &manifest_hash, limit.clamp(1, 32) as usize)
                        .map_err(|error| error.to_string())
                });
            match result {
                Ok(reports) => {
                    let mut bounded = Vec::new();
                    let mut bytes = 0usize;
                    for report in reports {
                        let size = serde_json::to_vec(&report).map(|value| value.len()).unwrap_or(usize::MAX);
                        if size > growl_verification::MAX_REPORT_BYTES
                            || bytes.saturating_add(size) > MAX_VERIFICATION_RESPONSE_BYTES as usize - 64 * 1024
                        {
                            continue;
                        }
                        bytes += size;
                        bounded.push(report);
                    }
                    VerificationResponse::Reports { reports: bounded }
                }
                Err(reason) => VerificationResponse::Rejected { reason },
            }
        }
        VerificationRequest::GetReleaseCandidates { since_ms, limit } => {
            let result = store
                .lock()
                .map_err(|error| error.to_string())
                .and_then(|store| {
                    store
                        .release_candidates(since_ms, limit.clamp(1, 64) as usize)
                        .map_err(|error| error.to_string())
                });
            match result {
                Ok(releases) => VerificationResponse::ReleaseCandidates { releases },
                Err(reason) => VerificationResponse::Rejected { reason },
            }
        }
        VerificationRequest::PublishVerifierEvent { event } => {
            let result = store
                .lock()
                .map_err(|error| error.to_string())
                .and_then(|store| store.save_verifier_event(&event).map_err(|error| error.to_string()));
            match result {
                Ok(()) => VerificationResponse::Accepted,
                Err(reason) => VerificationResponse::Rejected { reason },
            }
        }
        VerificationRequest::PublishAntiSpamEvent { event } => {
            let result = store
                .lock()
                .map_err(|error| error.to_string())
                .and_then(|store| store.save_antispam_event(&event).map_err(|error| error.to_string()));
            match result {
                Ok(_) => VerificationResponse::Accepted,
                Err(reason) => VerificationResponse::Rejected { reason },
            }
        }
        VerificationRequest::GetAntiSpamEvents { subject_id, after_event_id, limit } => {
            let result = store
                .lock()
                .map_err(|error| error.to_string())
                .and_then(|store| {
                    store
                        .antispam_events(&subject_id, after_event_id.as_deref(), limit.clamp(1, 64) as usize)
                        .map_err(|error| error.to_string())
                });
            match result {
                Ok(events) => VerificationResponse::AntiSpamEvents { events },
                Err(reason) => VerificationResponse::Rejected { reason },
            }
        }
        VerificationRequest::GetVerifierEvents { verifier_id } => {
            let result = store
                .lock()
                .map_err(|error| error.to_string())
                .and_then(|store| store.verifier_events(&verifier_id).map_err(|error| error.to_string()));
            match result {
                Ok(events) => VerificationResponse::VerifierEvents { events },
                Err(reason) => VerificationResponse::Rejected { reason },
            }
        }
    }
}

fn deliver_verification_response(kind: PendingKind, response: VerificationResponse) {
    match (kind, response) {
        (PendingKind::VerificationReports(tx), VerificationResponse::Reports { reports }) => {
            let _ = tx.send(Ok(reports));
        }
        (PendingKind::ReleaseCandidates(tx), VerificationResponse::ReleaseCandidates { releases }) => {
            let _ = tx.send(Ok(releases));
        }
        (PendingKind::VerifierEvents(tx), VerificationResponse::VerifierEvents { events }) => {
            let _ = tx.send(Ok(events));
        }
        (PendingKind::AntiSpamEvents(tx), VerificationResponse::AntiSpamEvents { events }) => {
            let _ = tx.send(Ok(events));
        }
        (PendingKind::VerificationPublish, VerificationResponse::Accepted) => {}
        (PendingKind::VerificationPublish, VerificationResponse::Rejected { reason }) => {
            debug!("verification publication rejected: {reason}");
        }
        (PendingKind::VerificationPublish, _) => {}
        (PendingKind::VerificationReports(tx), VerificationResponse::Rejected { reason }) => {
            let _ = tx.send(Err(reason));
        }
        (PendingKind::ReleaseCandidates(tx), VerificationResponse::Rejected { reason }) => {
            let _ = tx.send(Err(reason));
        }
        (PendingKind::VerifierEvents(tx), VerificationResponse::Rejected { reason }) => {
            let _ = tx.send(Err(reason));
        }
        (PendingKind::AntiSpamEvents(tx), VerificationResponse::Rejected { reason }) => {
            let _ = tx.send(Err(reason));
        }
        (PendingKind::VerificationReports(tx), VerificationResponse::RateLimited) => {
            let _ = tx.send(Err("peer rate limited the verification request".into()));
        }
        (PendingKind::ReleaseCandidates(tx), VerificationResponse::RateLimited) => {
            let _ = tx.send(Err("peer rate limited the verification request".into()));
        }
        (PendingKind::VerifierEvents(tx), VerificationResponse::RateLimited) => {
            let _ = tx.send(Err("peer rate limited the verification request".into()));
        }
        (PendingKind::AntiSpamEvents(tx), VerificationResponse::RateLimited) => {
            let _ = tx.send(Err("peer rate limited the anti-spam request".into()));
        }
        (PendingKind::VerificationReports(tx), _) => {
            let _ = tx.send(Err("peer returned an invalid verification response".into()));
        }
        (PendingKind::ReleaseCandidates(tx), _) => {
            let _ = tx.send(Err("peer returned an invalid verification response".into()));
        }
        (PendingKind::VerifierEvents(tx), _) => {
            let _ = tx.send(Err("peer returned an invalid verification response".into()));
        }
        (PendingKind::AntiSpamEvents(tx), _) => {
            let _ = tx.send(Err("peer returned an invalid anti-spam response".into()));
        }
        _ => {}
    }
}

/// Publish a provider record; the record stays queued in `to_announce`
/// until the DHT confirms the query succeeded (or is retried on failure).
fn announce(
    swarm: &mut Swarm<GrowlBehaviour>,
    to_announce: &mut HashSet<String>,
    announce_queries: &mut HashMap<kad::QueryId, String>,
    root_hash: &str,
) {
    let Some(key) = kad_key(root_hash) else {
        warn!("cannot announce invalid root hash {root_hash}");
        return;
    };
    to_announce.insert(root_hash.to_string());
    match swarm.behaviour_mut().kad.start_providing(key) {
        Ok(query_id) => {
            debug!("provider record query started for {root_hash}");
            announce_queries.insert(query_id, root_hash.to_string());
        }
        Err(e) => {
            warn!("cannot announce {root_hash} yet: {e:?} (will retry)");
        }
    }
}

/// Answer an inbound request from the local store.
fn serve_request(
    store: &SharedStore,
    identity: &libp2p::identity::Keypair,
    local_peer: &PeerId,
    peer: &PeerId,
    seeder_accounts: &SharedSeederAccounts,
    request: GrowlRequest,
) -> GrowlResponse {
    match request {
        GrowlRequest::GetManifest { root_hash } => {
            let entry = {
                let store = store.lock().unwrap();
                store.get_file(&root_hash).ok()
            };
            match entry {
                Some(e) => match Manifest::from_json(&e.manifest_json) {
                    Ok(manifest) if manifest.validate().is_ok() => {
                        GrowlResponse::Manifest { manifest }
                    }
                    _ => GrowlResponse::NotFound,
                },
                None => GrowlResponse::NotFound,
            }
        }
        GrowlRequest::GetChunk { root_hash, index } => {
            let entry = {
                let store = store.lock().unwrap();
                store.get_file(&root_hash).ok()
            };
            match entry {
                Some(e) => read_chunk(&e.local_path, &e.manifest_json, index)
                    .map(|data| GrowlResponse::Chunk {
                        index,
                        data_hex: hex::encode(data),
                    })
                    .unwrap_or(GrowlResponse::NotFound),
                None => GrowlResponse::NotFound,
            }
        }
        GrowlRequest::SubmitReceipt { receipt } => {
            if let Err(error) = handle_receipt(store, local_peer, peer, &receipt) {
                warn!("receipt from {peer}: {error}, dropped");
            }
            GrowlResponse::Ack
        }
        GrowlRequest::SubmitTransferReceipt { receipt, purchase_id, network } => {
            if let Err(reason) = handle_receipt(store, local_peer, peer, &receipt) {
                return GrowlResponse::TransferRejected { reason };
            }
            let account = seeder_accounts.lock().unwrap().get(network);
            let Some(account) = account else {
                return GrowlResponse::TransferRejected {
                    reason: format!("seeder has no verified {} payout account", network.as_str()),
                };
            };
            match TransferAttestation::co_sign(purchase_id, receipt, account, identity) {
                Ok(attestation) => GrowlResponse::TransferAttestation { attestation },
                Err(error) => GrowlResponse::TransferRejected { reason: error.to_string() },
            }
        }
    }
}

/// Validate and reward an inbound receipt.
///
/// Checks the signature, both peer bindings, timestamp window, chunk hash and
/// exact chunk length before any local statistics or monetary signatures change.
fn handle_receipt(
    store: &SharedStore,
    local_peer: &PeerId,
    peer: &PeerId,
    receipt: &Receipt,
) -> Result<(), String> {
    receipt.verify().map_err(|_| "bad signature".to_string())?;
    if receipt.downloader_peer != peer.to_string() {
        return Err("claims another downloader".into());
    }
    if receipt.seeder_peer != local_peer.to_string() {
        return Err("rewards another seeder".into());
    }
    if receipt.seeder_peer == receipt.downloader_peer {
        return Err("self-transfer".into());
    }
    if !growl_econ::receipt_timestamp_is_valid(receipt.timestamp_ms, growl_econ::now_ms()) {
        return Err("timestamp outside accepted window".into());
    }

    let store = store.lock().unwrap();
    let entry = store.get_file(&receipt.root_hash).map_err(|_| "unknown content".to_string())?;
    let manifest = Manifest::from_json(&entry.manifest_json).map_err(|_| "invalid local manifest".to_string())?;
    let expected = manifest.chunk_hashes.get(receipt.chunk_index as usize);
    if expected != Some(&receipt.chunk_hash) {
        return Err("chunk hash mismatch".into());
    }
    if manifest.chunk_len(receipt.chunk_index) != Some(receipt.bytes) {
        return Err("chunk length mismatch".into());
    }

    let outcome = store
        .record_receipt_with_reward(receipt, ReceiptDirection::Received)
        .map_err(|error| format!("failed to store receipt reward: {error}"))?;
    if outcome.duplicate {
        debug!("duplicate receipt from {peer}, ignored");
    } else {
        debug!(
            "receipt recorded: chunk {} of {} from {}; +{} bonus, +{} reputation",
            receipt.chunk_index,
            &receipt.root_hash[..8.min(receipt.root_hash.len())],
            peer,
            outcome.reward.bonus,
            outcome.reward.reputation
        );
    }
    Ok(())
}

fn observe_peer(store: &SharedStore, peer: &PeerId, online: bool) {
    let store = store.lock().unwrap();
    if let Err(e) = store.observe_peer(&peer.to_string(), online, growl_econ::now_ms()) {
        warn!("failed to record peer availability: {e}");
    }
}

fn read_chunk(path: &PathBuf, manifest_json: &str, index: u64) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let manifest = Manifest::from_json(manifest_json).ok()?;
    let len = manifest.chunk_len(index)? as usize;
    let offset = manifest.chunk_offset(index)?;
    let mut f = std::fs::File::open(path).ok()?;
    f.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = vec![0u8; len];
    f.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn deliver_index_response(kind: PendingKind, response: IndexResponse) {
    match (kind, response) {
        (PendingKind::Index(tx), IndexResponse::Indexed) => {
            let _ = tx.send(Ok(()));
        }
        (PendingKind::Index(tx), IndexResponse::Rejected { reason }) => {
            let _ = tx.send(Err(reason));
        }
        (PendingKind::Search(tx), IndexResponse::SearchResults { products }) => {
            let _ = tx.send(Ok(products));
        }
        (PendingKind::Search(tx), IndexResponse::Rejected { reason }) => {
            let _ = tx.send(Err(reason));
        }
        (PendingKind::Index(tx), IndexResponse::RateLimited) => {
            let _ = tx.send(Err("indexer rate limited the publication".into()));
        }
        (PendingKind::Search(tx), IndexResponse::RateLimited) => {
            let _ = tx.send(Err("indexer rate limited the search".into()));
        }
        (PendingKind::Index(tx), _) => {
            let _ = tx.send(Err("indexer returned an invalid publish response".into()));
        }
        (PendingKind::Search(tx), _) => {
            let _ = tx.send(Err("indexer returned an invalid search response".into()));
        }
        _ => {}
    }
}

fn deliver_response(kind: PendingKind, response: GrowlResponse) {
    match (kind, response) {
        (PendingKind::Manifest(tx), GrowlResponse::Manifest { manifest }) => {
            let _ = tx.send(Ok(Some(manifest)));
        }
        (PendingKind::Manifest(tx), _) => {
            let _ = tx.send(Ok(None));
        }
        (PendingKind::Chunk(tx), GrowlResponse::Chunk { data_hex, .. }) => {
            let _ = tx.send(Ok(hex::decode(data_hex).ok()));
        }
        (PendingKind::Chunk(tx), _) => {
            let _ = tx.send(Ok(None));
        }
        (PendingKind::Receipt, _) => {}
        (PendingKind::TransferReceipt(tx), GrowlResponse::TransferAttestation { attestation }) => {
            let _ = tx.send(Ok(attestation));
        }
        (PendingKind::TransferReceipt(tx), GrowlResponse::TransferRejected { reason }) => {
            let _ = tx.send(Err(reason));
        }
        (PendingKind::TransferReceipt(tx), _) => {
            let _ = tx.send(Err("peer returned an invalid transfer response".into()));
        }
        _ => {}
    }
}

/// Load the node identity from disk or generate and persist a new one.
pub fn load_or_generate_identity(
    path: Option<&std::path::Path>,
) -> anyhow::Result<libp2p::identity::Keypair> {
    use libp2p::identity::Keypair;
    if let Some(path) = path {
        if path.exists() {
            let bytes = std::fs::read(path)?;
            let key = Keypair::from_protobuf_encoding(&bytes)
                .map_err(|e| anyhow::anyhow!("invalid identity file {}: {e}", path.display()))?;
            return Ok(key);
        }
    }
    let key = Keypair::generate_ed25519();
    if let Some(path) = path {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, key.to_protobuf_encoding()?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_peer_address_and_strips_identity() {
        let peer = PeerId::random();
        let value = format!("/ip4/203.0.113.10/tcp/4001/p2p/{peer}");
        let (parsed_peer, address) = parse_bootstrap_addr(&value).unwrap();
        assert_eq!(parsed_peer, peer);
        assert_eq!(address.to_string(), "/ip4/203.0.113.10/tcp/4001");
    }

    #[test]
    fn peer_address_requires_expected_identity() {
        assert!(parse_bootstrap_addr("/ip4/127.0.0.1/tcp/4001").is_err());
    }

    #[test]
    fn request_rate_limiter_disconnects_persistent_abuse() {
        let mut limiter = RequestRateLimiter::default();
        let peer = PeerId::random();
        for _ in 0..MAX_REQUESTS_PER_PEER_PER_SECOND {
            assert_eq!(limiter.check(peer), RequestDecision::Allowed);
        }
        assert_eq!(limiter.check(peer), RequestDecision::RateLimited);
        for _ in 1..MAX_REJECTED_REQUESTS_BEFORE_DISCONNECT {
            limiter.check(peer);
        }
        assert_eq!(limiter.check(peer), RequestDecision::Disconnect);

        limiter.remove(&peer);
        assert_eq!(limiter.check(peer), RequestDecision::Allowed);
    }

    #[test]
    fn relayed_address_detection() {
        let address: Multiaddr = "/ip4/203.0.113.10/tcp/4001/p2p-circuit".parse().unwrap();
        assert!(is_relayed(&address));
        assert!(!is_relayed(&"/ip4/203.0.113.10/tcp/4001".parse().unwrap()));

        let relay = PeerId::random();
        let circuit: Multiaddr = format!("/ip4/203.0.113.10/tcp/4001/p2p/{relay}/p2p-circuit")
            .parse()
            .unwrap();
        assert_eq!(relay_peer_from_address(&circuit), Some(relay));
    }

    #[test]
    fn seeder_co_signs_only_valid_receipts_with_its_own_account() {
        let buyer = libp2p::identity::Keypair::generate_ed25519();
        let seeder = libp2p::identity::Keypair::generate_ed25519();
        let buyer_peer = buyer.public().to_peer_id();
        let seeder_peer = seeder.public().to_peer_id();
        let path = std::env::temp_dir().join(format!(
            "growl-p2p-attestation-{}-{}",
            std::process::id(),
            growl_econ::now_ms()
        ));
        std::fs::write(&path, b"test-chunk").unwrap();
        let manifest = Manifest::from_file_with_chunk_size(&path, 1024).unwrap();
        let store = Arc::new(Mutex::new(Store::open_in_memory().unwrap()));
        store
            .lock()
            .unwrap()
            .upsert_file(&manifest, growl_store::FileRole::Seeding, &path)
            .unwrap();
        let receipt = Receipt::sign(
            growl_econ::ReceiptDraft {
                root_hash: manifest.root_hash.clone(),
                chunk_index: 0,
                chunk_hash: manifest.chunk_hashes[0].clone(),
                bytes: manifest.size,
                seeder_peer: seeder_peer.to_string(),
                timestamp_ms: growl_econ::now_ms(),
            },
            &buyer,
        )
        .unwrap();
        let accounts = SharedSeederAccounts::default();
        let request = || GrowlRequest::SubmitTransferReceipt {
            receipt: receipt.clone(),
            purchase_id: "01".repeat(32),
            network: PaymentNetwork::Evm,
        };

        let missing_account = serve_request(
            &store,
            &seeder,
            &seeder_peer,
            &buyer_peer,
            &accounts,
            request(),
        );
        assert!(matches!(missing_account, GrowlResponse::TransferRejected { .. }));

        let account = format!("0x{}", "88".repeat(20));
        accounts.lock().unwrap().evm = Some(account.clone());
        let response = serve_request(
            &store,
            &seeder,
            &seeder_peer,
            &buyer_peer,
            &accounts,
            request(),
        );
        match response {
            GrowlResponse::TransferAttestation { mut attestation } => {
                assert_eq!(attestation.seeder_account, account);
                attestation.countersign(&buyer).unwrap();
                attestation.verify().unwrap();
            }
            other => panic!("expected attestation, got {other:?}"),
        }

        let mut invalid = receipt.clone();
        invalid.chunk_hash = "00".repeat(32);
        let rejected = serve_request(
            &store,
            &seeder,
            &seeder_peer,
            &buyer_peer,
            &accounts,
            GrowlRequest::SubmitTransferReceipt {
                receipt: invalid,
                purchase_id: "01".repeat(32),
                network: PaymentNetwork::Evm,
            },
        );
        assert!(matches!(rejected, GrowlResponse::TransferRejected { .. }));
        std::fs::remove_file(path).unwrap();
    }

    fn test_directory(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "growl-node-{name}-{}-{}",
            std::process::id(),
            growl_econ::now_ms()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn unused_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn empty_store() -> SharedStore {
        Arc::new(Mutex::new(Store::open_in_memory().unwrap()))
    }

    #[tokio::test]
    async fn cached_peers_rejoin_dht_without_original_bootstrap_config() {
        let directory = test_directory("restart");
        let port = unused_port();
        let first = Node::start(
            empty_store(),
            NodeConfig {
                port,
                mdns: false,
                ..NodeConfig::default()
            },
        )
        .await
        .unwrap();
        let bootstrap = format!("/ip4/127.0.0.1/tcp/{port}/p2p/{}", first.peer_id);
        let cache_path = directory.join("peer-cache.json");
        let second = Node::start(
            empty_store(),
            NodeConfig {
                bootstrap: vec![bootstrap],
                mdns: false,
                peer_cache_path: Some(cache_path.clone()),
                ..NodeConfig::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(second.wait_for_peer(Duration::from_secs(10)).await, Some(first.peer_id));
        second.shutdown().await;
        assert!(cache_path.exists());

        let restarted = Node::start(
            empty_store(),
            NodeConfig {
                mdns: false,
                peer_cache_path: Some(cache_path),
                ..NodeConfig::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            restarted.wait_for_peer(Duration::from_secs(10)).await,
            Some(first.peer_id),
            "cached address should bootstrap a node with no configured servers"
        );
        restarted.shutdown().await;
        first.shutdown().await;
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn relay_is_discovered_by_protocol_without_manual_relay_config() {
        let directory = test_directory("relay-discovery");
        let relay_identity = directory.join("relay.key");
        let relay_peer: PeerId = peer_id_at(&relay_identity).unwrap().parse().unwrap();
        let relay_port = unused_port();
        let relay_address: Multiaddr = format!("/ip4/127.0.0.1/tcp/{relay_port}").parse().unwrap();
        let relay_task = tokio::spawn(crate::relay::run_relay(crate::relay::RelayConfig {
            port: relay_port,
            identity_path: Some(relay_identity),
            external_addresses: vec![relay_address.to_string()],
            ..crate::relay::RelayConfig::default()
        }));
        tokio::time::sleep(Duration::from_millis(200)).await;

        let cache_path = directory.join("peer-cache.json");
        let node = Node::start(
            empty_store(),
            NodeConfig {
                bootstrap: vec![format!("{relay_address}/p2p/{relay_peer}")],
                relays: vec![],
                mdns: false,
                peer_cache_path: Some(cache_path.clone()),
                ..NodeConfig::default()
            },
        )
        .await
        .unwrap();
        let reservation = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if node.listen_addresses().await.iter().any(is_relayed) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        assert!(reservation.is_ok(), "Identify should trigger a relay reservation");
        node.shutdown().await;
        relay_task.abort();

        let cache = PeerCache::load(Some(cache_path)).unwrap();
        assert!(cache.entries().iter().any(|entry| entry.relay));
        std::fs::remove_dir_all(directory).unwrap();
    }
}
