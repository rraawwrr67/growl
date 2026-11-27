//! P2P layer for Growl: libp2p node, wire protocol and swarm downloader.
//!
//! - Discovery: mDNS (local network). Kademlia DHT comes in a later stage.
//! - Transport: TCP + Noise (encryption) + Yamux (multiplexing).
//! - Exchange: a request-response protocol — peers ask each other for
//!   manifests and individual chunks, addressed by the content root hash.

pub mod download;
pub mod node;
pub mod protocol;
pub mod relay;

pub use download::{
    download_file, download_file_with_web3, DownloadProgress, DownloadSummary,
    SharedPaymentStore, Web3Download,
};
pub use node::{peer_id_at, Node, NodeConfig, NodeEvent, SeederAccounts};
pub use protocol::{GrowlRequest, GrowlResponse, PROTOCOL_NAME};
pub use relay::{run_relay, RelayConfig};
