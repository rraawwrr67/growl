//! SQLite-backed local state: which files we publish, which chunks we
//! have, and where an interrupted download should resume from.

mod schema;
pub mod antispam;
pub mod econ;
pub mod reputation;
pub mod rewards;
pub mod verification;
pub mod verification_trust;

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};
use thiserror::Error;

use growl_core::Manifest;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("core error: {0}")]
    Core(#[from] growl_core::CoreError),

    #[error("file not found in store: {0}")]
    NotFound(String),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("verification error: {0}")]
    Verification(#[from] growl_verification::VerificationError),

    #[error("anti-spam error: {0}")]
    AntiSpam(#[from] growl_antispam::AntiSpamError),
}

/// Role of a file entry in the local node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileRole {
    /// We have the complete file and can serve chunks to others.
    Seeding,
    /// We are still downloading it.
    Downloading,
}

impl FileRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            FileRole::Seeding => "seeding",
            FileRole::Downloading => "downloading",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "seeding" => FileRole::Seeding,
            _ => FileRole::Downloading,
        }
    }
}

/// A file tracked by this node.
#[derive(Debug, Clone)]
pub struct FileEntry {
    pub root_hash: String,
    pub name: String,
    pub size: u64,
    pub chunk_size: u32,
    pub role: FileRole,
    /// Absolute path of the complete file (seeding) or the `.part` file
    /// being assembled (downloading).
    pub local_path: PathBuf,
    /// Full manifest JSON.
    pub manifest_json: String,
    /// Extracted game directory when this content is launchable.
    pub install_path: Option<PathBuf>,
}

/// Persistent per-node state.
pub struct Store {
    pub(crate) conn: Connection,
}

