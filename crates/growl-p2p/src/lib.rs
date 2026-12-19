//! P2P layer for Growl: libp2p node, wire protocol and swarm downloader.
//!
//! - Discovery: mDNS, Kademlia DHT and independent product indexers.
//! - Storage: manifests and product metadata on content-addressed IPFS.
//! - Transport: TCP + Noise + Yamux, Circuit Relay and DCUtR hole punching.
//! - Exchange: a request-response protocol — peers ask each other for
//!   manifests and individual chunks, addressed by the content root hash.

pub mod bootstrap;
pub mod discovery;
pub mod download;
pub mod indexer;
pub mod node;
mod peer_cache;
pub mod protocol;
pub mod relay;
pub mod verification;

pub use bootstrap::{run_bootstrap, BootstrapConfig};
pub use discovery::{
    parse_content_cid, publish_product, repair_publication, verify_content_cid, verify_publication,
    ContentAddressedStore, DiscoveryError, IpfsClient, MetadataDraft, ProductMetadata,
    PublishedProduct, VerifiedProduct, PRODUCT_METADATA_SCHEMA,
};
pub use download::{
    download_file, download_file_with_web3, DownloadProgress, DownloadSummary,
    SharedPaymentStore, Web3Download,
};
pub use indexer::{run_indexer, verify_and_index, IndexStore, IndexerConfig};
pub use node::{peer_id_at, peer_id_from_addr, Node, NodeConfig, NodeEvent, SeederAccounts};
pub use protocol::{
    GrowlRequest, GrowlResponse, IndexRequest, IndexResponse, IndexedProduct,
    VerificationRequest, VerificationResponse, INDEX_PROTOCOL_NAME, PROTOCOL_NAME,
    VERIFICATION_PROTOCOL_NAME,
};
pub use relay::{run_relay, RelayConfig};
pub use verification::{
    sync_antispam_events, sync_verification_reports, AntiSpamSyncStats, VerificationSyncStats,
};
