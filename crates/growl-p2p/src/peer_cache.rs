//! Bounded, persistent address book for restarting without a fixed bootstrap server.
//!
//! Entries are hints, not trust decisions: peer identities are still authenticated
//! by Noise/Identify, and relay capabilities are verified by a reservation request.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use libp2p::{multiaddr::Protocol, Multiaddr, PeerId};
use serde::{Deserialize, Serialize};

const CACHE_VERSION: u32 = 1;
const MAX_CACHED_PEERS: usize = 512;
const MAX_ADDRESSES_PER_PEER: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CachedPeer {
    pub peer: String,
    pub addresses: Vec<String>,
    pub last_seen_ms: u64,
    #[serde(default)]
    pub relay: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct CacheDocument {
    version: u32,
    peers: Vec<CachedPeer>,
}

/// A local cache. It never contains private keys or authoritative peer state.
#[derive(Debug)]
pub(crate) struct PeerCache {
    path: Option<PathBuf>,
    peers: HashMap<PeerId, CachedPeer>,
    dirty: bool,
}

impl PeerCache {
    pub fn empty(path: Option<PathBuf>) -> Self {
        Self {
            path,
            peers: HashMap::new(),
            dirty: false,
        }
    }

    pub fn load(path: Option<PathBuf>) -> anyhow::Result<Self> {
        let mut cache = Self::empty(path.clone());
        let Some(path) = path else {
            return Ok(cache);
        };
        if !path.exists() {
            return Ok(cache);
        }
        let bytes = std::fs::read(&path)?;
        let document: CacheDocument = serde_json::from_slice(&bytes)?;
        anyhow::ensure!(
            document.version == CACHE_VERSION,
            "unsupported peer cache version {}",
            document.version
        );

        for mut entry in document.peers {
            let Ok(peer) = entry.peer.parse::<PeerId>() else {
                continue;
            };
            let mut seen = HashSet::new();
            entry.addresses = entry
                .addresses
                .iter()
                .filter_map(|value| value.parse::<Multiaddr>().ok())
                .filter_map(normalize_direct_address)
                .filter(|address| seen.insert(address.to_string()))
                .take(MAX_ADDRESSES_PER_PEER)
                .map(|address| address.to_string())
                .collect();
            if entry.addresses.is_empty() {
                continue;
            }
            entry.peer = peer.to_string();
            cache.peers.insert(peer, entry);
        }
        cache.evict_oldest();
        cache.dirty = false;
        Ok(cache)
    }

    pub fn entries(&self) -> Vec<CachedPeer> {
        let mut entries: Vec<_> = self.peers.values().cloned().collect();
        entries.sort_by(|a, b| {
            b.last_seen_ms
                .cmp(&a.last_seen_ms)
                .then_with(|| a.peer.cmp(&b.peer))
        });
        entries
    }

    pub fn observe(
        &mut self,
        peer: PeerId,
        address: &Multiaddr,
        relay: bool,
        now_ms: u64,
    ) {
        let Some(address) = normalize_direct_address(address.clone()) else {
            return;
        };
        let address = address.to_string();
        let entry = self.peers.entry(peer).or_insert_with(|| CachedPeer {
            peer: peer.to_string(),
            addresses: vec![],
            last_seen_ms: now_ms,
            relay: false,
        });
        if let Some(position) = entry.addresses.iter().position(|item| item == &address) {
            entry.addresses.remove(position);
        }
        entry.addresses.insert(0, address);
        entry.addresses.truncate(MAX_ADDRESSES_PER_PEER);
        entry.last_seen_ms = now_ms;
        entry.relay |= relay;
        self.dirty = true;
        self.evict_oldest();
    }

    pub fn flush(&mut self) -> std::io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let Some(path) = &self.path else {
            self.dirty = false;
            return Ok(());
        };
        let document = CacheDocument {
            version: CACHE_VERSION,
            peers: self.entries(),
        };
        let bytes = serde_json::to_vec_pretty(&document)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        atomic_write(path, &bytes)?;
        self.dirty = false;
        Ok(())
    }

    fn evict_oldest(&mut self) {
        while self.peers.len() > MAX_CACHED_PEERS {
            let Some(oldest) = self
                .peers
                .iter()
                .min_by_key(|(peer, entry)| (entry.last_seen_ms, peer.to_string()))
                .map(|(peer, _)| *peer)
            else {
                break;
            };
            self.peers.remove(&oldest);
            self.dirty = true;
        }
    }
}

fn normalize_direct_address(mut address: Multiaddr) -> Option<Multiaddr> {
    if address
        .iter()
        .any(|protocol| protocol == Protocol::P2pCircuit)
    {
        return None;
    }
    while matches!(address.iter().last(), Some(Protocol::P2p(_))) {
        address.pop();
    }
    (!address.is_empty()).then_some(address)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("peer-cache.json");
    let temporary = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    std::fs::write(&temporary, bytes)?;
    if let Err(error) = std::fs::rename(&temporary, path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "growl-{name}-{}-{}.json",
            std::process::id(),
            growl_econ::now_ms()
        ))
    }

    #[test]
    fn cache_survives_restart_and_keeps_relay_capability() {
        let path = temp_path("peer-cache");
        let peer = PeerId::random();
        let address: Multiaddr = "/ip4/127.0.0.1/tcp/4001".parse().unwrap();
        let mut cache = PeerCache::empty(Some(path.clone()));
        cache.observe(peer, &address, true, 42);
        cache.flush().unwrap();

        let restored = PeerCache::load(Some(path.clone())).unwrap();
        let entries = restored.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].peer, peer.to_string());
        assert_eq!(entries[0].addresses, vec![address.to_string()]);
        assert!(entries[0].relay);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn cache_rejects_circuits_and_deduplicates_direct_addresses() {
        let peer = PeerId::random();
        let direct: Multiaddr = "/ip4/127.0.0.1/tcp/4001".parse().unwrap();
        let circuit: Multiaddr = "/ip4/127.0.0.1/tcp/4001/p2p-circuit".parse().unwrap();
        let mut cache = PeerCache::empty(None);
        cache.observe(peer, &circuit, false, 1);
        assert!(cache.entries().is_empty());
        cache.observe(peer, &direct, false, 2);
        cache.observe(peer, &direct, false, 3);
        assert_eq!(cache.entries()[0].addresses.len(), 1);
    }

    #[test]
    fn malformed_cache_does_not_inject_addresses() {
        let path = temp_path("invalid-peer-cache");
        std::fs::write(&path, b"not json").unwrap();
        assert!(PeerCache::load(Some(path.clone())).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
