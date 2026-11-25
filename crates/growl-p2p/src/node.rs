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
use std::time::Duration;

use futures::StreamExt;
use libp2p::swarm::behaviour::toggle::Toggle;
use libp2p::swarm::{NetworkBehaviour, SwarmEvent};
use libp2p::{
    identify, kad, mdns, multiaddr::Protocol, noise, request_response, tcp, yamux, Multiaddr,
    PeerId, StreamProtocol, Swarm,
};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};

use growl_core::Manifest;
use growl_econ::Receipt;
use growl_store::econ::ReceiptDirection;
use growl_store::Store;

use crate::protocol::{GrowlRequest, GrowlResponse, PROTOCOL_NAME};

/// Shared handle to the local store (rusqlite Connection is Send, not Sync).
pub type SharedStore = Arc<Mutex<Store>>;

/// How often we retry provider announcements that failed because the
/// routing table was empty (e.g. node started before any peer was known).
const REANNOUNCE_INTERVAL: Duration = Duration::from_secs(30);

#[derive(NetworkBehaviour)]
pub struct GrowlBehaviour {
    mdns: Toggle<mdns::tokio::Behaviour>,
    kad: kad::Behaviour<kad::store::MemoryStore>,
    identify: identify::Behaviour,
    exchange: request_response::json::Behaviour<GrowlRequest, GrowlResponse>,
}

/// Startup options for a node.
#[derive(Debug, Clone, Default)]
pub struct NodeConfig {
    /// TCP port to listen on (0 = OS-assigned).
    pub port: u16,
    /// Bootstrap peers as multiaddrs, e.g. "/ip4/1.2.3.4/tcp/4001/p2p/<PeerId>".
    pub bootstrap: Vec<String>,
    /// Enable mDNS local-network discovery (default true).
    pub mdns: bool,
    /// Where the node identity (Ed25519 keypair) is persisted. Stable
    /// identity matters for the economy: receipts reference peer ids.
    pub identity_path: Option<PathBuf>,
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
    ConnectedPeers {
        reply: oneshot::Sender<Vec<PeerId>>,
    },
    StartProviding {
        root_hash: String,
    },
    FindProviders {
        root_hash: String,
        reply: oneshot::Sender<Vec<PeerId>>,
    },
    Shutdown,
}

