-- Cross-process change signal for the board.
--
-- Every application write transaction bumps `revision` inside the same
-- transaction. A watcher connection polls the row to notice commits made by
-- another process sharing the database (desktop app and standalone server)
-- without the noise of high-frequency run log rows.

CREATE TABLE board_revision (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    revision INTEGER NOT NULL
);

INSERT INTO board_revision (id, revision) VALUES (1, 0);
