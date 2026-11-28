-- M4-01: adjacency list for subtasks.

ALTER TABLE issue ADD COLUMN parent_id TEXT;

CREATE INDEX ix_issue_parent ON issue (tenant_id, parent_id, position);

-- SQLite cannot add a composite foreign key to an existing table, so these
-- triggers stand in for
--   FOREIGN KEY (tenant_id, parent_id) REFERENCES issue (tenant_id, id):
-- a parent must be an issue of the same tenant, and an issue cannot parent
-- itself. Cycle prevention lives in the service layer, where it can return a
-- field error.
CREATE TRIGGER issue_parent_insert_guard
BEFORE INSERT ON issue
WHEN NEW.parent_id IS NOT NULL
  AND NOT EXISTS (
    SELECT 1 FROM issue
    WHERE tenant_id = NEW.tenant_id
      AND id = NEW.parent_id
      AND id <> NEW.id
  )
BEGIN
  SELECT RAISE(ABORT, 'invalid issue parent');
END;

CREATE TRIGGER issue_parent_update_guard
BEFORE UPDATE OF parent_id ON issue
WHEN NEW.parent_id IS NOT NULL
  AND NOT EXISTS (
    SELECT 1 FROM issue
    WHERE tenant_id = NEW.tenant_id
      AND id = NEW.parent_id
      AND id <> NEW.id
  )
BEGIN
  SELECT RAISE(ABORT, 'invalid issue parent');
END;
