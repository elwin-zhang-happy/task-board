//! Dirty rows → outbox capture (docs/sync.md §5.3).
//!
//! [`capture_in_tx`] works inside the caller's transaction, so the apply path
//! can capture local edits in the same transaction that applies a remote page.
//! [`capture_dirty`] is the worker/API entry point and takes the application
//! write lock through [`SyncService::capture`](super::service::SyncService::capture).

use std::collections::BTreeMap;

use lighthouse_task_board_sync_core::{
    entity,
    hlc::Hlc,
    protocol::{ChangeOp, EntityType},
};
use serde_json::Value;
use sqlx::{query::query, query_scalar::query_scalar, row::Row};
use sqlx_sqlite::SqliteConnection;
use uuid::Uuid;

use crate::{
    AppState,
    modules::sync::{documents, lease},
    platform::{clock::now_rfc3339, error::AppError},
};

pub(crate) const LAST_HLC_KEY: &str = "last_hlc";
pub(crate) const LAST_CAPTURE_KEY: &str = "last_capture_at";
pub(crate) const LAST_PULL_CURSOR_KEY: &str = "last_pull_cursor";
pub(crate) const LAST_SYNC_AT_KEY: &str = "last_sync_at";
pub(crate) const CLOCK_OFFSET_KEY: &str = "clock_offset_ms";

const DELETE_SENTINEL: &str = "__deleted__";
const ALL_FIELDS: &str = "*";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Upsert,
    Delete,
    Skip,
}

#[derive(Debug)]
struct DirtyRow {
    entity_type: EntityType,
    entity_id: String,
    fields: Vec<String>,
    action: Action,
    dirty_at_ms: i64,
}

/// Captures every dirty row inside `conn`'s transaction.
///
/// Returns the number of changes written to the outbox. The caller owns the
/// transaction (and therefore rollback); nothing is committed here.
pub async fn capture_in_tx(
    conn: &mut SqliteConnection,
    device_id: Uuid,
) -> Result<usize, AppError> {
    capture_in_tx_at(conn, device_id, 0).await
}

/// [`capture_in_tx`] with the hub's clock correction applied to new HLCs.
pub(crate) async fn capture_in_tx_at(
    conn: &mut SqliteConnection,
    device_id: Uuid,
    clock_offset_ms: i64,
) -> Result<usize, AppError> {
    let now_ms = corrected_now_ms(clock_offset_ms);
    let now = now_rfc3339()?;
    let mut dirty = Vec::new();
    for mut row in load_dirty(conn).await? {
        row.action = decide_action(conn, &row).await?;
        if row.action == Action::Skip {
            // The row cannot be represented as a sync change; drop it instead
            // of retrying forever.
            delete_dirty(conn, &row).await?;
        } else {
            dirty.push(row);
        }
    }
    if dirty.is_empty() {
        return Ok(0);
    }

    // Decide the operation before sorting: a delete sentinel on a row that was
    // recreated must be treated as an upsert of the whole document.
    dirty.sort_by_key(sort_key);

    let mut last_hlc = read_last_hlc(conn).await?;
    let mut captured = 0;
    for row in dirty {
        let hlc = Hlc::next(last_hlc.as_ref(), now_ms, device_id);
        last_hlc = Some(hlc);

        let (op, payload, field_hlcs) = match row.action {
            Action::Upsert => {
                let Some(document) =
                    documents::document_for(conn, row.entity_type, &row.entity_id).await?
                else {
                    tracing::warn!(
                        entity_type = %row.entity_type,
                        entity_id = row.entity_id,
                        "dirty row disappeared before capture"
                    );
                    delete_dirty(conn, &row).await?;
                    continue;
                };
                let fields = resolved_fields(&row);
                let field_hlcs: BTreeMap<String, Hlc> =
                    fields.into_iter().map(|field| (field, hlc)).collect();
                (ChangeOp::Upsert, Some(document), field_hlcs)
            }
            Action::Delete => (ChangeOp::Delete, None, BTreeMap::new()),
            Action::Skip => continue,
        };

        write_outbox(conn, &row, op, payload.as_ref(), &field_hlcs, hlc, &now).await?;
        write_entity_state(conn, &row, &field_hlcs, hlc, &now).await?;
        delete_dirty(conn, &row).await?;
        captured += 1;
    }

    if let Some(hlc) = last_hlc {
        write_meta(conn, LAST_HLC_KEY, &hlc.to_string()).await?;
    }
    write_meta(conn, LAST_CAPTURE_KEY, &now).await?;
    Ok(captured)
}

