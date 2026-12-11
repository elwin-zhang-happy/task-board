-- M4-01: client-side sync capture tables (docs/sync.md §5.1).
--
-- This migration only creates storage. The business triggers are installed and
-- dropped by `modules::sync::triggers` at runtime, because a database without
-- sync enabled must not pay trigger costs or grow `sync_dirty`.

CREATE TABLE sync_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- Entities and fields waiting to be captured. `fields` is a JSON array;
-- `["*"]` means the whole document, `["__deleted__"]` is a delete sentinel.
CREATE TABLE sync_dirty (
    entity_type TEXT NOT NULL,
    entity_id   TEXT NOT NULL,
    fields      TEXT NOT NULL,
    dirty_at_ms INTEGER NOT NULL,
    PRIMARY KEY (entity_type, entity_id)
);

CREATE INDEX sync_dirty_at_idx ON sync_dirty (dirty_at_ms);

-- Captured changes waiting to be pushed. Kept until the server accepts them.
CREATE TABLE sync_outbox (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    op_id       TEXT NOT NULL UNIQUE,
    entity_type TEXT NOT NULL,
    entity_id   TEXT NOT NULL,
    op          TEXT NOT NULL CHECK (op IN ('upsert', 'delete')),
    payload     TEXT,
    field_hlcs  TEXT NOT NULL,
    hlc         TEXT NOT NULL,
    created_at  TEXT NOT NULL
);

CREATE INDEX sync_outbox_entity_idx ON sync_outbox (entity_type, entity_id);

-- Per-entity winners known locally. `deleted = 1` is also the tombstone that
-- keeps a late remote upsert from resurrecting a deleted entity.
CREATE TABLE sync_entity_state (
    entity_type TEXT NOT NULL,
    entity_id   TEXT NOT NULL,
    field_hlcs  TEXT NOT NULL,
    updated_hlc TEXT NOT NULL,
    deleted     INTEGER NOT NULL DEFAULT 0 CHECK (deleted IN (0, 1)),
    updated_at  TEXT NOT NULL,
    PRIMARY KEY (entity_type, entity_id)
);

CREATE INDEX sync_entity_state_updated_idx ON sync_entity_state (updated_hlc);

-- Local-only conflict log; never synchronized.
CREATE TABLE sync_conflict (
    id            TEXT PRIMARY KEY,
    entity_type   TEXT NOT NULL,
    entity_id     TEXT NOT NULL,
    field         TEXT,
    local_value   TEXT,
    remote_value  TEXT,
    winner        TEXT NOT NULL CHECK (winner IN ('local', 'remote')),
    remote_device TEXT,
    detected_at   TEXT NOT NULL
);

CREATE INDEX sync_conflict_detected_idx ON sync_conflict (detected_at);
CREATE INDEX sync_conflict_entity_idx ON sync_conflict (entity_type, entity_id);

-- Number segments issued by the sync hub, see docs/sync.md §6.
CREATE TABLE sync_number_block (
    reservation_id TEXT PRIMARY KEY,
    start_number   INTEGER NOT NULL,
    end_number     INTEGER NOT NULL,
    next_number    INTEGER NOT NULL,
    created_at     TEXT NOT NULL
);

-- Exactly one process may capture, push, pull, and own the triggers for a
-- database. `renewed_at` is epoch milliseconds.
CREATE TABLE sync_lease (
    id         INTEGER PRIMARY KEY CHECK (id = 1),
    owner      TEXT NOT NULL,
    renewed_at INTEGER NOT NULL
);

-- Suppresses business triggers while remote changes are applied. Applied in
-- the same transaction as the writes, so a rollback restores `applying = 0`.
CREATE TABLE sync_guard (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    applying INTEGER NOT NULL DEFAULT 0 CHECK (applying IN (0, 1))
);

INSERT INTO sync_guard (id, applying) VALUES (1, 0);
