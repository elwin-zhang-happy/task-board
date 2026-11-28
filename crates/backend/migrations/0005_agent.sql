-- V1.1-01: per-tenant agent configuration.
--
-- cli_path stores the resolved absolute CLI path because a GUI-launched app
-- inherits a narrow PATH. NULL means "resolve again on the next probe or test".

CREATE TABLE agent (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL REFERENCES tenant(id),
    name TEXT NOT NULL,
    runtime TEXT NOT NULL DEFAULT 'claude-code',
    model TEXT,
    repo_path TEXT NOT NULL,
    permission_mode TEXT NOT NULL DEFAULT 'acceptEdits'
        CHECK (permission_mode IN ('plan', 'acceptEdits', 'dontAsk')),
    max_turns INTEGER,
    timeout_secs INTEGER NOT NULL DEFAULT 1800,
    concurrency INTEGER NOT NULL DEFAULT 1 CHECK (concurrency BETWEEN 1 AND 4),
    max_budget_usd REAL,
    cli_path TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (tenant_id, id)
);

CREATE INDEX ix_agent_tenant ON agent (tenant_id, enabled);
