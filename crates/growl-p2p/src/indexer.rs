//! Independent product indexer.
//!
//! Indexers are disposable, interoperable views over content-addressed IPFS
//! documents. A publisher announces CIDs; the indexer independently resolves
//! and verifies them. Clients repeat the same verification on search results,
//! so a malicious or unavailable indexer cannot redefine product content.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{ensure, Context};
use futures::StreamExt;
use libp2p::swarm::{NetworkBehaviour, SwarmEvent};
use libp2p::{autonat, identify, kad, noise, request_response, tcp, yamux, Multiaddr, StreamProtocol};
use libp2p_connection_limits::ConnectionLimits;
use rusqlite::{params, Connection};
use tokio::sync::{mpsc, Semaphore};
use tracing::{debug, info, warn};

use crate::discovery::{verify_publication, ContentAddressedStore, IpfsClient, PublishedProduct, VerifiedProduct};
use crate::node::{load_or_generate_identity, parse_bootstrap_addr};
use crate::protocol::{IndexRequest, IndexResponse, IndexedProduct, INDEX_PROTOCOL_NAME};

const MAX_INDEX_REQUEST_BYTES: u64 = 2 * 1024 * 1024;
const MAX_INDEX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CONCURRENT_STREAMS: usize = 32;
const MAX_SEARCH_RESULTS: u32 = 100;
const MAX_QUERY_BYTES: usize = 512;

#[derive(Debug)]
pub enum IndexError {
    Store(rusqlite::Error),
    Json(serde_json::Error),
    Io(std::io::Error),
    InvalidQuery(String),
}

impl std::fmt::Display for IndexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(error) => write!(f, "index database: {error}"),
            Self::Json(error) => write!(f, "stored publication: {error}"),
            Self::Io(error) => write!(f, "index storage: {error}"),
            Self::InvalidQuery(error) => write!(f, "invalid query: {error}"),
        }
    }
}

impl std::error::Error for IndexError {}

impl From<std::io::Error> for IndexError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<rusqlite::Error> for IndexError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Store(value)
    }
}

impl From<serde_json::Error> for IndexError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

/// Local searchable materialization of independently verified publications.
pub struct IndexStore {
    conn: Connection,
}

impl IndexStore {
    pub fn open(path: &std::path::Path) -> Result<Self, IndexError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::initialize(conn)
    }

    pub fn open_in_memory() -> Result<Self, IndexError> {
        Self::initialize(Connection::open_in_memory()?)
    }

    fn initialize(conn: Connection) -> Result<Self, IndexError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS products (
                 metadata_cid TEXT PRIMARY KEY,
                 root_hash TEXT NOT NULL,
                 product TEXT NOT NULL,
                 content_version INTEGER NOT NULL,
                 title TEXT NOT NULL,
                 description TEXT NOT NULL,
                 tags_json TEXT NOT NULL,
                 author_peer TEXT NOT NULL,
                 published_at_ms INTEGER NOT NULL,
                 publication_json TEXT NOT NULL,
                 name TEXT NOT NULL,
                 size INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS products_by_product
                 ON products(product, content_version DESC);
             CREATE INDEX IF NOT EXISTS products_by_date
                 ON products(published_at_ms DESC);",
        )?;
        Ok(Self { conn })
    }

    pub fn insert_verified(&self, verified: &VerifiedProduct) -> Result<(), IndexError> {
        let metadata = &verified.publication.metadata;
        self.conn.execute(
            "INSERT INTO products (
                 metadata_cid, root_hash, product, content_version, title,
                 description, tags_json, author_peer, published_at_ms,
                 publication_json, name, size
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(metadata_cid) DO UPDATE SET
                 root_hash = excluded.root_hash,
                 product = excluded.product,
                 content_version = excluded.content_version,
                 title = excluded.title,
                 description = excluded.description,
                 tags_json = excluded.tags_json,
                 author_peer = excluded.author_peer,
                 published_at_ms = excluded.published_at_ms,
                 publication_json = excluded.publication_json,
                 name = excluded.name,
                 size = excluded.size",
            params![
                verified.publication.metadata_cid,
                metadata.root_hash,
                metadata.product,
                metadata.content_version,
                metadata.title,
                metadata.description,
                serde_json::to_string(&metadata.tags)?,
                metadata.author_peer,
                metadata.published_at_ms as i64,
                serde_json::to_string(&verified.publication)?,
                verified.manifest.name,
                verified.manifest.size as i64,
            ],
        )?;
        Ok(())
    }

    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<IndexedProduct>, IndexError> {
        if query.len() > MAX_QUERY_BYTES || query.chars().any(char::is_control) {
            return Err(IndexError::InvalidQuery(
                "query is too long or contains control characters".into(),
            ));
        }
        let limit = limit.clamp(1, MAX_SEARCH_RESULTS);
        let needle = query.trim().to_lowercase();
        let mut statement = self.conn.prepare(
            "SELECT publication_json, name, size FROM products
             WHERE ?1 = ''
                OR instr(lower(product), ?1) > 0
                OR instr(lower(title), ?1) > 0
                OR instr(lower(description), ?1) > 0
                OR instr(lower(tags_json), ?1) > 0
                OR instr(lower(author_peer), ?1) > 0
                OR instr(lower(root_hash), ?1) > 0
             ORDER BY published_at_ms DESC, metadata_cid ASC
             LIMIT ?2",
        )?;
        let rows = statement.query_map(params![needle, limit], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)? as u64,
            ))
        })?;
        let mut products = Vec::new();
        for row in rows {
            let (publication, name, size) = row?;
            products.push(IndexedProduct {
                publication: serde_json::from_str(&publication)?,
                name,
                size,
            });
        }
        Ok(products)
    }
}

