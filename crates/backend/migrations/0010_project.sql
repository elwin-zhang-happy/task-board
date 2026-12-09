-- Projects: every card belongs to exactly one project, and cards are filtered
-- and grouped by it.

CREATE TABLE project (
    id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL REFERENCES tenant(id),
    name TEXT NOT NULL CHECK (length(trim(name)) BETWEEN 1 AND 60),
    color TEXT NOT NULL CHECK (
        color GLOB '#[0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f]'
    ),
    is_default INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    created_at TEXT NOT NULL,
    UNIQUE (tenant_id, name),
    UNIQUE (tenant_id, id)
);

-- At most one default project per tenant; it receives cards created without an
-- explicit project and can never be deleted.
CREATE UNIQUE INDEX project_default_idx ON project (tenant_id) WHERE is_default = 1;

-- Seed one default project per existing tenant so every pre-existing card has a
-- home. The identifier is deterministic, which lets the backfill below run
-- without a temporary mapping table.
INSERT INTO project (id, tenant_id, name, color, is_default, created_at)
SELECT 'default-' || id, id, '默认项目', '#64748b', 1, '2026-12-09T00:00:00Z'
FROM tenant;

-- SQLite cannot add a NOT NULL column with a non-NULL default together with a
-- REFERENCES clause, so the column is added nullable and the triggers below
-- enforce that it is always set and points at the tenant's own project.
ALTER TABLE issue ADD COLUMN project_id TEXT REFERENCES project(id);

UPDATE issue SET project_id = 'default-' || tenant_id;

CREATE INDEX ix_issue_project ON issue (tenant_id, project_id, position);

-- Stand in for FOREIGN KEY (tenant_id, project_id) REFERENCES project
-- (tenant_id, id): a card must name a project of its own tenant.
CREATE TRIGGER issue_project_insert_guard
BEFORE INSERT ON issue
WHEN NEW.project_id IS NULL
  OR NOT EXISTS (
    SELECT 1 FROM project
    WHERE tenant_id = NEW.tenant_id AND id = NEW.project_id
  )
BEGIN
  SELECT RAISE(ABORT, 'invalid issue project');
END;

CREATE TRIGGER issue_project_update_guard
BEFORE UPDATE OF project_id ON issue
WHEN NEW.project_id IS NULL
  OR NOT EXISTS (
    SELECT 1 FROM project
    WHERE tenant_id = NEW.tenant_id AND id = NEW.project_id
  )
BEGIN
  SELECT RAISE(ABORT, 'invalid issue project');
END;
