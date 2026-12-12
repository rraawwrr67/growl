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

-- Content-addressed chunk index: which local file holds a chunk with
-- this hash. Enables cross-version and cross-file chunk reuse (stage 3).
CREATE TABLE IF NOT EXISTS chunk_locations (
    chunk_hash  TEXT NOT NULL,
    root_hash   TEXT NOT NULL REFERENCES files(root_hash) ON DELETE CASCADE,
    chunk_index INTEGER NOT NULL,
    PRIMARY KEY (chunk_hash, root_hash)
);

CREATE INDEX IF NOT EXISTS idx_chunk_locations_hash
    ON chunk_locations(chunk_hash);

CREATE TABLE IF NOT EXISTS game_installations (
    root_hash     TEXT PRIMARY KEY REFERENCES files(root_hash) ON DELETE CASCADE,
    install_path  TEXT NOT NULL,
    installed_at  TEXT NOT NULL DEFAULT (datetime('now'))
);

-- Stage 2: transfer accounting and test economy.

-- Signed receipts: one per (content, chunk, seeder, downloader) pair.
-- direction: 'received' (we seeded, peer confirmed) or 'issued' (we
-- downloaded, we signed for the seeder).
CREATE TABLE IF NOT EXISTS receipts (
    id              INTEGER PRIMARY KEY,
    root_hash       TEXT NOT NULL,
    chunk_index     INTEGER NOT NULL,
    chunk_hash      TEXT NOT NULL,
    bytes           INTEGER NOT NULL,
    seeder_peer     TEXT NOT NULL,
    downloader_peer TEXT NOT NULL,
    timestamp_ms    INTEGER NOT NULL,
    signature       TEXT NOT NULL,
    direction       TEXT NOT NULL CHECK (direction IN ('received', 'issued')),
    created_at      TEXT NOT NULL DEFAULT (datetime('now')),
    UNIQUE(root_hash, chunk_index, seeder_peer, downloader_peer)
);

-- Test purchases: price split into author share and distribution pool.
CREATE TABLE IF NOT EXISTS purchases (
    id            INTEGER PRIMARY KEY,
    root_hash     TEXT NOT NULL,
    buyer         TEXT NOT NULL,
    price         INTEGER NOT NULL,
    author_share  INTEGER NOT NULL,
    pool          INTEGER NOT NULL,
    settled       INTEGER NOT NULL DEFAULT 0,
    created_at    TEXT NOT NULL DEFAULT (datetime('now'))
);

-- Test-currency balances keyed by account (peer id or test name).
CREATE TABLE IF NOT EXISTS balances (
    account TEXT PRIMARY KEY,
    balance INTEGER NOT NULL DEFAULT 0
);

-- Payouts executed during settlement (audit trail).
CREATE TABLE IF NOT EXISTS payouts (
    id          INTEGER PRIMARY KEY,
    purchase_id INTEGER NOT NULL REFERENCES purchases(id),
    peer        TEXT NOT NULL,
    bytes       INTEGER NOT NULL,
    amount      INTEGER NOT NULL,
    created_at  TEXT NOT NULL DEFAULT (datetime('now'))
);

-- Stage 4: locally observed seeder statistics and reward audit trail.
-- Both received and locally issued receipts contribute: every node can
-- build the same local reputation view without a central coordinator.
CREATE TABLE IF NOT EXISTS seeder_stats (
    peer            TEXT PRIMARY KEY,
    bonus_balance   INTEGER NOT NULL DEFAULT 0,
    reputation      INTEGER NOT NULL DEFAULT 0,
    confirmed_bytes INTEGER NOT NULL DEFAULT 0,
    updated_at_ms   INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS seeder_daily_stats (
    peer              TEXT NOT NULL,
    day               INTEGER NOT NULL,
    confirmed_bytes   INTEGER NOT NULL DEFAULT 0,
    bonus_earned      INTEGER NOT NULL DEFAULT 0,
    reputation_earned INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (peer, day)
);

CREATE TABLE IF NOT EXISTS downloader_daily_stats (
    seeder_peer     TEXT NOT NULL,
    downloader_peer TEXT NOT NULL,
    day             INTEGER NOT NULL,
    confirmed_bytes INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (seeder_peer, downloader_peer, day)
);

CREATE TABLE IF NOT EXISTS bonus_ledger (
    id              INTEGER PRIMARY KEY,
    receipt_id      INTEGER NOT NULL UNIQUE REFERENCES receipts(id),
    peer            TEXT NOT NULL,
    downloader_peer TEXT NOT NULL,
    day             INTEGER NOT NULL,
    credited_bytes  INTEGER NOT NULL,
    bonus           INTEGER NOT NULL,
    reputation      INTEGER NOT NULL,
    created_at_ms   INTEGER NOT NULL
);

-- Stage 5: multi-factor reputation, availability and transfer outcomes.
-- A row is created on the first receipt, failure or availability observation.
CREATE TABLE IF NOT EXISTS seeder_reputation_stats (
    peer                  TEXT PRIMARY KEY,
    successful_transfers  INTEGER NOT NULL DEFAULT 0,
    failed_transfers      INTEGER NOT NULL DEFAULT 0,
    interrupted_transfers INTEGER NOT NULL DEFAULT 0,
    timed_bytes           INTEGER NOT NULL DEFAULT 0,
    transfer_time_ms      INTEGER NOT NULL DEFAULT 0,
    completed_seeds       INTEGER NOT NULL DEFAULT 0,
    online_ms             INTEGER NOT NULL DEFAULT 0,
    offline_ms            INTEGER NOT NULL DEFAULT 0,
    last_observed_ms      INTEGER NOT NULL DEFAULT 0,
    is_online             INTEGER,
    updated_at_ms         INTEGER NOT NULL DEFAULT 0
);

-- One completed distribution per content/downloader pair. This prevents a
-- retry or a duplicate receipt from inflating the completion component.
CREATE TABLE IF NOT EXISTS seeder_completed_seeds (
    seeder_peer     TEXT NOT NULL,
    downloader_peer TEXT NOT NULL,
    root_hash       TEXT NOT NULL,
    completed_at_ms INTEGER NOT NULL,
    PRIMARY KEY (seeder_peer, downloader_peer, root_hash)
);

CREATE INDEX IF NOT EXISTS idx_seeder_reputation_success
    ON seeder_reputation_stats(successful_transfers DESC, peer);
CREATE INDEX IF NOT EXISTS idx_seeder_stats_rating
    ON seeder_stats(reputation DESC, confirmed_bytes DESC, peer);
CREATE INDEX IF NOT EXISTS idx_bonus_ledger_peer
    ON bonus_ledger(peer, day);
"#;