/// Verify an announcement before it reaches the searchable database.
pub async fn verify_and_index<C: ContentAddressedStore + ?Sized>(
    store: &IndexStore,
    content: &C,
    publication: &PublishedProduct,
) -> Result<(), String> {
    let verified = verify_publication(content, publication)
        .await
        .map_err(|error| error.to_string())?;
    store.insert_verified(&verified).map_err(|error| error.to_string())
}

#[derive(Debug, Clone)]
pub struct IndexerConfig {
    pub port: u16,
    pub identity_path: Option<PathBuf>,
    pub database_path: PathBuf,
    /// Any independent Kubo RPC endpoints; at least one is required.
    pub ipfs_api: Vec<String>,
    pub bootstrap: Vec<String>,
    pub external_addresses: Vec<String>,
    pub max_concurrent_publications: usize,
}

impl Default for IndexerConfig {
    fn default() -> Self {
        Self {
            port: 4003,
            identity_path: None,
            database_path: PathBuf::from("./growl-indexer-data/index.db"),
            ipfs_api: vec![],
            bootstrap: vec![],
            external_addresses: vec![],
            max_concurrent_publications: 16,
        }
    }
}

#[derive(NetworkBehaviour)]
struct IndexerBehaviour {
    identify: identify::Behaviour,
    autonat: autonat::Behaviour,
    kad: kad::Behaviour<kad::store::MemoryStore>,
    index: request_response::json::Behaviour<IndexRequest, IndexResponse>,
    limits: libp2p_connection_limits::Behaviour,
}

