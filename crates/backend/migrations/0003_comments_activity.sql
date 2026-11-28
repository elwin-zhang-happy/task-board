-- M4-02: issue comments and activity log.
--
-- issue_comment is the single owner of comment rows. V1.1 writes
-- author_type = 'agent' / 'system' rows into this table instead of adding a
-- second comment table.

CREATE TABLE issue_comment (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL REFERENCES tenant(id),
    issue_id TEXT NOT NULL,
    parent_id TEXT,
    author_type TEXT NOT NULL CHECK (author_type IN ('user', 'agent', 'system')),
    author_name TEXT,
    body TEXT NOT NULL CHECK (length(trim(body)) BETWEEN 1 AND 20000),
    metadata TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (tenant_id, id),
    FOREIGN KEY (tenant_id, issue_id) REFERENCES issue(tenant_id, id) ON DELETE CASCADE,
    FOREIGN KEY (tenant_id, parent_id) REFERENCES issue_comment(tenant_id, id)
);

CREATE INDEX ix_comment_issue ON issue_comment (tenant_id, issue_id, created_at);

CREATE TABLE issue_activity (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL REFERENCES tenant(id),
    issue_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    payload TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY (tenant_id, issue_id) REFERENCES issue(tenant_id, id) ON DELETE CASCADE
);

CREATE INDEX ix_activity_issue ON issue_activity (tenant_id, issue_id, created_at);