/// Worker/API entry point: capture within the application write lock.
///
/// No-op unless synchronization is enabled and this process owns the lease.
pub async fn capture_dirty(state: &AppState) -> Result<usize, AppError> {
    state.sync.capture().await
}

async fn load_dirty(conn: &mut SqliteConnection) -> Result<Vec<DirtyRow>, AppError> {
    let rows = query(
        "SELECT entity_type, entity_id, fields, dirty_at_ms FROM sync_dirty \
         ORDER BY dirty_at_ms ASC, entity_type ASC, entity_id ASC",
    )
    .fetch_all(&mut *conn)
    .await?;

    let mut dirty = Vec::with_capacity(rows.len());
    for row in rows {
        let type_text: String = row.get("entity_type");
        let Some(entity_type) = parse_entity_type(&type_text) else {
            tracing::warn!(entity_type = %type_text, "unknown sync entity type in dirty table");
            continue;
        };
        let fields_text: String = row.get("fields");
        let fields = match serde_json::from_str::<Vec<String>>(&fields_text) {
            Ok(fields) => fields,
            Err(error) => {
                tracing::warn!(
                    entity_type = %type_text,
                    entity_id = %row.get::<String, _>("entity_id"),
                    %error,
                    "invalid dirty fields; capturing the whole document"
                );
                vec![ALL_FIELDS.to_owned()]
            }
        };
        dirty.push(DirtyRow {
            entity_type,
            entity_id: row.get("entity_id"),
            fields,
            action: Action::Skip,
            dirty_at_ms: row.get("dirty_at_ms"),
        });
    }
    Ok(dirty)
}

async fn decide_action(conn: &mut SqliteConnection, row: &DirtyRow) -> Result<Action, AppError> {
    let exists = documents::entity_exists(conn, row.entity_type, &row.entity_id).await?;
    if exists {
        return Ok(Action::Upsert);
    }
    let deletable = matches!(
        row.entity_type,
        EntityType::Project | EntityType::Label | EntityType::Comment
    );
    if !deletable {
        tracing::warn!(
            entity_type = %row.entity_type,
            entity_id = row.entity_id,
            "dropping dirty row for a missing entity that cannot be deleted"
        );
        return Ok(Action::Skip);
    }
    Ok(Action::Delete)
}

fn resolved_fields(row: &DirtyRow) -> Vec<String> {
    let sentinel = row.fields.iter().any(|field| field == DELETE_SENTINEL);
    let all = sentinel || row.fields.iter().any(|field| field == ALL_FIELDS);
    if all {
        return entity::sync_fields(row.entity_type)
            .iter()
            .map(|field| (*field).to_owned())
            .collect();
    }
    let allowed = entity::sync_fields(row.entity_type);
    let mut fields: Vec<String> = row
        .fields
        .iter()
        .filter(|field| allowed.contains(&field.as_str()))
        .cloned()
        .collect();
    if fields.is_empty() {
        fields = allowed.iter().map(|field| (*field).to_owned()).collect();
    }
    fields
}

fn sort_key(row: &DirtyRow) -> (u8, u8, i64, String) {
    let type_rank = match row.entity_type {
        EntityType::Project => 0,
        EntityType::Label => 1,
        EntityType::Issue => 2,
        EntityType::Comment => 3,
        EntityType::Activity => 4,
    };
    match row.action {
        // Upserts follow dependency order: project → label → issue → comment →
        // activity.
        Action::Upsert => (0, type_rank, row.dirty_at_ms, row.entity_id.clone()),
        // Deletes run last, in reverse dependency order.
        Action::Delete => (1, 4 - type_rank, row.dirty_at_ms, row.entity_id.clone()),
        Action::Skip => (2, type_rank, row.dirty_at_ms, row.entity_id.clone()),
    }
}