/// Run a standalone indexer until Ctrl+C.
pub async fn run_indexer(config: IndexerConfig) -> anyhow::Result<()> {
    ensure!(!config.ipfs_api.is_empty(), "at least one --ipfs-api is required");
    ensure!(
        config.max_concurrent_publications > 0,
        "max_concurrent_publications must be positive"
    );
    let content = IpfsClient::new(config.ipfs_api.clone())?;
    let store = Arc::new(Mutex::new(IndexStore::open(&config.database_path)?));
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
            let codec = request_response::json::codec::Codec::<IndexRequest, IndexResponse>::default()
                .set_request_size_maximum(MAX_INDEX_REQUEST_BYTES)
                .set_response_size_maximum(MAX_INDEX_RESPONSE_BYTES);
            IndexerBehaviour {
                identify: identify::Behaviour::new(
                    identify::Config::new_with_signed_peer_record(
                        "/growl-indexer/1.0.0".into(),
                        key,
                    )
                    .with_push_listen_addr_updates(true)
                    .with_cache_size(256),
                ),
                autonat: autonat::Behaviour::new(peer_id, autonat::Config::default()),
                kad,
                index: request_response::json::Behaviour::with_codec(
                    codec,
                    [(
                        StreamProtocol::new(INDEX_PROTOCOL_NAME),
                        request_response::ProtocolSupport::Full,
                    )],
                    request_response::Config::default()
                        .with_request_timeout(Duration::from_secs(60))
                        .with_max_concurrent_streams(MAX_CONCURRENT_STREAMS),
                ),
                limits: libp2p_connection_limits::Behaviour::new(index_connection_limits()),
            }
        })?
        .with_swarm_config(|cfg| {
            cfg.with_max_negotiating_inbound_streams(32)
                .with_idle_connection_timeout(Duration::from_secs(120))
        })
        .build();

    swarm.listen_on(format!("/ip4/0.0.0.0/tcp/{}", config.port).parse()?)?;
    for address in &config.external_addresses {
        swarm.add_external_address(
            address
                .parse::<Multiaddr>()
                .with_context(|| format!("invalid external address {address:?}"))?,
        );
    }
    for address in &config.bootstrap {
        let (peer, address) = parse_bootstrap_addr(address)?;
        swarm.behaviour_mut().kad.add_address(&peer, address.clone());
        swarm.behaviour_mut().autonat.add_server(peer, Some(address));
    }
    if !config.bootstrap.is_empty() {
        if let Err(error) = swarm.behaviour_mut().kad.bootstrap() {
            warn!("indexer DHT bootstrap failed: {error:?}");
        }
    }

    println!("Indexer Peer ID: {peer_id}");
    let _ = std::io::stdout().flush();
    let semaphore = Arc::new(Semaphore::new(config.max_concurrent_publications));
    let (validation_tx, mut validation_rx) = mpsc::channel::<(u64, Result<(), String>)>(64);
    let mut validation_channels = HashMap::new();
    let mut next_validation = 0u64;

    loop {
        tokio::select! {
            Some((id, outcome)) = validation_rx.recv() => {
                if let Some(channel) = validation_channels.remove(&id) {
                    let response = match outcome {
                        Ok(()) => IndexResponse::Indexed,
                        Err(reason) => IndexResponse::Rejected { reason },
                    };
                    let _ = swarm.behaviour_mut().index.send_response(channel, response);
                }
            }
            event = swarm.select_next_some() => {
                match event {
                    SwarmEvent::NewListenAddr { address, .. } => {
                        info!("indexer listening on {address}");
                        println!("Listening on {address}");
                        let _ = std::io::stdout().flush();
                    }
                    SwarmEvent::Behaviour(IndexerBehaviourEvent::Index(
                        request_response::Event::Message { message, .. },
                    )) => match message {
                        request_response::Message::Request { request, channel, .. } => {
                            match request {
                                IndexRequest::Publish { publication } => {
                                    let permit = semaphore.clone().try_acquire_owned();
                                    match permit {
                                        Ok(permit) => {
                                            next_validation = next_validation.wrapping_add(1);
                                            let id = next_validation;
                                            validation_channels.insert(id, channel);
                                            let content = content.clone();
                                            let store = store.clone();
                                            let validation_tx = validation_tx.clone();
                                            tokio::spawn(async move {
                                                let outcome = {
                                                    let publication = publication;
                                                    let verified = verify_publication(&content, &publication).await;
                                                    match verified {
                                                        Ok(verified) => store
                                                            .lock()
                                                            .map_err(|_| "index database lock poisoned".to_string())
                                                            .and_then(|store| store.insert_verified(&verified).map_err(|error| error.to_string())),
                                                        Err(error) => Err(error.to_string()),
                                                    }
                                                };
                                                drop(permit);
                                                let _ = validation_tx.send((id, outcome)).await;
                                            });
                                        }
                                        Err(_) => {
                                            let _ = swarm.behaviour_mut().index.send_response(channel, IndexResponse::RateLimited);
                                        }
                                    }
                                }
                                IndexRequest::Search { query, limit } => {
                                    let response = match store.lock() {
                                        Ok(store) => match store.search(&query, limit) {
                                            Ok(products) => IndexResponse::SearchResults { products },
                                            Err(error) => IndexResponse::Rejected { reason: error.to_string() },
                                        },
                                        Err(_) => IndexResponse::Rejected { reason: "index database lock poisoned".into() },
                                    };
                                    let _ = swarm.behaviour_mut().index.send_response(channel, response);
                                }
                            }
                        }
                        request_response::Message::Response { .. } => {}
                    },
                    SwarmEvent::Behaviour(IndexerBehaviourEvent::Index(
                        request_response::Event::InboundFailure { peer, error, .. },
                    )) => debug!("index request from {peer} failed: {error}"),
                    SwarmEvent::Behaviour(IndexerBehaviourEvent::Autonat(
                        autonat::Event::StatusChanged { new: autonat::NatStatus::Public(address), .. },
                    )) => swarm.add_external_address(address),
                    _ => {}
                }
            }
            result = tokio::signal::ctrl_c() => {
                result.context("listen for Ctrl+C")?;
                info!("indexer shutting down");
                break;
            }
        }
    }
    Ok(())
}

