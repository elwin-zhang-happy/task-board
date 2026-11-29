-- V1.1-04: persisted run events for replay and reconnect.
--
-- Events are append-only per run, with a dense `seq` starting at 1 so the
-- frontend can resume with `after_seq`. The tenant is part of the primary key
-- so replay queries are tenant-scoped by construction.

CREATE TABLE run_event (
    tenant_id TEXT NOT NULL REFERENCES tenant(id),
    run_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    kind TEXT NOT NULL,
    payload TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (tenant_id, run_id, seq),
    FOREIGN KEY (tenant_id, run_id) REFERENCES run(tenant_id, id) ON DELETE CASCADE
);
