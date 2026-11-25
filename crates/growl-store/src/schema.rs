pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS files (
    root_hash     TEXT PRIMARY KEY,        -- hex Merkle root = content ID
    name          TEXT NOT NULL,
    size          INTEGER NOT NULL,
    chunk_size    INTEGER NOT NULL,
    role          TEXT NOT NULL CHECK (role IN ('seeding', 'downloading')),
    local_path    TEXT NOT NULL,
    manifest_json TEXT NOT NULL,
    created_at    TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS chunks (
    root_hash   TEXT NOT NULL REFERENCES files(root_hash) ON DELETE CASCADE,
    chunk_index INTEGER NOT NULL,
    hash        TEXT NOT NULL,             -- expected SHA-256, hex
    have        INTEGER NOT NULL DEFAULT 0, -- 1 = downloaded and verified
    PRIMARY KEY (root_hash, chunk_index)
);

CREATE INDEX IF NOT EXISTS idx_chunks_missing
    ON chunks(root_hash, have);
"#;
