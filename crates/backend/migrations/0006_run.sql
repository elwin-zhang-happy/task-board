-- V1.1-02: persistent run queue.
--
-- The run table is the source of truth for the in-memory scheduler: a lost
-- queue is rebuilt by scanning `queued` rows after a restart. The partial
-- unique index is the last line of defence for "one active run per issue"
-- when two triggers race; the service also checks inside the write
-- transaction and maps the constraint violation to a 409.

CREATE TABLE run (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL REFERENCES tenant(id),
    issue_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    status TEXT NOT NULL
        CHECK (status IN ('queued', 'running', 'succeeded', 'failed', 'cancelled')),
    prompt TEXT NOT NULL,
    previous_status TEXT,
    issue_revision INTEGER NOT NULL,
    session_id TEXT,
    worktree_path TEXT,
    branch TEXT,
    exit_code INTEGER,
    error_code TEXT,
    error_message TEXT,
    cost_usd REAL,
    cancel_requested_at TEXT,
    started_at TEXT,
    ended_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (tenant_id, id),
    FOREIGN KEY (tenant_id, issue_id) REFERENCES issue(tenant_id, id) ON DELETE CASCADE,
    FOREIGN KEY (tenant_id, agent_id) REFERENCES agent(tenant_id, id)
);

CREATE INDEX ix_run_issue ON run (tenant_id, issue_id, created_at DESC);

CREATE UNIQUE INDEX ux_run_active_issue ON run (tenant_id, issue_id)
WHERE status IN ('queued', 'running');

CREATE INDEX ix_run_queue ON run (tenant_id, status, created_at);