fn index_connection_limits() -> ConnectionLimits {
    ConnectionLimits::default()
        .with_max_pending_incoming(Some(32))
        .with_max_pending_outgoing(Some(32))
        .with_max_established_incoming(Some(64))
        .with_max_established_outgoing(Some(32))
        .with_max_established(Some(96))
        .with_max_established_per_peer(Some(2))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use async_trait::async_trait;
    use cid::Cid;
    use multihash::Multihash;

    use super::*;
    use crate::discovery::{publish_product, DiscoveryError, MetadataDraft};
    use growl_core::Manifest;

    #[derive(Default)]
    struct MemoryContent {
        values: Mutex<HashMap<String, Vec<u8>>>,
    }

    #[async_trait]
    impl ContentAddressedStore for MemoryContent {
        async fn put(&self, _name: &str, bytes: Vec<u8>) -> Result<String, DiscoveryError> {
            let hash = Multihash::<64>::wrap(0x12, &growl_core::sha256(&bytes)).unwrap();
            let cid = Cid::new_v1(0x55, hash).to_string();
            self.values.lock().unwrap().insert(cid.clone(), bytes);
            Ok(cid)
        }

        async fn get(&self, cid: &str, _max: usize) -> Result<Vec<u8>, DiscoveryError> {
            self.values
                .lock()
                .unwrap()
                .get(cid)
                .cloned()
                .ok_or_else(|| DiscoveryError::Ipfs("not found".into()))
        }
    }

    async fn publication(content: &MemoryContent) -> PublishedProduct {
        let path = std::env::temp_dir().join(format!(
            "growl-index-{}-{}",
            std::process::id(),
            growl_econ::now_ms()
        ));
        std::fs::write(&path, b"searchable release").unwrap();
        let manifest = Manifest::from_file_cdc(
            &path,
            growl_core::CdcParams::default(),
            Some("independent-search".into()),
            Some(1),
        )
        .unwrap();
        let publication = publish_product(
            content,
            &manifest,
            &libp2p::PeerId::random(),
            MetadataDraft {
                title: Some("Growl decentralized release".into()),
                description: "Discoverable without a marketplace server".into(),
                tags: vec!["ipfs".into(), "dht".into()],
            },
        )
        .await
        .unwrap();
        std::fs::remove_file(path).unwrap();
        publication
    }

    #[tokio::test]
    async fn index_searches_only_verified_publications() {
        let content = MemoryContent::default();
        let store = IndexStore::open_in_memory().unwrap();
        let publication = publication(&content).await;
        verify_and_index(&store, &content, &publication).await.unwrap();

        let results = store.search("decentralized", 20).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].publication, publication);
        assert!(store.search("unrelated", 20).unwrap().is_empty());

        let mut mismatched = publication.clone();
        mismatched.metadata.title = "Locally forged title".into();
        assert!(verify_and_index(&store, &content, &mismatched).await.is_err());
        assert_eq!(store.search("decentralized", 20).unwrap().len(), 1);
    }

    #[test]
    fn search_limit_and_query_are_bounded() {
        let store = IndexStore::open_in_memory().unwrap();
        assert!(store.search(&"x".repeat(MAX_QUERY_BYTES + 1), 10).is_err());
        assert!(store.search("", 0).unwrap().is_empty());
    }
}
