//! The content manifest: the single source of truth about a published file.
//!
//! The manifest is what peers exchange before downloading. Its `root_hash`
//! is the content address of the file in the whole network.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::chunker::{chunk_file, DEFAULT_CHUNK_SIZE};
use crate::error::CoreError;
use crate::merkle::merkle_root;

/// Serializable description of a published file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    /// Manifest format version, for future upgrades.
    pub version: u32,
    /// Original file name (no directory components).
    pub name: String,
    /// Total file size in bytes.
    pub size: u64,
    /// Chunk size used when hashing, in bytes (fixed-size chunking).
    pub chunk_size: u32,
    /// Hex-encoded SHA-256 of every chunk, in order.
    pub chunk_hashes: Vec<String>,
    /// Hex-encoded Merkle root over `chunk_hashes` — the content ID.
    pub root_hash: String,
    /// Chunking algorithm: "fixed" (default) or "fastcdc".
    #[serde(default = "default_algo")]
    pub algo: String,
    /// Product name this file is a release of (stage 3).
    #[serde(default)]
    pub product: Option<String>,
    /// Product version number (stage 3).
    #[serde(default)]
    pub content_version: Option<u64>,
    /// Per-chunk lengths. Empty for fixed-size manifests (lengths are
    /// derived from `chunk_size`); required for fastcdc.
    #[serde(default)]
    pub chunk_lengths: Vec<u64>,
}

fn default_algo() -> String {
    "fixed".to_string()
}

impl Manifest {
    /// Build a manifest by reading and hashing the file at `path`.
    pub fn from_file(path: &Path) -> Result<Self, CoreError> {
        Self::from_file_with_chunk_size(path, DEFAULT_CHUNK_SIZE)
    }

    /// Same as [`Manifest::from_file`] with an explicit chunk size.
    pub fn from_file_with_chunk_size(path: &Path, chunk_size: usize) -> Result<Self, CoreError> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "unnamed".to_string());

        let (size, chunks) = chunk_file(path, chunk_size)?;
        let leaves: Vec<crate::Hash> = chunks.iter().map(|c| c.hash).collect();
        let root = merkle_root(&leaves)?;

        Ok(Manifest {
            version: 1,
            name,
            size,
            chunk_size: chunk_size as u32,
            chunk_hashes: leaves.iter().map(crate::hash_to_hex).collect(),
            root_hash: crate::hash_to_hex(&root),
            algo: "fixed".to_string(),
            product: None,
            content_version: None,
            chunk_lengths: vec![],
        })
    }

    /// Number of chunks in the file.
    pub fn chunk_count(&self) -> u64 {
        self.chunk_hashes.len() as u64
    }

    /// Serialize to pretty JSON.
    pub fn to_json(&self) -> Result<String, CoreError> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Parse from JSON.
    pub fn from_json(s: &str) -> Result<Self, CoreError> {
        Ok(serde_json::from_str(s)?)
    }

    /// Save as `<dir>/<root_hash>.growl.json`.
    pub fn save_to(&self, dir: &Path) -> Result<std::path::PathBuf, CoreError> {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{}.growl.json", self.root_hash));
        fs::write(&path, self.to_json()?)?;
        Ok(path)
    }

    /// Load a manifest from a JSON file.
    pub fn load(path: &Path) -> Result<Self, CoreError> {
        let s = fs::read_to_string(path)?;
        Self::from_json(&s)
    }

    /// Build a manifest with content-defined chunking (stage 3 updates).
    pub fn from_file_cdc(
        path: &Path,
        params: crate::CdcParams,
        product: Option<String>,
        content_version: Option<u64>,
    ) -> Result<Self, CoreError> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "unnamed".to_string());

        let (size, chunks) = crate::chunk_file_cdc(path, params)?;
        let leaves: Vec<crate::Hash> = chunks.iter().map(|c| c.hash).collect();
        let root = merkle_root(&leaves)?;

        Ok(Manifest {
            version: 2,
            name,
            size,
            chunk_size: params.max, // informational for CDC
            chunk_hashes: leaves.iter().map(crate::hash_to_hex).collect(),
            root_hash: crate::hash_to_hex(&root),
            algo: "fastcdc".to_string(),
            product,
            content_version,
            chunk_lengths: chunks.iter().map(|c| c.len).collect(),
        })
    }

    /// Expected byte length of chunk `index`.
    pub fn chunk_len(&self, index: u64) -> Option<u64> {
        if index >= self.chunk_count() {
            return None;
        }
        if !self.chunk_lengths.is_empty() {
            return self.chunk_lengths.get(index as usize).copied();
        }
        let chunk_size = self.chunk_size as u64;
        if index == self.chunk_count() - 1 {
            let rem = self.size % chunk_size;
            Some(if rem == 0 && self.size > 0 {
                chunk_size
            } else {
                rem
            })
        } else {
            Some(chunk_size)
        }
    }

    /// Byte offset of chunk `index` in the file.
    pub fn chunk_offset(&self, index: u64) -> Option<u64> {
        if index >= self.chunk_count() {
            return None;
        }
        if !self.chunk_lengths.is_empty() {
            return Some(self.chunk_lengths[..index as usize].iter().sum());
        }
        Some(index * self.chunk_size as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn manifest_roundtrip() {
        let dir = std::env::temp_dir().join(format!("growl-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hello.bin");
        let mut f = fs::File::create(&file).unwrap();
        let payload: Vec<u8> = (0..700_000u32).map(|i| (i % 253) as u8).collect();
        f.write_all(&payload).unwrap();
        drop(f);

        let m = Manifest::from_file_with_chunk_size(&file, 64 * 1024).unwrap();
        assert_eq!(m.version, 1);
        assert_eq!(m.name, "hello.bin");
        assert_eq!(m.size, 700_000);
        assert_eq!(m.chunk_count(), 11);
        assert_eq!(m.chunk_len(0), Some(64 * 1024));
        assert_eq!(m.chunk_len(10), Some(700_000 - 10 * 64 * 1024));

        // Roundtrip through JSON.
        let json = m.to_json().unwrap();
        let m2 = Manifest::from_json(&json).unwrap();
        assert_eq!(m.root_hash, m2.root_hash);
        assert_eq!(m.chunk_hashes, m2.chunk_hashes);

        // Root actually matches the leaves.
        let leaves: Vec<crate::Hash> = m
            .chunk_hashes
            .iter()
            .map(|h| crate::hash_from_hex(h).unwrap())
            .collect();
        assert_eq!(
            crate::merkle::merkle_root(&leaves).unwrap(),
            crate::hash_from_hex(&m.root_hash).unwrap()
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn chunk_len_of_empty_file() {
        let m = Manifest {
            version: 1,
            name: "e".into(),
            size: 0,
            chunk_size: 1024,
            chunk_hashes: vec![crate::hash_to_hex(&crate::sha256(&[]))],
            root_hash: crate::hash_to_hex(&crate::sha256(&[])),
            algo: "fixed".into(),
            product: None,
            content_version: None,
            chunk_lengths: vec![],
        };
        assert_eq!(m.chunk_len(0), Some(0));
        assert_eq!(m.chunk_len(1), None);
    }
}
