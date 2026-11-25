//! Merkle tree over chunk hashes (BitTorrent v2 style).
//!
//! Leaves are the SHA-256 hashes of the file chunks. Inner nodes are
//! `SHA-256(left || right)`. If the number of nodes at a level is odd,
//! the last node is promoted to the next level unchanged (NOT duplicated),
//! which keeps proofs simple and matches common practice.

use crate::error::CoreError;
use crate::{sha256, Hash};
use serde::{Deserialize, Serialize};

/// Which side of the parent the sibling sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Left,
    Right,
}

/// One step of a Merkle inclusion proof.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProofStep {
    pub sibling: String, // hex-encoded hash
    pub side: Side,
}

/// Inclusion proof for one chunk: enough to verify the chunk against the
/// root hash without having any other chunks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MerkleProof {
    pub chunk_index: u64,
    pub steps: Vec<ProofStep>,
}

/// Compute the Merkle root of a list of leaf hashes.
///
/// A single-leaf tree's root is the leaf itself. An empty tree is an error.
pub fn merkle_root(leaves: &[Hash]) -> Result<Hash, CoreError> {
    if leaves.is_empty() {
        return Err(CoreError::EmptyTree);
    }
    let mut level: Vec<Hash> = leaves.to_vec();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len() / 2 + 1);
        let mut i = 0;
        while i < level.len() {
            if i + 1 < level.len() {
                let mut buf = [0u8; 64];
                buf[..32].copy_from_slice(&level[i]);
                buf[32..].copy_from_slice(&level[i + 1]);
                next.push(sha256(&buf));
            } else {
                next.push(level[i]); // odd node promoted unchanged
            }
            i += 2;
        }
        level = next;
    }
    Ok(level[0])
}

/// Build an inclusion proof for leaf `index`.
pub fn build_proof(leaves: &[Hash], index: u64) -> Result<MerkleProof, CoreError> {
    if leaves.is_empty() || index as usize >= leaves.len() {
        return Err(CoreError::EmptyTree);
    }
    let mut steps = Vec::new();
    let mut idx = index as usize;
    let mut level: Vec<Hash> = leaves.to_vec();

    while level.len() > 1 {
        let sibling = if idx % 2 == 0 { idx + 1 } else { idx - 1 };
        if sibling < level.len() {
            steps.push(ProofStep {
                sibling: crate::hash_to_hex(&level[sibling]),
                side: if idx % 2 == 0 { Side::Right } else { Side::Left },
            });
        }
        // Move up one level.
        let mut next = Vec::with_capacity(level.len() / 2 + 1);
        let mut i = 0;
        while i < level.len() {
            if i + 1 < level.len() {
                let mut buf = [0u8; 64];
                buf[..32].copy_from_slice(&level[i]);
                buf[32..].copy_from_slice(&level[i + 1]);
                next.push(sha256(&buf));
            } else {
                next.push(level[i]);
            }
            i += 2;
        }
        level = next;
        idx /= 2;
    }

    Ok(MerkleProof {
        chunk_index: index,
        steps,
    })
}

/// Verify that `leaf` is included in the tree with the given `root`.
pub fn verify_proof(leaf: &Hash, proof: &MerkleProof, root: &Hash) -> Result<bool, CoreError> {
    let mut acc = *leaf;
    for step in &proof.steps {
        let sibling = crate::hash_from_hex(&step.sibling)?;
        let mut buf = [0u8; 64];
        match step.side {
            Side::Right => {
                buf[..32].copy_from_slice(&acc);
                buf[32..].copy_from_slice(&sibling);
            }
            Side::Left => {
                buf[..32].copy_from_slice(&sibling);
                buf[32..].copy_from_slice(&acc);
            }
        }
        acc = sha256(&buf);
    }
    Ok(&acc == root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaves(n: usize) -> Vec<Hash> {
        (0..n as u64)
            .map(|i| sha256(&i.to_le_bytes()))
            .collect()
    }

    #[test]
    fn root_is_stable() {
        let l = leaves(4);
        assert_eq!(merkle_root(&l).unwrap(), merkle_root(&l).unwrap());
    }

    #[test]
    fn proofs_verify_for_all_chunk_counts() {
        for n in 1..=17usize {
            let l = leaves(n);
            let root = merkle_root(&l).unwrap();
            for i in 0..n as u64 {
                let proof = build_proof(&l, i).unwrap();
                assert!(verify_proof(&l[i as usize], &proof, &root).unwrap(),
                    "proof failed for n={n} i={i}");
            }
        }
    }

    #[test]
    fn wrong_leaf_fails_verification() {
        let l = leaves(8);
        let root = merkle_root(&l).unwrap();
        let proof = build_proof(&l, 3).unwrap();
        let fake = sha256(b"not the real chunk");
        assert!(!verify_proof(&fake, &proof, &root).unwrap());
    }

    #[test]
    fn single_leaf_root_is_the_leaf() {
        let l = leaves(1);
        assert_eq!(merkle_root(&l).unwrap(), l[0]);
        let proof = build_proof(&l, 0).unwrap();
        assert!(proof.steps.is_empty());
        assert!(verify_proof(&l[0], &proof, &l[0]).unwrap());
    }
}
