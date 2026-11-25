//! Splitting files into fixed-size chunks and hashing them.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use crate::error::CoreError;
use crate::{sha256, Hash};

/// Default chunk size: 256 KiB.
///
/// Small enough for fine-grained resume and parallel swarm download,
/// large enough to keep manifests and Merkle trees compact
/// (a 1 GiB file = 4096 leaves).
pub const DEFAULT_CHUNK_SIZE: usize = 256 * 1024;

/// Metadata about a single chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkInfo {
    /// Zero-based index of the chunk in the file.
    pub index: u64,
    /// Byte offset of the chunk start in the file.
    pub offset: u64,
    /// Actual byte length (the last chunk may be shorter than `chunk_size`).
    pub len: u64,
    /// SHA-256 of the chunk payload.
    pub hash: Hash,
}

/// Split `data` into chunks of `chunk_size`, returning per-chunk info.
pub fn chunk_hashes(data: &[u8], chunk_size: usize) -> Vec<ChunkInfo> {
    assert!(chunk_size > 0, "chunk_size must be > 0");
    data.chunks(chunk_size)
        .enumerate()
        .map(|(i, c)| ChunkInfo {
            index: i as u64,
            offset: (i * chunk_size) as u64,
            len: c.len() as u64,
            hash: sha256(c),
        })
        .collect()
}

/// Stream a file from disk, hashing it chunk by chunk.
///
/// Returns the total file size and the per-chunk info. Never holds more
/// than one chunk in memory, so it works for files of any size.
pub fn chunk_file(path: &Path, chunk_size: usize) -> Result<(u64, Vec<ChunkInfo>), CoreError> {
    assert!(chunk_size > 0, "chunk_size must be > 0");
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(chunk_size, file);
    let mut buf = vec![0u8; chunk_size];
    let mut chunks = Vec::new();
    let mut offset: u64 = 0;
    let mut index: u64 = 0;

    loop {
        let n = read_full(&mut reader, &mut buf)?;
        if n == 0 {
            break;
        }
        chunks.push(ChunkInfo {
            index,
            offset,
            len: n as u64,
            hash: sha256(&buf[..n]),
        });
        offset += n as u64;
        index += 1;
    }

    Ok((offset, chunks))
}

/// Verify a downloaded chunk against its expected hash.
pub fn verify_chunk(index: u64, data: &[u8], expected: &Hash) -> Result<(), CoreError> {
    let actual = sha256(data);
    if &actual == expected {
        Ok(())
    } else {
        Err(CoreError::ChunkMismatch {
            index,
            expected: crate::hash_to_hex(expected),
            actual: crate::hash_to_hex(&actual),
        })
    }
}

/// Like `Read::read_exact`, but returns how many bytes were read before EOF
/// instead of erroring on a short final read.
fn read_full(reader: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_cover_whole_input() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let chunks = chunk_hashes(&data, 1024);
        assert_eq!(chunks.len(), 98); // ceil(100000 / 1024)
        assert_eq!(chunks[0].offset, 0);
        assert_eq!(chunks[0].len, 1024);
        assert_eq!(chunks[97].len, 100_000 - 97 * 1024);
        for (i, c) in chunks.iter().enumerate() {
            assert_eq!(c.index, i as u64);
        }
    }

    #[test]
    fn chunk_hash_matches_content() {
        let data = b"growl growl growl";
        let chunks = chunk_hashes(data, 8);
        assert_eq!(chunks[0].hash, sha256(b"growl gr"));
        verify_chunk(0, &data[..8], &chunks[0].hash).unwrap();
        assert!(verify_chunk(0, b"corrupted", &chunks[0].hash).is_err());
    }

    #[test]
    fn empty_input_yields_no_chunks() {
        assert!(chunk_hashes(&[], 1024).is_empty());
    }
}