enum PendingKind {
    Manifest(oneshot::Sender<Result<Option<Manifest>, String>>),
    Chunk(oneshot::Sender<Result<Option<Vec<u8>>, String>>),
    /// Fire-and-forget receipt delivery.
    Receipt,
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
    task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl Node {
    /// Build a node, start listening and spawn the event loop.
    /// Serves every file registered in `store`.
    pub async fn start(store: SharedStore, config: NodeConfig) -> anyhow::Result<Self> {
        let bootstrap = config.bootstrap.clone();
        let mdns_enabled = config.mdns;
        let identity = load_or_generate_identity(config.identity_path.as_deref())?;
        let peer_id = identity.public().to_peer_id();

        let mut swarm = libp2p::SwarmBuilder::with_existing_identity(identity.clone())
            .with_tokio()
            .with_tcp(
                tcp::Config::default(),
                noise::Config::new,
                yamux::Config::default,
            )?
            .with_behaviour(|key| {
                let peer_id = key.public().to_peer_id();

                let mdns_behaviour = if mdns_enabled {
                    mdns::tokio::Behaviour::new(mdns::Config::default(), peer_id)
                        .ok()
                } else {
                    None
                };

                let mut kad = kad::Behaviour::new(
                    peer_id,
                    kad::store::MemoryStore::new(peer_id),
                );
                // Server mode: we answer DHT queries and store provider records.
                kad.set_mode(Some(kad::Mode::Server));

                let identify = identify::Behaviour::new(identify::Config::new(
                    "/growl/1.0.0".to_string(),
                    key.public(),
                ));

                let exchange = request_response::json::Behaviour::new(
                    [(StreamProtocol::new(PROTOCOL_NAME), request_response::ProtocolSupport::Full)],
                    request_response::Config::default()
                        .with_request_timeout(Duration::from_secs(60)),
                );

                GrowlBehaviour {
                    mdns: Toggle::from(mdns_behaviour),
                    kad,
                    identify,
                    exchange,
                }
            })?
            .with_swarm_config(|cfg| cfg.with_idle_connection_timeout(Duration::from_secs(120)))
            .build();

        swarm.listen_on(format!("/ip4/0.0.0.0/tcp/{}", config.port).parse()?)?;

        // Feed bootstrap peers into the DHT and boot it.
        for addr_str in &bootstrap {
            match parse_bootstrap_addr(addr_str) {
                Ok((peer, addr)) => {
                    info!("bootstrap peer: {peer} at {addr}");
                    swarm.behaviour_mut().kad.add_address(&peer, addr);
                }
                Err(e) => warn!("invalid bootstrap address {addr_str:?}: {e}"),
            }
        }
        if !bootstrap.is_empty() {
            if let Err(e) = swarm.behaviour_mut().kad.bootstrap() {
                warn!("kad bootstrap failed: {e:?}");
            }
        }

        let peer_id = *swarm.local_peer_id();
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let (event_tx, _) = tokio::sync::broadcast::channel(256);

        let task = tokio::spawn(event_loop(swarm, store, cmd_rx, event_tx.clone()));

        Ok(Node {
            peer_id,
            identity,
            cmd_tx,
            event_tx,
            task: Arc::new(Mutex::new(Some(task))),
        })
    }

    /// The node's persistent identity (used to sign receipts).
    pub fn identity(&self) -> &libp2p::identity::Keypair {
        &self.identity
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

/// "/ip4/1.2.3.4/tcp/4001/p2p/<PeerId>" -> (PeerId, "/ip4/1.2.3.4/tcp/4001")
fn parse_bootstrap_addr(s: &str) -> anyhow::Result<(PeerId, Multiaddr)> {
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

async fn event_loop(
    mut swarm: Swarm<GrowlBehaviour>,
    store: SharedStore,
    mut cmd_rx: mpsc::Receiver<Command>,
    event_tx: tokio::sync::broadcast::Sender<NodeEvent>,
) {
    let mut peers: HashSet<PeerId> = HashSet::new();
    let mut pending: HashMap<request_response::OutboundRequestId, PendingKind> = HashMap::new();
    let mut provider_searches: HashMap<kad::QueryId, ProviderSearch> = HashMap::new();
    /// Content we want to announce; retried until the DHT accepts it.
    let mut to_announce: HashSet<String> = HashSet::new();
    /// In-flight start_providing queries -> root hash.
    let mut announce_queries: HashMap<kad::QueryId, String> = HashMap::new();
    let mut reannounce = tokio::time::interval(REANNOUNCE_INTERVAL);
    reannounce.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    Command::GetManifest { peer, root_hash, reply } => {
                        let id = swarm.behaviour_mut().exchange.send_request(
                            &peer,
                            GrowlRequest::GetManifest { root_hash },
                        );
                        pending.insert(id, PendingKind::Manifest(reply));
                    }
                    Command::GetChunk { peer, root_hash, index, reply } => {
                        let id = swarm.behaviour_mut().exchange.send_request(
                            &peer,
                            GrowlRequest::GetChunk { root_hash, index },
                        );
                        pending.insert(id, PendingKind::Chunk(reply));
                    }
                    Command::SubmitReceipt { peer, receipt } => {
                        let id = swarm
                            .behaviour_mut()
                            .exchange
                            .send_request(&peer, GrowlRequest::SubmitReceipt { receipt });
                        pending.insert(id, PendingKind::Receipt);
                    }
                    Command::ConnectedPeers { reply } => {
                        let _ = reply.send(peers.iter().copied().collect());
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
                    Command::Shutdown => {
                        info!("node shutting down");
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

            event = swarm.select_next_some() => {
                match event {
                    SwarmEvent::NewListenAddr { address, .. } => {
                        info!("listening on {address}");
                        let _ = event_tx.send(NodeEvent::Listening { address });
                    }

                    SwarmEvent::ConnectionEstablished { peer_id, .. } => {
                        observe_peer(&store, &peer_id, true);
                        if peers.insert(peer_id) {
                            let _ = event_tx.send(NodeEvent::PeerDiscovered { peer: peer_id });
                        }
                    }

                    SwarmEvent::ConnectionClosed { peer_id, .. } => {
                        // Keep the peer known if mDNS still sees it; the DHT
                        // will rediscover it anyway. Only surface expiry via mDNS.
                        debug!("connection closed to {peer_id}");
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Mdns(mdns::Event::Discovered(list))) => {
                        for (peer, addr) in list {
                            debug!("mDNS discovered {peer} at {addr}");
                            observe_peer(&store, &peer, true);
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
                        debug!("identify from {peer_id}: {} addrs", info.listen_addrs.len());
                        for addr in info.listen_addrs {
                            swarm.behaviour_mut().kad.add_address(&peer_id, addr);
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
                        peer, ..
                    })) => {
                        debug!("kad routing updated with {peer}");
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

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Exchange(
                        request_response::Event::Message { peer, message, .. },
                    )) => match message {
                        request_response::Message::Request { request, channel, .. } => {
                            let response = serve_request(&store, swarm.local_peer_id(), &peer, request);
                            if swarm.behaviour_mut().exchange.send_response(channel, response).is_err() {
                                warn!("failed to send response to {peer}");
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
    local_peer: &PeerId,
    peer: &PeerId,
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
                    Ok(manifest) => GrowlResponse::Manifest { manifest },
                    Err(_) => GrowlResponse::NotFound,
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
            handle_receipt(store, local_peer, peer, receipt);
            GrowlResponse::Ack
        }
    }
}

/// Validate and reward an inbound receipt.
///
/// Checks the Ed25519 signature, both peer bindings, timestamp window, chunk
/// hash and exact chunk length before any local statistics are changed.
fn handle_receipt(store: &SharedStore, local_peer: &PeerId, peer: &PeerId, receipt: Receipt) {
    if receipt.verify().is_err() {
        warn!("receipt from {peer}: bad signature, dropped");
        return;
    }
    if receipt.downloader_peer != peer.to_string() {
        warn!("receipt from {peer}: claims another downloader, dropped");
        return;
    }
    if receipt.seeder_peer != local_peer.to_string() {
        warn!("receipt from {peer}: rewards another seeder, dropped");
        return;
    }
    if receipt.seeder_peer == receipt.downloader_peer {
        warn!("receipt from {peer}: self-transfer, dropped");
        return;
    }
    if !growl_econ::receipt_timestamp_is_valid(receipt.timestamp_ms, growl_econ::now_ms()) {
        warn!("receipt from {peer}: timestamp outside accepted window, dropped");
        return;
    }

    let store = store.lock().unwrap();
    let Ok(entry) = store.get_file(&receipt.root_hash) else {
        debug!("receipt from {peer}: unknown content, dropped");
        return;
    };
    let Ok(manifest) = Manifest::from_json(&entry.manifest_json) else {
        return;
    };
    let expected = manifest
        .chunk_hashes
        .get(receipt.chunk_index as usize);
    if expected != Some(&receipt.chunk_hash) {
        warn!("receipt from {peer}: chunk hash mismatch, dropped");
        return;
    }
    if manifest.chunk_len(receipt.chunk_index) != Some(receipt.bytes) {
        warn!("receipt from {peer}: chunk length mismatch, dropped");
        return;
    }

    match store.record_receipt_with_reward(&receipt, ReceiptDirection::Received) {
        Ok(outcome) if outcome.duplicate => {
            debug!("duplicate receipt from {peer}, ignored")
        }
        Ok(outcome) => debug!(
            "receipt recorded: chunk {} of {} from {}; +{} bonus, +{} reputation",
            receipt.chunk_index,
            &receipt.root_hash[..8.min(receipt.root_hash.len())],
            peer,
            outcome.reward.bonus,
            outcome.reward.reputation
        ),
        Err(e) => warn!("failed to store receipt reward: {e}"),
    }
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
    }
    Ok(key)
}
