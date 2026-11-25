//! Content-defined chunking with FastCDC.
//!
//! Unlike fixed-size chunking, FastCDC finds chunk boundaries from the
//! content itself (rolling hash). Inserting a byte near the start of a
//! file shifts fixed-size chunk boundaries everywhere, but only changes
//! one or two FastCDC chunks — which is exactly what makes delta updates
//! cheap: an update downloads only the chunks whose boundaries moved.

use std::path::Path;

use crate::chunker::ChunkInfo;
use crate::error::CoreError;
use crate::sha256;

/// CDC parameters: min / avg / max chunk size.
/// Defaults: 16 / 64 / 256 KiB — good granularity for game-sized files.
#[derive(Debug, Clone, Copy)]
pub struct CdcParams {
    pub min: u32,
    pub avg: u32,
    pub max: u32,
}

impl Default for CdcParams {
    fn default() -> Self {
        CdcParams {
            min: 16 * 1024,
            avg: 64 * 1024,
            max: 256 * 1024,
        }
    }
}

/// Chunk a file with FastCDC, returning total size and per-chunk info
/// (variable offsets and lengths).
pub fn chunk_file_cdc(path: &Path, params: CdcParams) -> Result<(u64, Vec<ChunkInfo>), CoreError> {
    let file = std::fs::File::open(path)?;
    let reader = std::io::BufReader::with_capacity(params.max as usize * 2, file);
    let streamer = fastcdc::v2020::StreamCDC::new(reader, params.min, params.avg, params.max);

    let mut chunks = Vec::new();
    let mut total: u64 = 0;
    for (i, entry) in streamer.enumerate() {
        let entry = entry.map_err(|e| {
            CoreError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
        })?;
        chunks.push(ChunkInfo {
            index: i as u64,
            offset: entry.offset,
            len: entry.length as u64,
            hash: sha256(&entry.data),
        });
        total += entry.length as u64;
    }
    Ok((total, chunks))
}

/// Chunk an in-memory buffer with FastCDC (used by tests).
pub fn chunk_bytes_cdc(data: &[u8], params: CdcParams) -> Vec<ChunkInfo> {
    let streamer = fastcdc::v2020::FastCDC::new(data, params.min, params.avg, params.max);
    streamer
        .enumerate()
        .map(|(i, entry)| ChunkInfo {
            index: i as u64,
            offset: entry.offset as u64,
            len: entry.length as u64,
            hash: sha256(&data[entry.offset..entry.offset + entry.length]),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pseudo_random(len: usize, seed: u64) -> Vec<u8> {
        let mut v = Vec::with_capacity(len);
        let mut x = seed;
        for _ in 0..len {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            v.push((x >> 33) as u8);
        }
        v
    }

    #[test]
    fn cdc_is_deterministic() {
        let data = pseudo_random(300_000, 42);
        let a = chunk_bytes_cdc(&data, CdcParams::default());
        let b = chunk_bytes_cdc(&data, CdcParams::default());
        assert_eq!(a, b);
    }

    #[test]
    fn insertion_changes_few_chunks() {
        let mut data = pseudo_random(2_000_000, 7);
        let before = chunk_bytes_cdc(&data, CdcParams::default());

        // Insert 10 KiB of new content in the middle.
        let insert = pseudo_random(10_000, 99);
        let mid = data.len() / 2;
        data.splice(mid..mid, insert.iter().copied());
        let after = chunk_bytes_cdc(&data, CdcParams::default());

        let before_hashes: std::collections::HashSet<_> =
            before.iter().map(|c| c.hash).collect();
        let changed = after.iter().filter(|c| !before_hashes.contains(&c.hash)).count();
        let ratio = changed as f64 / after.len() as f64;
        assert!(
            ratio < 0.2,
            "insertion changed {changed}/{} chunks ({ratio:.0}%)",
            after.len()
        );
    }

    #[test]
    fn chunks_cover_whole_file() {
        let data = pseudo_random(1_000_000, 3);
        let chunks = chunk_bytes_cdc(&data, CdcParams::default());
        assert!(!chunks.is_empty());
        assert_eq!(chunks[0].offset, 0);
        let total: u64 = chunks.iter().map(|c| c.len).sum();
        assert_eq!(total, data.len() as u64);
        // Contiguity.
        let mut pos = 0u64;
        for c in &chunks {
            assert_eq!(c.offset, pos);
            pos += c.len;
        }
    }
}