fn parse_entity_type(value: &str) -> Option<EntityType> {
    match value {
        "project" => Some(EntityType::Project),
        "label" => Some(EntityType::Label),
        "issue" => Some(EntityType::Issue),
        "comment" => Some(EntityType::Comment),
        "activity" => Some(EntityType::Activity),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
async fn write_outbox(
    conn: &mut SqliteConnection,
    row: &DirtyRow,
    op: ChangeOp,
    payload: Option<&Value>,
    field_hlcs: &BTreeMap<String, Hlc>,
    hlc: Hlc,
    now: &str,
) -> Result<(), AppError> {
    let payload = payload
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    let field_hlcs = serde_json::to_string(field_hlcs)
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;

    query(
        "INSERT INTO sync_outbox \
         (op_id, entity_type, entity_id, op, payload, field_hlcs, hlc, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(row.entity_type.as_str())
    .bind(&row.entity_id)
    .bind(op.as_str())
    .bind(payload)
    .bind(field_hlcs)
    .bind(hlc.to_string())
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn write_entity_state(
    conn: &mut SqliteConnection,
    row: &DirtyRow,
    field_hlcs: &BTreeMap<String, Hlc>,
    hlc: Hlc,
    now: &str,
) -> Result<(), AppError> {
    let existing = query(
        "SELECT field_hlcs, updated_hlc FROM sync_entity_state \
         WHERE entity_type = ? AND entity_id = ?",
    )
    .bind(row.entity_type.as_str())
    .bind(&row.entity_id)
    .fetch_optional(&mut *conn)
    .await?;

    let (mut merged, previous_updated) = match existing {
        Some(existing) => {
            let fields: BTreeMap<String, Hlc> =
                serde_json::from_str(&existing.get::<String, _>("field_hlcs")).unwrap_or_default();
            let updated: Option<Hlc> = existing.get::<String, _>("updated_hlc").parse().ok();
            (fields, updated)
        }
        None => (BTreeMap::new(), None),
    };

    let (merged, deleted) = match row.action {
        Action::Delete => (BTreeMap::new(), true),
        _ => {
            merged.extend(field_hlcs.iter().map(|(field, hlc)| (field.clone(), *hlc)));
            (merged, false)
        }
    };
    let updated = previous_updated.map_or(hlc, |previous| previous.max(hlc));
    let encoded = serde_json::to_string(&merged)
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;

    query(
        "INSERT INTO sync_entity_state \
         (entity_type, entity_id, field_hlcs, updated_hlc, deleted, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?) \
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET \
             field_hlcs = excluded.field_hlcs, \
             updated_hlc = excluded.updated_hlc, \
             deleted = excluded.deleted, \
             updated_at = excluded.updated_at",
    )
    .bind(row.entity_type.as_str())
    .bind(&row.entity_id)
    .bind(encoded)
    .bind(updated.to_string())
    .bind(i64::from(deleted))
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn delete_dirty(conn: &mut SqliteConnection, row: &DirtyRow) -> Result<(), AppError> {
    query("DELETE FROM sync_dirty WHERE entity_type = ? AND entity_id = ?")
        .bind(row.entity_type.as_str())
        .bind(&row.entity_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) async fn read_meta(
    conn: &mut SqliteConnection,
    key: &str,
) -> Result<Option<String>, AppError> {
    Ok(
        query_scalar::<_, String>("SELECT value FROM sync_meta WHERE key = ?")
            .bind(key)
            .fetch_optional(&mut *conn)
            .await?,
    )
}

pub(crate) async fn write_meta(
    conn: &mut SqliteConnection,
    key: &str,
    value: &str,
) -> Result<(), AppError> {
    query(
        "INSERT INTO sync_meta (key, value) VALUES (?, ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(key)
    .bind(value)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn read_last_hlc(conn: &mut SqliteConnection) -> Result<Option<Hlc>, AppError> {
    let Some(text) = read_meta(conn, LAST_HLC_KEY).await? else {
        return Ok(None);
    };
    match text.parse() {
        Ok(hlc) => Ok(Some(hlc)),
        Err(error) => {
            tracing::warn!(%error, "stored last_hlc is invalid; starting a new clock");
            Ok(None)
        }
    }
}

/// Local wall clock adjusted by the measured server offset.
pub(crate) fn corrected_now_ms(clock_offset_ms: i64) -> u64 {
    lease::now_ms().saturating_add_signed(clock_offset_ms)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sqlx::{query::query, query_scalar::query_scalar};

    use super::*;
    use crate::{modules::sync::triggers, platform::tenant::LOCAL_TENANT_ID, test_support::state};

    fn tenant() -> String {
        LOCAL_TENANT_ID.to_string()
    }

    fn now() -> &'static str {
        "2026-12-11T00:00:00Z"
    }

    async fn seed(state: &crate::AppState) {
        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
               VALUES ('label-1', ?, 'bug', '#123456', ?)",
        )
        .bind(tenant())
        .bind(now())
        .execute(&state.pool)
        .await
        .expect("label");
        query(
            "INSERT INTO issue (id, tenant_id, number, title, status, position, project_id, created_at, updated_at) \
             VALUES ('issue-1', ?, 1, 'Card', 'backlog', 1024, ?, ?, ?)",
        )
        .bind(tenant())
        .bind(format!("default-{LOCAL_TENANT_ID}"))
        .bind(now())
        .bind(now())
        .execute(&state.pool)
        .await
        .expect("issue");
        query("INSERT INTO issue_label (tenant_id, issue_id, label_id) VALUES (?, 'issue-1', 'label-1')")
            .bind(tenant())
            .execute(&state.pool)
            .await
            .expect("link");
        query(
            "INSERT INTO issue_comment (id, tenant_id, issue_id, author_type, body, created_at, updated_at) \
             VALUES ('comment-1', ?, 'issue-1', 'user', 'hi', ?, ?)",
        )
        .bind(tenant())
        .bind(now())
        .bind(now())
        .execute(&state.pool)
        .await
        .expect("comment");
        query(
            "INSERT INTO issue_activity (id, tenant_id, issue_id, kind, payload, created_at) \
             VALUES ('activity-1', ?, 'issue-1', 'created', '{}', ?)",
        )
        .bind(tenant())
        .bind(now())
        .execute(&state.pool)
        .await
        .expect("activity");
    }

    async fn insert_dirty(
        state: &crate::AppState,
        entity_type: &str,
        entity_id: &str,
        fields: &str,
    ) {
        query(
            "INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms) VALUES (?, ?, ?, 1)",
        )
        .bind(entity_type)
        .bind(entity_id)
        .bind(fields)
        .execute(&state.pool)
        .await
        .expect("dirty");
    }

    #[tokio::test]
    async fn captures_upserts_in_dependency_order() {
        let (_temp_dir, state) = state().await;
        seed(&state).await;
        let mut conn = state.pool.acquire().await.expect("connection");
        let revision_before: i64 = query_scalar("SELECT revision FROM board_revision WHERE id = 1")
            .fetch_one(&mut *conn)
            .await
            .expect("revision");

        // Insert in reverse dependency order to prove capture sorts them.
        let project_id = format!("default-{LOCAL_TENANT_ID}");
        for (entity_type, entity_id) in [
            ("activity", "activity-1"),
            ("comment", "comment-1"),
            ("issue", "issue-1"),
            ("label", "label-1"),
            ("project", project_id.as_str()),
        ] {
            insert_dirty(&state, entity_type, entity_id, "[\"*\"]").await;
        }

        let device_id = Uuid::now_v7();
        let captured = capture_in_tx(&mut conn, device_id).await.expect("capture");
        assert_eq!(captured, 5);

        let rows =
            query("SELECT entity_type, op, payload, field_hlcs, hlc FROM sync_outbox ORDER BY seq")
                .fetch_all(&mut *conn)
                .await
                .expect("outbox");
        let types: Vec<String> = rows.iter().map(|row| row.get("entity_type")).collect();
        assert_eq!(types, ["project", "label", "issue", "comment", "activity"]);
        let mut previous_hlc = String::new();
        for row in &rows {
            assert_eq!(row.get::<String, _>("op"), "upsert");
            let payload: String = row.get("payload");
            let document: Value = serde_json::from_str(&payload).expect("payload json");
            let entity_type =
                parse_entity_type(&row.get::<String, _>("entity_type")).expect("type");
            assert_eq!(
                document["id"],
                json!(match entity_type {
                    EntityType::Project => format!("default-{LOCAL_TENANT_ID}"),
                    EntityType::Label => "label-1".to_owned(),
                    EntityType::Issue => "issue-1".to_owned(),
                    EntityType::Comment => "comment-1".to_owned(),
                    EntityType::Activity => "activity-1".to_owned(),
                })
            );
            let field_hlcs: BTreeMap<String, Hlc> =
                serde_json::from_str(&row.get::<String, _>("field_hlcs")).expect("field hlcs");
            assert!(!field_hlcs.is_empty());
            for (field, hlc) in &field_hlcs {
                assert_eq!(hlc.node, device_id, "{field}");
                assert_eq!(&row.get::<String, _>("hlc"), &hlc.to_string());
            }
            let hlc: String = row.get("hlc");
            assert!(hlc > previous_hlc, "HLCs must be strictly increasing");
            previous_hlc = hlc;
        }

        let dirty: i64 = query_scalar("SELECT COUNT(*) FROM sync_dirty")
            .fetch_one(&mut *conn)
            .await
            .expect("dirty");
        assert_eq!(dirty, 0);
        let states: i64 = query_scalar("SELECT COUNT(*) FROM sync_entity_state")
            .fetch_one(&mut *conn)
            .await
            .expect("states");
        assert_eq!(states, 5);
        let revision_after: i64 = query_scalar("SELECT revision FROM board_revision WHERE id = 1")
            .fetch_one(&mut *conn)
            .await
            .expect("revision");
        assert_eq!(revision_before, revision_after);
        assert!(
            read_meta(&mut conn, LAST_HLC_KEY)
                .await
                .expect("meta")
                .is_some()
        );
        assert!(
            read_meta(&mut conn, LAST_CAPTURE_KEY)
                .await
                .expect("meta")
                .is_some()
        );
    }

    #[tokio::test]
    async fn delete_sentinel_creates_a_delete_change() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");
        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
               VALUES ('label-1', ?, 'bug', '#123456', ?)",
        )
        .bind(tenant())
        .bind(now())
        .execute(&mut *conn)
        .await
        .expect("label");
        query("DELETE FROM label WHERE id = 'label-1'")
            .execute(&mut *conn)
            .await
            .expect("delete");
        insert_dirty(&state, "label", "label-1", "[\"__deleted__\"]").await;

        assert_eq!(
            capture_in_tx(&mut conn, Uuid::now_v7())
                .await
                .expect("capture"),
            1
        );
        let row = query("SELECT op, payload, field_hlcs FROM sync_outbox")
            .fetch_one(&mut *conn)
            .await
            .expect("outbox");
        assert_eq!(row.get::<String, _>("op"), "delete");
        assert_eq!(row.get::<Option<String>, _>("payload"), None);
        assert_eq!(row.get::<String, _>("field_hlcs"), "{}");
        let deleted: i64 =
            query_scalar("SELECT deleted FROM sync_entity_state WHERE entity_id = 'label-1'")
                .fetch_one(&mut *conn)
                .await
                .expect("state");
        assert_eq!(deleted, 1);
    }

    #[tokio::test]
    async fn sentinel_on_a_recreated_row_becomes_a_full_upsert() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");
        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
               VALUES ('label-1', ?, 'bug', '#123456', ?)",
        )
        .bind(tenant())
        .bind(now())
        .execute(&mut *conn)
        .await
        .expect("label");
        insert_dirty(&state, "label", "label-1", "[\"__deleted__\"]").await;

        assert_eq!(
            capture_in_tx(&mut conn, Uuid::now_v7())
                .await
                .expect("capture"),
            1
        );
        let row = query("SELECT op, payload FROM sync_outbox")
            .fetch_one(&mut *conn)
            .await
            .expect("outbox");
        assert_eq!(row.get::<String, _>("op"), "upsert");
        let payload: Value =
            serde_json::from_str(&row.get::<String, _>("payload")).expect("payload");
        assert_eq!(payload["id"], "label-1");
    }

    #[tokio::test]
    async fn changed_fields_limit_the_field_hlcs() {
        let (_temp_dir, state) = state().await;
        seed(&state).await;
        insert_dirty(&state, "issue", "issue-1", "[\"title\"]").await;
        let mut conn = state.pool.acquire().await.expect("connection");

        assert_eq!(
            capture_in_tx(&mut conn, Uuid::now_v7())
                .await
                .expect("capture"),
            1
        );
        let text: String = query_scalar("SELECT field_hlcs FROM sync_outbox")
            .fetch_one(&mut *conn)
            .await
            .expect("field hlcs");
        let fields: BTreeMap<String, Hlc> = serde_json::from_str(&text).expect("json");
        assert_eq!(fields.keys().collect::<Vec<_>>(), ["title"]);
    }

    #[tokio::test]
    async fn capture_rolls_back_with_the_transaction() {
        let (_temp_dir, state) = state().await;
        seed(&state).await;
        insert_dirty(&state, "label", "label-1", "[\"*\"]").await;

        let mut tx = state
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .expect("transaction");
        assert_eq!(
            capture_in_tx(&mut tx, Uuid::now_v7())
                .await
                .expect("capture"),
            1
        );
        tx.rollback().await.expect("rollback");

        let dirty: i64 = query_scalar("SELECT COUNT(*) FROM sync_dirty")
            .fetch_one(&state.pool)
            .await
            .expect("dirty");
        let outbox: i64 = query_scalar("SELECT COUNT(*) FROM sync_outbox")
            .fetch_one(&state.pool)
            .await
            .expect("outbox");
        assert_eq!(dirty, 1, "dirty must survive a rolled-back capture");
        assert_eq!(outbox, 0);

        let mut conn = state.pool.acquire().await.expect("connection");
        assert_eq!(
            capture_in_tx(&mut conn, Uuid::now_v7())
                .await
                .expect("recapture"),
            1
        );
    }

    #[tokio::test]
    async fn trigger_produced_dirty_rows_capture_correctly() {
        let (_temp_dir, state) = state().await;
        seed(&state).await;
        let mut conn = state.pool.acquire().await.expect("connection");
        triggers::install(&mut conn).await.expect("install");
        query("DELETE FROM sync_dirty")
            .execute(&mut *conn)
            .await
            .expect("clear");

        query("UPDATE issue SET status = 'in_progress', position = 2048 WHERE id = 'issue-1'")
            .execute(&mut *conn)
            .await
            .expect("move");
        query("UPDATE issue_comment SET body = 'edited' WHERE id = 'comment-1'")
            .execute(&mut *conn)
            .await
            .expect("comment edit");

        assert_eq!(
            capture_in_tx(&mut conn, Uuid::now_v7())
                .await
                .expect("capture"),
            2
        );
        let rows = query("SELECT entity_type, payload FROM sync_outbox ORDER BY seq")
            .fetch_all(&mut *conn)
            .await
            .expect("outbox");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get::<String, _>("entity_type"), "issue");
        let issue: Value =
            serde_json::from_str(&rows[0].get::<String, _>("payload")).expect("payload");
        assert_eq!(issue["status"], "in_progress");
        assert_eq!(issue["position"], 2048.0);
        assert_eq!(rows[1].get::<String, _>("entity_type"), "comment");
    }

    #[tokio::test]
    async fn disabled_service_does_not_capture() {
        let (_temp_dir, state) = state().await;
        seed(&state).await;
        insert_dirty(&state, "label", "label-1", "[\"*\"]").await;

        assert_eq!(capture_dirty(&state).await.expect("capture"), 0);
        let dirty: i64 = query_scalar("SELECT COUNT(*) FROM sync_dirty")
            .fetch_one(&state.pool)
            .await
            .expect("dirty");
        assert_eq!(dirty, 1);
    }
}
