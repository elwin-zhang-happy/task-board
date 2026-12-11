-- Sync hub schema, protocol 1. See docs/sync.md §7.2.
-- One row: the workspace this server relays.

CREATE TABLE workspace (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    protocol   INTEGER NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE device (
    id           TEXT PRIMARY KEY,          -- UUID v7; also the HLC node
    name         TEXT NOT NULL,
    key_prefix   TEXT NOT NULL,             -- display/log prefix only
    key_hash     TEXT NOT NULL,             -- hex SHA-256 of the full key
    created_at   TEXT NOT NULL,
    last_seen_at TEXT,
    last_ack_seq INTEGER NOT NULL DEFAULT 0,
    revoked_at   TEXT
);

CREATE TABLE entity (
    entity_type TEXT NOT NULL,
    entity_id   TEXT NOT NULL,
    deleted     INTEGER NOT NULL DEFAULT 0,
    payload     TEXT NOT NULL CHECK (json_valid(payload)),
    field_hlcs  TEXT NOT NULL CHECK (json_valid(field_hlcs)),
    updated_hlc TEXT NOT NULL,
    updated_at  TEXT NOT NULL,
    PRIMARY KEY (entity_type, entity_id)
);

CREATE TABLE change (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    op_id       TEXT NOT NULL UNIQUE,       -- client idempotency key
    device_id   TEXT NOT NULL REFERENCES device(id),
    entity_type TEXT NOT NULL,
    entity_id   TEXT NOT NULL,
    op          TEXT NOT NULL CHECK (op IN ('upsert', 'delete')),
    hlc         TEXT NOT NULL,
    payload     TEXT CHECK (payload IS NULL OR json_valid(payload)),
    field_hlcs  TEXT CHECK (field_hlcs IS NULL OR json_valid(field_hlcs)),
    received_at TEXT NOT NULL
);
CREATE INDEX ix_change_received ON change (received_at);
CREATE INDEX ix_change_entity ON change (entity_type, entity_id);

CREATE TABLE number_counter (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    next_number INTEGER NOT NULL CHECK (next_number >= 1)
);

CREATE TABLE number_block (
    id           TEXT PRIMARY KEY,          -- reservation_id
    device_id    TEXT NOT NULL REFERENCES device(id),
    start_number INTEGER NOT NULL,
    end_number   INTEGER NOT NULL,
    created_at   TEXT NOT NULL,
    UNIQUE (device_id, start_number),
    CHECK (end_number >= start_number)
);

CREATE TABLE issue_number (
    number    INTEGER PRIMARY KEY,
    entity_id TEXT NOT NULL UNIQUE
);

CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
