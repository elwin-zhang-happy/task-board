-- M5-01: full-text index over issue titles and descriptions.
--
-- The FTS table is an external-content index: the rows live in `issue`, and
-- only the inverted index is stored here. Tenancy and archival filtering stay
-- in `issue`, because `search` joins the two tables instead of duplicating
-- those columns into the index.
CREATE VIRTUAL TABLE issue_fts USING fts5(
    title,
    description,
    content='issue',
    content_rowid='rowid'
);

-- Keep the index in step with the content table. The update trigger only fires
-- when an indexed column is assigned, so a status or position change does not
-- touch the index.
CREATE TRIGGER issue_fts_insert
AFTER INSERT ON issue
BEGIN
    INSERT INTO issue_fts (rowid, title, description)
    VALUES (new.rowid, new.title, new.description);
END;

CREATE TRIGGER issue_fts_delete
AFTER DELETE ON issue
BEGIN
    INSERT INTO issue_fts (issue_fts, rowid, title, description)
    VALUES ('delete', old.rowid, old.title, old.description);
END;

CREATE TRIGGER issue_fts_update
AFTER UPDATE OF title, description ON issue
BEGIN
    INSERT INTO issue_fts (issue_fts, rowid, title, description)
    VALUES ('delete', old.rowid, old.title, old.description);
    INSERT INTO issue_fts (rowid, title, description)
    VALUES (new.rowid, new.title, new.description);
END;

-- Backfill rows that existed before this migration.
INSERT INTO issue_fts (issue_fts) VALUES ('rebuild');