impl Store {
    /// Open (or create) a store at `path`, e.g. `~/.growl/state.db`.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(schema::SCHEMA)?;
        Ok(Store { conn })
    }

    /// In-memory store for tests.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(schema::SCHEMA)?;
        Ok(Store { conn })
    }

    /// Register a manifest and its local file location.
    pub fn upsert_file(
        &self,
        manifest: &Manifest,
        role: FileRole,
        local_path: &Path,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO files (root_hash, name, size, chunk_size, role, local_path, manifest_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(root_hash) DO UPDATE SET
                name = excluded.name,
                size = excluded.size,
                chunk_size = excluded.chunk_size,
                role = excluded.role,
                local_path = excluded.local_path,
                manifest_json = excluded.manifest_json",
            params![
                manifest.root_hash,
                manifest.name,
                manifest.size as i64,
                manifest.chunk_size as i64,
                role.as_str(),
                local_path.to_string_lossy(),
                manifest.to_json()?,
            ],
        )?;

        // Make sure the chunk table has one row per chunk, and index
        // chunk locations for cross-version reuse.
        let tx = self.conn.unchecked_transaction()?;
        for (i, hash) in manifest.chunk_hashes.iter().enumerate() {
            let have = if role == FileRole::Seeding { 1 } else { 0 };
            tx.execute(
                "INSERT INTO chunks (root_hash, chunk_index, hash, have)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(root_hash, chunk_index) DO NOTHING",
                params![manifest.root_hash, i as i64, hash, have],
            )?;
            tx.execute(
                "INSERT INTO chunk_locations (chunk_hash, root_hash, chunk_index)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(chunk_hash, root_hash) DO NOTHING",
                params![hash, manifest.root_hash, i as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Find a complete local file that contains a chunk with this hash.
    /// Returns (root_hash of the source file, chunk index inside it).
    pub fn find_chunk(&self, chunk_hash: &str) -> Result<Option<(String, u64)>, StoreError> {
        self.conn
            .query_row(
                "SELECT cl.root_hash, cl.chunk_index FROM chunk_locations cl
                 JOIN files f ON f.root_hash = cl.root_hash
                 WHERE cl.chunk_hash = ?1 AND f.role = 'seeding'
                 LIMIT 1",
                params![chunk_hash],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64)),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(StoreError::Sqlite(other)),
            })
    }

    /// Fetch a file entry by root hash.
    pub fn get_file(&self, root_hash: &str) -> Result<FileEntry, StoreError> {
        self.conn
            .query_row(
                "SELECT files.root_hash, name, size, chunk_size, role, local_path, manifest_json,
                        game_installations.install_path
                 FROM files
                 LEFT JOIN game_installations ON game_installations.root_hash = files.root_hash
                 WHERE files.root_hash = ?1",
                params![root_hash],
                |row| {
                    Ok(FileEntry {
                        root_hash: row.get(0)?,
                        name: row.get(1)?,
                        size: row.get::<_, i64>(2)? as u64,
                        chunk_size: row.get::<_, i64>(3)? as u32,
                        role: FileRole::from_str(&row.get::<_, String>(4)?),
                        local_path: PathBuf::from(row.get::<_, String>(5)?),
                        manifest_json: row.get(6)?,
                        install_path: row.get::<_, Option<String>>(7)?.map(PathBuf::from),
                    })
                },
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => {
                    StoreError::NotFound(root_hash.to_string())
                }
                other => StoreError::Sqlite(other),
            })
    }

    /// List all tracked files.
    pub fn list_files(&self) -> Result<Vec<FileEntry>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT files.root_hash, name, size, chunk_size, role, local_path, manifest_json,
                    game_installations.install_path
             FROM files
             LEFT JOIN game_installations ON game_installations.root_hash = files.root_hash
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(FileEntry {
                root_hash: row.get(0)?,
                name: row.get(1)?,
                size: row.get::<_, i64>(2)? as u64,
                chunk_size: row.get::<_, i64>(3)? as u32,
                role: FileRole::from_str(&row.get::<_, String>(4)?),
                local_path: PathBuf::from(row.get::<_, String>(5)?),
                manifest_json: row.get(6)?,
                install_path: row.get::<_, Option<String>>(7)?.map(PathBuf::from),
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Mark one chunk as downloaded and verified.
    pub fn mark_chunk_have(&self, root_hash: &str, index: u64) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE chunks SET have = 1 WHERE root_hash = ?1 AND chunk_index = ?2",
            params![root_hash, index as i64],
        )?;
        Ok(())
    }

    /// Indices of chunks still missing — the resume point after a restart.
    pub fn missing_chunks(&self, root_hash: &str) -> Result<Vec<u64>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT chunk_index FROM chunks
             WHERE root_hash = ?1 AND have = 0 ORDER BY chunk_index",
        )?;
        let rows = stmt.query_map(params![root_hash], |row| {
            Ok(row.get::<_, i64>(0)? as u64)
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// (downloaded, total) chunk counts for progress display.
    pub fn progress(&self, root_hash: &str) -> Result<(u64, u64), StoreError> {
        self.conn
            .query_row(
                "SELECT COALESCE(SUM(have), 0), COUNT(*) FROM chunks WHERE root_hash = ?1",
                params![root_hash],
                |row| Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64)),
            )
            .map_err(StoreError::from)
    }

    /// Record a verified, extracted game installation.
    pub fn set_game_installation(&self, root_hash: &str, install_path: &Path) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO game_installations (root_hash, install_path) VALUES (?1, ?2)
             ON CONFLICT(root_hash) DO UPDATE SET
                install_path = excluded.install_path,
                installed_at = datetime('now')",
            params![root_hash, install_path.to_string_lossy()],
        )?;
        Ok(())
    }

    /// Mark a fully-downloaded file as seeding and point it at the
    /// assembled file path.
    pub fn mark_complete(&self, root_hash: &str, final_path: &Path) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE files SET role = 'seeding', local_path = ?2 WHERE root_hash = ?1",
            params![root_hash, final_path.to_string_lossy()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_manifest() -> Manifest {
        Manifest {
            version: 1,
            name: "demo.bin".into(),
            size: 3000,
            chunk_size: 1024,
            chunk_hashes: (0..3)
                .map(|i| growl_core::hash_to_hex(&growl_core::sha256(&[i as u8; 32])))
                .collect(),
            root_hash: growl_core::hash_to_hex(&growl_core::sha256(b"root")),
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
        }
    }

    #[test]
    fn full_lifecycle() {
        let store = Store::open_in_memory().unwrap();
        let m = test_manifest();

        // Register as downloading: no chunks present.
        store
            .upsert_file(&m, FileRole::Downloading, Path::new("/tmp/demo.bin.part"))
            .unwrap();
        assert_eq!(store.missing_chunks(&m.root_hash).unwrap(), vec![0, 1, 2]);
        assert_eq!(store.progress(&m.root_hash).unwrap(), (0, 3));

        // Download two chunks.
        store.mark_chunk_have(&m.root_hash, 0).unwrap();
        store.mark_chunk_have(&m.root_hash, 2).unwrap();
        assert_eq!(store.missing_chunks(&m.root_hash).unwrap(), vec![1]);
        assert_eq!(store.progress(&m.root_hash).unwrap(), (2, 3));

        // Complete the download.
        store.mark_chunk_have(&m.root_hash, 1).unwrap();
        store
            .mark_complete(&m.root_hash, Path::new("/tmp/demo.bin"))
            .unwrap();

        let entry = store.get_file(&m.root_hash).unwrap();
        assert_eq!(entry.role, FileRole::Seeding);
        assert_eq!(entry.local_path, PathBuf::from("/tmp/demo.bin"));
        assert_eq!(entry.size, 3000);
        assert!(store.missing_chunks(&m.root_hash).unwrap().is_empty());

        // Unknown hash -> NotFound.
        assert!(matches!(
            store.get_file("deadbeef"),
            Err(StoreError::NotFound(_))
        ));

        // Listing works.
        assert_eq!(store.list_files().unwrap().len(), 1);
    }

    #[test]
    fn seeding_registration_marks_all_chunks_present() {
        let store = Store::open_in_memory().unwrap();
        let m = test_manifest();
        store
            .upsert_file(&m, FileRole::Seeding, Path::new("/tmp/demo.bin"))
            .unwrap();
        assert_eq!(store.progress(&m.root_hash).unwrap(), (3, 3));
    }
}
