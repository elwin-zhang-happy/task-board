CREATE TABLE tenant (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    created_at TEXT NOT NULL
);

INSERT INTO tenant (id, name, created_at)
VALUES ('00000000-0000-0000-0000-000000000001', 'Local', '2026-11-27T00:00:00Z');

CREATE TABLE status_def (
    key TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    color TEXT NOT NULL,
    category TEXT NOT NULL CHECK (category IN ('unstarted', 'started', 'done', 'closed')),
    position INTEGER NOT NULL UNIQUE,
    is_system INTEGER NOT NULL DEFAULT 1
);

INSERT INTO status_def (key, name, color, category, position) VALUES
    ('backlog', '待办池', '#94a3b8', 'unstarted', 1),
    ('todo', '待开始', '#64748b', 'unstarted', 2),
    ('in_progress', '进行中', '#3b82f6', 'started', 3),
    ('in_review', '待验收', '#f59e0b', 'started', 4),
    ('done', '已完成', '#22c55e', 'done', 5),
    ('blocked', '阻塞', '#ef4444', 'started', 6),
    ('cancelled', '已取消', '#6b7280', 'closed', 7);

CREATE TABLE issue (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL REFERENCES tenant(id),
    number INTEGER NOT NULL,
    title TEXT NOT NULL CHECK (length(trim(title)) BETWEEN 1 AND 200),
    description TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL REFERENCES status_def(key),
    priority TEXT NOT NULL DEFAULT 'none'
        CHECK (priority IN ('urgent', 'high', 'medium', 'low', 'none')),
    due_date TEXT CHECK (
        due_date IS NULL
        OR due_date GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
    ),
    position REAL NOT NULL,
    revision INTEGER NOT NULL DEFAULT 0,
    archived_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (tenant_id, number),
    UNIQUE (tenant_id, id)
);

CREATE INDEX issue_board_idx ON issue (tenant_id, status, position)
WHERE archived_at IS NULL;

CREATE INDEX issue_due_idx ON issue (tenant_id, due_date)
WHERE archived_at IS NULL;

CREATE TABLE label (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL REFERENCES tenant(id),
    name TEXT NOT NULL CHECK (length(trim(name)) BETWEEN 1 AND 40),
    color TEXT NOT NULL CHECK (
        color GLOB '#[0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f]'
    ),
    created_at TEXT NOT NULL,
    UNIQUE (tenant_id, name),
    UNIQUE (tenant_id, id)
);

CREATE TABLE issue_label (
    tenant_id TEXT NOT NULL REFERENCES tenant(id),
    issue_id TEXT NOT NULL,
    label_id TEXT NOT NULL,
    PRIMARY KEY (tenant_id, issue_id, label_id),
    FOREIGN KEY (tenant_id, issue_id) REFERENCES issue(tenant_id, id) ON DELETE CASCADE,
    FOREIGN KEY (tenant_id, label_id) REFERENCES label(tenant_id, id) ON DELETE CASCADE
);

CREATE TABLE issue_number_counter (
    tenant_id TEXT PRIMARY KEY REFERENCES tenant(id),
    next_number INTEGER NOT NULL
);
