//! The libp2p node: swarm setup, mDNS discovery, request serving and
//! a command-based async API for the rest of the app.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use libp2p::swarm::{NetworkBehaviour, SwarmEvent};
use libp2p::{mdns, noise, request_response, tcp, yamux, Multiaddr, PeerId, StreamProtocol, Swarm};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};

use growl_core::Manifest;
use growl_store::Store;

use crate::protocol::{GrowlRequest, GrowlResponse, PROTOCOL_NAME};

/// Shared handle to the local store (rusqlite Connection is Send, not Sync).
pub type SharedStore = Arc<Mutex<Store>>;

#[derive(NetworkBehaviour)]
pub struct GrowlBehaviour {
    mdns: mdns::tokio::Behaviour,
    exchange: request_response::json::Behaviour<GrowlRequest, GrowlResponse>,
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
    ConnectedPeers {
        reply: oneshot::Sender<Vec<PeerId>>,
    },
    Shutdown,
}

enum PendingKind {
    Manifest(oneshot::Sender<Result<Option<Manifest>, String>>),
    Chunk(oneshot::Sender<Result<Option<Vec<u8>>, String>>),
}

/// A running P2P node. Owns the swarm event loop; interact with it
/// through the async methods, which forward commands to the loop.
/// Cheap to clone — clones share the same underlying node.
#[derive(Clone)]
pub struct Node {
    pub peer_id: PeerId,
    cmd_tx: mpsc::Sender<Command>,
    event_tx: tokio::sync::broadcast::Sender<NodeEvent>,
    task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl Node {
    /// Build a node, start listening on TCP `port` (0 = OS-assigned) and
    /// spawn the event loop. Serves every file registered in `store`.
    pub async fn start(store: SharedStore, port: u16) -> anyhow::Result<Self> {
        let mut swarm = libp2p::SwarmBuilder::with_new_identity()
            .with_tokio()
            .with_tcp(
                tcp::Config::default(),
                noise::Config::new,
                yamux::Config::default,
            )?
            .with_behaviour(|key| {
                let peer_id = key.public().to_peer_id();
                let mdns = mdns::tokio::Behaviour::new(mdns::Config::default(), peer_id)
                    .expect("mdns init");
                let exchange = request_response::json::Behaviour::new(
                    [(StreamProtocol::new(PROTOCOL_NAME), request_response::ProtocolSupport::Full)],
                    request_response::Config::default()
                        .with_request_timeout(Duration::from_secs(60)),
                );
                GrowlBehaviour { mdns, exchange }
            })?
            .with_swarm_config(|cfg| cfg.with_idle_connection_timeout(Duration::from_secs(120)))
            .build();

        swarm.listen_on(format!("/ip4/0.0.0.0/tcp/{port}").parse()?)?;

        let peer_id = *swarm.local_peer_id();
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let (event_tx, _) = tokio::sync::broadcast::channel(256);

        let task = tokio::spawn(event_loop(swarm, store, cmd_rx, event_tx.clone()));

        Ok(Node {
            peer_id,
            cmd_tx,
            event_tx,
            task: Arc::new(Mutex::new(Some(task))),
        })
    }

    /// Subscribe to node events (new listen addresses, peer discovery).
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<NodeEvent> {
        self.event_tx.subscribe()
    }

    /// Currently known peers (discovered via mDNS and still connected/known).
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

    /// Stop the node.
    pub async fn shutdown(self) {
        let _ = self.cmd_tx.send(Command::Shutdown).await;
        let task = self.task.lock().unwrap().take();
        if let Some(task) = task {
            let _ = task.await;
        }
    }
}

async fn event_loop(
    mut swarm: Swarm<GrowlBehaviour>,
    store: SharedStore,
    mut cmd_rx: mpsc::Receiver<Command>,
    event_tx: tokio::sync::broadcast::Sender<NodeEvent>,
) {
    let mut peers: HashSet<PeerId> = HashSet::new();
    let mut pending: HashMap<request_response::OutboundRequestId, PendingKind> = HashMap::new();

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
                    Command::ConnectedPeers { reply } => {
                        let _ = reply.send(peers.iter().copied().collect());
                    }
                    Command::Shutdown => {
                        info!("node shutting down");
                        return;
                    }
                }
            }

            event = swarm.select_next_some() => {
                match event {
                    SwarmEvent::NewListenAddr { address, .. } => {
                        info!("listening on {address}");
                        let _ = event_tx.send(NodeEvent::Listening { address });
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Mdns(mdns::Event::Discovered(list))) => {
                        for (peer, addr) in list {
                            debug!("mDNS discovered {peer} at {addr}");
                            swarm.add_peer_address(peer, addr);
                            if peers.insert(peer) {
                                let _ = event_tx.send(NodeEvent::PeerDiscovered { peer });
                            }
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Mdns(mdns::Event::Expired(list))) => {
                        for (peer, _) in list {
                            if peers.remove(&peer) {
                                let _ = event_tx.send(NodeEvent::PeerExpired { peer });
                            }
                        }
                    }

                    SwarmEvent::Behaviour(GrowlBehaviourEvent::Exchange(
                        request_response::Event::Message { peer, message, .. },
                    )) => match message {
                        request_response::Message::Request { request, channel, .. } => {
                            let response = serve_request(&store, request);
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

/// Answer an inbound request from the local store.
fn serve_request(store: &SharedStore, request: GrowlRequest) -> GrowlResponse {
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
    }
}

fn read_chunk(path: &PathBuf, manifest_json: &str, index: u64) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let manifest = Manifest::from_json(manifest_json).ok()?;
    let len = manifest.chunk_len(index)? as usize;
    let mut f = std::fs::File::open(path).ok()?;
    f.seek(SeekFrom::Start(index * manifest.chunk_size as u64)).ok()?;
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
    }
}
