//! Runtime installation of the business triggers described in docs/sync.md §5.1.
//!
//! The migration only creates the `sync_*` tables. Triggers are created when a
//! lease owner enables sync and dropped when it disables sync, so a board that
//! never enables sync pays no trigger cost and never accumulates dirty rows.

use sqlx::{query::query, query_scalar::query_scalar};
use sqlx_sqlite::SqliteConnection;

use crate::platform::error::AppError;

/// Every trigger this module owns.
pub const TRIGGER_NAMES: [&str; 14] = [
    "sync_issue_ai",
    "sync_issue_au",
    "sync_issue_label_ai",
    "sync_issue_label_ad",
    "sync_label_ai",
    "sync_label_au",
    "sync_label_ad",
    "sync_project_ai",
    "sync_project_au",
    "sync_project_ad",
    "sync_comment_ai",
    "sync_comment_au",
    "sync_comment_ad",
    "sync_activity_ai",
];

const STATEMENTS: &[&str] = &[    // issue: INSERT records the whole document; UPDATE records only the sync
    // fields that changed. number/revision/updated_at are deliberately absent.
    "CREATE TRIGGER IF NOT EXISTS sync_issue_ai
     AFTER INSERT ON issue
     WHEN (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES ('issue', NEW.id, '[\"*\"]', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
    "CREATE TRIGGER IF NOT EXISTS sync_issue_au
     AFTER UPDATE ON issue
     WHEN (
         NEW.title IS NOT OLD.title
         OR NEW.description IS NOT OLD.description
         OR NEW.status IS NOT OLD.status
         OR NEW.priority IS NOT OLD.priority
         OR NEW.due_date IS NOT OLD.due_date
         OR NEW.position IS NOT OLD.position
         OR NEW.parent_id IS NOT OLD.parent_id
         OR NEW.project_id IS NOT OLD.project_id
         OR NEW.archived_at IS NOT OLD.archived_at
     ) AND (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES (
             'issue',
             NEW.id,
             (SELECT json_group_array(field) FROM (
                 SELECT 'title' AS field WHERE NEW.title IS NOT OLD.title
                 UNION ALL SELECT 'description' WHERE NEW.description IS NOT OLD.description
                 UNION ALL SELECT 'status' WHERE NEW.status IS NOT OLD.status
                 UNION ALL SELECT 'priority' WHERE NEW.priority IS NOT OLD.priority
                 UNION ALL SELECT 'due_date' WHERE NEW.due_date IS NOT OLD.due_date
                 UNION ALL SELECT 'position' WHERE NEW.position IS NOT OLD.position
                 UNION ALL SELECT 'parent_id' WHERE NEW.parent_id IS NOT OLD.parent_id
                 UNION ALL SELECT 'project_id' WHERE NEW.project_id IS NOT OLD.project_id
                 UNION ALL SELECT 'archived_at' WHERE NEW.archived_at IS NOT OLD.archived_at
             )),
             CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)
         )
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
    // issue_label: the issue document owns the label id set.
    "CREATE TRIGGER IF NOT EXISTS sync_issue_label_ai
     AFTER INSERT ON issue_label
     WHEN (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES ('issue', NEW.issue_id, '[\"label_ids\"]', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
    "CREATE TRIGGER IF NOT EXISTS sync_issue_label_ad
     AFTER DELETE ON issue_label
     WHEN (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES ('issue', OLD.issue_id, '[\"label_ids\"]', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
    // label
    "CREATE TRIGGER IF NOT EXISTS sync_label_ai
     AFTER INSERT ON label
     WHEN (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES ('label', NEW.id, '[\"*\"]', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
    "CREATE TRIGGER IF NOT EXISTS sync_label_au
     AFTER UPDATE ON label
     WHEN (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES ('label', NEW.id, '[\"name\",\"color\"]', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
    "CREATE TRIGGER IF NOT EXISTS sync_label_ad
     AFTER DELETE ON label
     WHEN (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES ('label', OLD.id, '[\"__deleted__\"]', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
    // project
    "CREATE TRIGGER IF NOT EXISTS sync_project_ai
     AFTER INSERT ON project
     WHEN (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES ('project', NEW.id, '[\"*\"]', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
    "CREATE TRIGGER IF NOT EXISTS sync_project_au
     AFTER UPDATE ON project
     WHEN (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES ('project', NEW.id, '[\"name\",\"color\"]', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
    "CREATE TRIGGER IF NOT EXISTS sync_project_ad
     AFTER DELETE ON project
     WHEN (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES ('project', OLD.id, '[\"__deleted__\"]', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
    // comment
    "CREATE TRIGGER IF NOT EXISTS sync_comment_ai
     AFTER INSERT ON issue_comment
     WHEN (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES ('comment', NEW.id, '[\"*\"]', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
    "CREATE TRIGGER IF NOT EXISTS sync_comment_au
     AFTER UPDATE ON issue_comment
     WHEN (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES ('comment', NEW.id, '[\"body\"]', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
    "CREATE TRIGGER IF NOT EXISTS sync_comment_ad
     AFTER DELETE ON issue_comment
     WHEN (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES ('comment', OLD.id, '[\"__deleted__\"]', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
    // activity is append-only.
    "CREATE TRIGGER IF NOT EXISTS sync_activity_ai
     AFTER INSERT ON issue_activity
     WHEN (SELECT applying FROM sync_guard WHERE id = 1) = 0
     BEGIN
         INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         VALUES ('activity', NEW.id, '[\"*\"]', CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = CASE
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]'
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]'
                 ELSE (SELECT json_group_array(value) FROM (
                     SELECT value FROM json_each(sync_dirty.fields)
                     UNION
                     SELECT value FROM json_each(excluded.fields)
                 ))
             END,
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms);
     END",
];

/// Creates every sync trigger. Safe to call repeatedly.
pub async fn install(conn: &mut SqliteConnection) -> Result<(), AppError> {
    for statement in STATEMENTS {
        query(statement).execute(&mut *conn).await?;
    }
    Ok(())
}

/// Drops every sync trigger, leaving business triggers such as the project
/// guard from migration 0010 untouched.
pub async fn uninstall(conn: &mut SqliteConnection) -> Result<(), AppError> {
    for name in TRIGGER_NAMES {
        query(&format!("DROP TRIGGER IF EXISTS {name}"))
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Returns the installed sync trigger names.
pub async fn installed_names(conn: &mut SqliteConnection) -> Result<Vec<String>, AppError> {
    Ok(query_scalar::<_, String>(
        "SELECT name FROM sqlite_schema WHERE type = 'trigger' AND name LIKE 'sync\\_%' ESCAPE '\\' \
         ORDER BY name",
    )
    .fetch_all(&mut *conn)
    .await?)
}

/// Marks every existing business row dirty once, when sync is first enabled.
///
/// `at_ms` is the fallback when a stored timestamp cannot be parsed.
pub async fn mark_all_dirty(conn: &mut SqliteConnection, at_ms: u64) -> Result<(), AppError> {
    let at_ms = i64::try_from(at_ms).unwrap_or(i64::MAX);
    for sql in [
        "INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         SELECT 'project', id, '[\"*\"]',
                COALESCE(CAST((julianday(created_at) - 2440587.5) * 86400000 AS INTEGER), ?1)
         FROM project
         WHERE true
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = '[\"*\"]',
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms)",
        "INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         SELECT 'label', id, '[\"*\"]',
                COALESCE(CAST((julianday(created_at) - 2440587.5) * 86400000 AS INTEGER), ?1)
         FROM label
         WHERE true
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = '[\"*\"]',
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms)",
        "INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         SELECT 'issue', id, '[\"*\"]',
                COALESCE(
                    CAST((julianday(updated_at) - 2440587.5) * 86400000 AS INTEGER),
                    CAST((julianday(created_at) - 2440587.5) * 86400000 AS INTEGER),
                    ?1
                )
         FROM issue
         WHERE true
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = '[\"*\"]',
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms)",
        "INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         SELECT 'comment', id, '[\"*\"]',
                COALESCE(
                    CAST((julianday(updated_at) - 2440587.5) * 86400000 AS INTEGER),
                    CAST((julianday(created_at) - 2440587.5) * 86400000 AS INTEGER),
                    ?1
                )
         FROM issue_comment
         WHERE true
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = '[\"*\"]',
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms)",
        "INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms)
         SELECT 'activity', id, '[\"*\"]',
                COALESCE(CAST((julianday(created_at) - 2440587.5) * 86400000 AS INTEGER), ?1)
         FROM issue_activity
         WHERE true
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET
             fields = '[\"*\"]',
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms)",
    ] {
        query(sql).bind(at_ms).execute(&mut *conn).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use sqlx::{query::query, query_as::query_as, query_scalar::query_scalar};

    use super::*;
    use crate::{modules::sync::lease, platform::tenant::LOCAL_TENANT_ID, test_support};

    async fn state() -> (tempfile::TempDir, crate::AppState) {
        test_support::state().await
    }

    fn tenant() -> String {
        LOCAL_TENANT_ID.to_string()
    }

    async fn dirty_rows(state: &crate::AppState) -> Vec<(String, String, String)> {
        query_as::<_, (String, String, String)>(
            "SELECT entity_type, entity_id, fields FROM sync_dirty ORDER BY entity_type, entity_id",
        )
        .fetch_all(&state.pool)
        .await
        .expect("dirty rows")
    }

    async fn insert_issue(state: &crate::AppState, id: &str, number: i64, title: &str) {
        query(
            "INSERT INTO issue (id, tenant_id, number, title, status, position, project_id, created_at, updated_at)
             VALUES (?, ?, ?, ?, 'backlog', 1024, ?, '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
        )
        .bind(id)
        .bind(tenant())
        .bind(number)
        .bind(title)
        .bind(format!("default-{LOCAL_TENANT_ID}"))
        .execute(&state.pool)
        .await
        .expect("issue should insert");
    }

    #[tokio::test]
    async fn installs_and_uninstalls_every_sync_trigger() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");

        install(&mut conn).await.expect("install");
        let mut expected = TRIGGER_NAMES.to_vec();
        expected.sort_unstable();
        assert_eq!(installed_names(&mut conn).await.expect("names"), expected);

        uninstall(&mut conn).await.expect("uninstall");
        assert!(installed_names(&mut conn).await.expect("names").is_empty());
        // Migration 0010's business triggers are not ours to touch.
        let business: i64 = query_scalar(
            "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'trigger' \
             AND name = 'issue_project_insert_guard'",
        )
        .fetch_one(&mut *conn)
        .await
        .expect("business trigger");
        assert_eq!(business, 1);
    }

    #[tokio::test]
    async fn initial_marking_covers_every_entity_type() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");

        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
               VALUES ('label-1', ?, 'bug', '#ef4444', '2026-12-01T00:00:00Z')",
        )
        .bind(tenant())
        .execute(&mut *conn)
        .await
        .expect("label");
        insert_issue(&state, "issue-1", 1, "Card").await;
        query(
            "INSERT INTO issue_comment (id, tenant_id, issue_id, author_type, body, created_at, updated_at) \
             VALUES ('comment-1', ?, 'issue-1', 'user', 'hi', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
        )
        .bind(tenant())
        .execute(&mut *conn)
        .await
        .expect("comment");
        query(
            "INSERT INTO issue_activity (id, tenant_id, issue_id, kind, payload, created_at) \
             VALUES ('activity-1', ?, 'issue-1', 'created', '{}', '2026-12-01T00:00:00Z')",
        )
        .bind(tenant())
        .execute(&mut *conn)
        .await
        .expect("activity");

        mark_all_dirty(&mut conn, lease::now_ms())
            .await
            .expect("mark");

        let rows = dirty_rows(&state).await;
        assert_eq!(rows.len(), 5, "default project + four entities");
        assert!(rows.iter().all(|(_, _, fields)| fields == "[\"*\"]"));
        let raw: Vec<i64> = query_scalar("SELECT dirty_at_ms FROM sync_dirty")
            .fetch_all(&state.pool)
            .await
            .expect("timestamps");
        assert!(raw.iter().all(|value| *value > 1_700_000_000_000));

        // Calling it again is idempotent.
        mark_all_dirty(&mut conn, lease::now_ms())
            .await
            .expect("mark again");
        assert_eq!(dirty_rows(&state).await.len(), 5);
    }

    #[tokio::test]
    async fn guard_suppresses_every_business_trigger() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");
        install(&mut conn).await.expect("install");

        query("UPDATE sync_guard SET applying = 1 WHERE id = 1")
            .execute(&mut *conn)
            .await
            .expect("guard on");
        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
               VALUES ('label-remote', ?, 'remote', '#123456', '2026-12-01T00:00:00Z')",
        )
        .bind(tenant())
        .execute(&mut *conn)
        .await
        .expect("label");
        insert_issue(&state, "issue-remote", 1, "Remote").await;
        assert!(
            dirty_rows(&state).await.is_empty(),
            "remote application must not record dirty rows"
        );

        query("UPDATE sync_guard SET applying = 0 WHERE id = 1")
            .execute(&mut *conn)
            .await
            .expect("guard off");
        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
               VALUES ('label-local', ?, 'local', '#123456', '2026-12-01T00:00:00Z')",
        )
        .bind(tenant())
        .execute(&mut *conn)
        .await
        .expect("label");
        assert_eq!(dirty_rows(&state).await.len(), 1);
    }

    #[tokio::test]
    async fn records_expected_fields_for_each_entity() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");
        install(&mut conn).await.expect("install");

        insert_issue(&state, "issue-1", 1, "Card").await;
        assert_eq!(
            dirty_rows(&state).await,
            vec![(
                "issue".to_owned(),
                "issue-1".to_owned(),
                "[\"*\"]".to_owned()
            )]
        );
        query("DELETE FROM sync_dirty")
            .execute(&mut *conn)
            .await
            .expect("clear");

        // Non-sync columns (revision/updated_at) must not produce a dirty row.
        query("UPDATE issue SET revision = revision + 1, updated_at = '2026-12-02T00:00:00Z' WHERE id = 'issue-1'")
            .execute(&mut *conn)
            .await
            .expect("revision bump");
        assert!(dirty_rows(&state).await.is_empty());

        query("UPDATE issue SET title = 'Renamed', status = 'todo' WHERE id = 'issue-1'")
            .execute(&mut *conn)
            .await
            .expect("issue update");
        let fields = dirty_rows(&state).await[0].2.clone();
        let mut fields: Vec<String> = serde_json::from_str(&fields).expect("fields json");
        fields.sort();
        assert_eq!(fields, ["status", "title"]);
        query("DELETE FROM sync_dirty")
            .execute(&mut *conn)
            .await
            .expect("clear");

        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
               VALUES ('label-1', ?, 'bug', '#ef4444', '2026-12-01T00:00:00Z')",
        )
        .bind(tenant())
        .execute(&mut *conn)
        .await
        .expect("label insert");
        assert_eq!(dirty_rows(&state).await[0].2, "[\"*\"]");
        query("DELETE FROM sync_dirty")
            .execute(&mut *conn)
            .await
            .expect("clear");
        query("UPDATE label SET color = '#123456' WHERE id = 'label-1'")
            .execute(&mut *conn)
            .await
            .expect("label update");
        assert_eq!(dirty_rows(&state).await[0].2, "[\"name\",\"color\"]");
        query("DELETE FROM label WHERE id = 'label-1'")
            .execute(&mut *conn)
            .await
            .expect("label delete");
        assert_eq!(dirty_rows(&state).await[0].2, "[\"__deleted__\"]");
        query("DELETE FROM sync_dirty")
            .execute(&mut *conn)
            .await
            .expect("clear");

        query(
            "INSERT INTO issue_label (tenant_id, issue_id, label_id) \
               VALUES (?, 'issue-1', 'label-2')",
        )
        .bind(tenant())
        .execute(&mut *conn)
        .await
        .expect_err("missing label should fail the foreign key");

        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
               VALUES ('label-2', ?, 'feat', '#22c55e', '2026-12-01T00:00:00Z')",
        )
        .bind(tenant())
        .execute(&mut *conn)
        .await
        .expect("label 2");
        query(
            "INSERT INTO issue_label (tenant_id, issue_id, label_id) \
               VALUES (?, 'issue-1', 'label-2')",
        )
        .bind(tenant())
        .execute(&mut *conn)
        .await
        .expect("label link");
        assert_eq!(dirty_rows(&state).await[0].2, "[\"label_ids\"]");
        query("DELETE FROM issue_label WHERE issue_id = 'issue-1'")
            .execute(&mut *conn)
            .await
            .expect("label unlink");
        assert_eq!(dirty_rows(&state).await[0].2, "[\"label_ids\"]");
        query("DELETE FROM sync_dirty")
            .execute(&mut *conn)
            .await
            .expect("clear");

        query(
            "INSERT INTO issue_comment (id, tenant_id, issue_id, author_type, body, created_at, updated_at) \
             VALUES ('comment-1', ?, 'issue-1', 'user', 'hi', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
        )
        .bind(tenant())
        .execute(&mut *conn)
        .await
        .expect("comment");
        assert_eq!(dirty_rows(&state).await[0].2, "[\"*\"]");
        query("DELETE FROM sync_dirty")
            .execute(&mut *conn)
            .await
            .expect("clear");
        query("UPDATE issue_comment SET body = 'edited' WHERE id = 'comment-1'")
            .execute(&mut *conn)
            .await
            .expect("comment update");
        assert_eq!(dirty_rows(&state).await[0].2, "[\"body\"]");
        query("DELETE FROM issue_comment WHERE id = 'comment-1'")
            .execute(&mut *conn)
            .await
            .expect("comment delete");
        assert_eq!(dirty_rows(&state).await[0].2, "[\"__deleted__\"]");
        query("DELETE FROM sync_dirty")
            .execute(&mut *conn)
            .await
            .expect("clear");

        query(
            "INSERT INTO issue_activity (id, tenant_id, issue_id, kind, payload, created_at) \
             VALUES ('activity-1', ?, 'issue-1', 'created', '{}', '2026-12-01T00:00:00Z')",
        )
        .bind(tenant())
        .execute(&mut *conn)
        .await
        .expect("activity");
        assert_eq!(dirty_rows(&state).await[0].2, "[\"*\"]");
    }

    #[tokio::test]
    async fn delete_sentinel_wins_over_other_fields() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");
        install(&mut conn).await.expect("install");

        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
               VALUES ('label-1', ?, 'bug', '#ef4444', '2026-12-01T00:00:00Z')",
        )
        .bind(tenant())
        .execute(&mut *conn)
        .await
        .expect("label");
        query("UPDATE label SET name = 'renamed' WHERE id = 'label-1'")
            .execute(&mut *conn)
            .await
            .expect("update");
        query("DELETE FROM label WHERE id = 'label-1'")
            .execute(&mut *conn)
            .await
            .expect("delete");

        let rows = dirty_rows(&state).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].2, "[\"__deleted__\"]");
    }
}
