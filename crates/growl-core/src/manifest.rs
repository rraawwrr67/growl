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
    /// USD price in millionths for paid marketplace products.
    #[serde(default)]
    pub price_usd_micros: Option<u64>,
    /// Raster image data URL shared with the manifest.
    #[serde(default)]
    pub cover: Option<String>,
    /// Launchable file relative to the installed game directory.
    #[serde(default)]
    pub entry_path: Option<String>,
    /// Per-chunk lengths. Empty for fixed-size manifests (lengths are
    /// derived from `chunk_size`); required for fastcdc.
    #[serde(default)]
    pub chunk_lengths: Vec<u64>,
    /// Declared product type, currently "game" for installable game packages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product_type: Option<String>,
    /// Declared target platforms: windows, macos and/or linux.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub platforms: Vec<String>,
    /// Publisher-signed release identity. Absent in legacy unsigned manifests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<crate::publisher::SignedRelease>,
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
            price_usd_micros: None,
            cover: None,
            entry_path: None,
            chunk_lengths: vec![],
            product_type: None,
            platforms: vec![],
            publisher: None,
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
            price_usd_micros: None,
            cover: None,
            entry_path: None,
            chunk_lengths: chunks.iter().map(|c| c.len).collect(),
            product_type: None,
            platforms: vec![],
            publisher: None,
        })
    }

    /// Verify every content-addressed field without reading the payload file.
    ///
    /// A manifest received from IPFS or another peer is untrusted until its
    /// chunk hashes reproduce the advertised Merkle root and its lengths are
    /// internally consistent.
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.name.is_empty() || self.name.len() > 1024 {
            return Err(CoreError::InvalidManifest("invalid file name".into()));
        }
        if self.chunk_size == 0 {
            return Err(CoreError::InvalidManifest("chunk size is zero".into()));
        }
        if self.chunk_hashes.is_empty() {
            return Err(CoreError::InvalidManifest("manifest has no chunks".into()));
        }

        let mut leaves = Vec::with_capacity(self.chunk_hashes.len());
        for hash in &self.chunk_hashes {
            leaves.push(crate::hash_from_hex(hash)?);
        }
        let actual_root = merkle_root(&leaves)?;
        if actual_root != crate::hash_from_hex(&self.root_hash)? {
            return Err(CoreError::InvalidManifest("Merkle root mismatch".into()));
        }

        let expected_size = match self.algo.as_str() {
            "fixed" => {
                if !self.chunk_lengths.is_empty() {
                    return Err(CoreError::InvalidManifest(
                        "fixed-size manifest contains explicit chunk lengths".into(),
                    ));
                }
                let full_chunks = self.chunk_hashes.len().saturating_sub(1) as u64;
                let full_size = full_chunks.checked_mul(self.chunk_size as u64).ok_or_else(|| {
                    CoreError::InvalidManifest("file size overflows u64".into())
                })?;
                let last = self.chunk_len(self.chunk_count() - 1).ok_or_else(|| {
                    CoreError::InvalidManifest("missing last chunk".into())
                })?;
                if self.chunk_count() > 1 && last == 0 {
                    return Err(CoreError::InvalidManifest("empty non-initial chunk".into()));
                }
                full_size.checked_add(last).ok_or_else(|| {
                    CoreError::InvalidManifest("file size overflows u64".into())
                })?
            }
            "fastcdc" => {
                if self.chunk_lengths.len() != self.chunk_hashes.len() {
                    return Err(CoreError::InvalidManifest(
                        "chunk length count mismatch".into(),
                    ));
                }
                if self.chunk_lengths.iter().any(|length| *length == 0) && self.size > 0 {
                    return Err(CoreError::InvalidManifest("empty CDC chunk".into()));
                }
                self.chunk_lengths.iter().try_fold(0u64, |total, length| {
                    total.checked_add(*length).ok_or_else(|| {
                        CoreError::InvalidManifest("file size overflows u64".into())
                    })
                })?
            }
            other => {
                return Err(CoreError::InvalidManifest(format!(
                    "unsupported chunking algorithm {other:?}"
                )))
            }
        };
        if expected_size != self.size {
            return Err(CoreError::InvalidManifest(format!(
                "size mismatch: expected {expected_size}, got {}",
                self.size
            )));
        }
        if self.product.is_some() != self.content_version.is_some() {
            return Err(CoreError::InvalidManifest(
                "product and content version must be set together".into(),
            ));
        }
        if self.price_usd_micros == Some(0) {
            return Err(CoreError::InvalidManifest("product price is zero".into()));
        }
        if let Some(entry) = &self.entry_path {
            let valid = !entry.is_empty()
                && entry.len() <= 512
                && !entry.contains('\\')
                && !entry.chars().any(char::is_control)
                && entry.split('/').all(|part| !part.is_empty() && part != "." && part != "..");
            if !valid || self.product.is_none() {
                return Err(CoreError::InvalidManifest("invalid game entry path".into()));
            }
        }
        if let Some(product_type) = &self.product_type {
            if product_type != "game" || self.product.is_none() || self.entry_path.is_none() {
                return Err(CoreError::InvalidManifest("invalid declared product type".into()));
            }
        }
        if self.platforms.iter().any(|platform| !matches!(platform.as_str(), "windows" | "macos" | "linux")) {
            return Err(CoreError::InvalidManifest("invalid declared platform".into()));
        }
        let mut unique_platforms = std::collections::HashSet::new();
        if self.platforms.iter().any(|platform| !unique_platforms.insert(platform)) {
            return Err(CoreError::InvalidManifest("duplicate declared platform".into()));
        }
        self.verify_publisher()?;
        Ok(())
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
            price_usd_micros: None,
            cover: None,
            entry_path: None,
            chunk_lengths: vec![],
            product_type: None,
            platforms: vec![],
            publisher: None,
        };
        assert_eq!(m.chunk_len(0), Some(0));
        assert_eq!(m.chunk_len(1), None);
        m.validate().unwrap();
    }

    #[test]
    fn validation_rejects_tampered_root_and_inconsistent_size() {
        let mut manifest = Manifest {
            version: 1,
            name: "release.bin".into(),
            size: 1,
            chunk_size: 1024,
            chunk_hashes: vec![crate::hash_to_hex(&crate::sha256(&[7]))],
            root_hash: crate::hash_to_hex(&crate::sha256(&[7])),
            algo: "fixed".into(),
            product: Some("product".into()),
            content_version: Some(1),
            price_usd_micros: None,
            cover: None,
            entry_path: None,
            chunk_lengths: vec![],
            product_type: None,
            platforms: vec![],
            publisher: None,
        };
        manifest.validate().unwrap();

        let original_root = manifest.root_hash.clone();
        manifest.root_hash = crate::hash_to_hex(&crate::sha256(&[8]));
        assert!(manifest.validate().is_err());
        manifest.root_hash = original_root;
        manifest.size = 2 * manifest.chunk_size as u64;
        assert!(manifest.validate().is_err());
    }
}
