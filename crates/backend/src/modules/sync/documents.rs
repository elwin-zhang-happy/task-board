//! Entity rows ⇄ sync JSON documents (docs/sync.md §4 and §5.4).
//!
//! Capture builds documents from the current business row; applying a merged
//! document writes it back. Every remote apply runs with `sync_guard.applying`
//! set so business triggers do not record the remote write as a local change.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use sqlx::{query::query, query_scalar::query_scalar, row::Row};
use sqlx_sqlite::SqliteConnection;
use uuid::Uuid;

use lighthouse_task_board_sync_core::{entity, hlc::Hlc, merge::EntityState, protocol::EntityType};

use crate::{
    modules::{projects::service::ensure_default_project, sync::lease},
    platform::{error::AppError, tenant::TenantId},
};

/// Returns whether the business row for an entity still exists.
pub async fn entity_exists(
    conn: &mut SqliteConnection,
    entity_type: EntityType,
    entity_id: &str,
) -> Result<bool, AppError> {
    let table = table_name(entity_type);
    let found = query_scalar::<_, i64>(&format!("SELECT 1 FROM {table} WHERE id = ? LIMIT 1"))
        .bind(entity_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(found.is_some())
}

/// Builds the sync document for one entity, or `None` when the row is gone.
///
/// Only protocol fields are included. `metadata` and `payload` stay JSON
/// strings, matching the frozen protocol.
pub async fn document_for(
    conn: &mut SqliteConnection,
    entity_type: EntityType,
    entity_id: &str,
) -> Result<Option<Value>, AppError> {
    match entity_type {
        EntityType::Project => project_document(conn, entity_id).await,
        EntityType::Label => label_document(conn, entity_id).await,
        EntityType::Issue => issue_document(conn, entity_id).await,
        EntityType::Comment => comment_document(conn, entity_id).await,
        EntityType::Activity => activity_document(conn, entity_id).await,
    }
}

async fn project_document(
    conn: &mut SqliteConnection,
    entity_id: &str,
) -> Result<Option<Value>, AppError> {
    let row = query("SELECT name, color, created_at FROM project WHERE id = ?")
        .bind(entity_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(row.map(|row| {
        json!({
            "id": entity_id,
            "name": row.get::<String, _>("name"),
            "color": row.get::<String, _>("color"),
            "created_at": row.get::<String, _>("created_at"),
        })
    }))
}

async fn label_document(
    conn: &mut SqliteConnection,
    entity_id: &str,
) -> Result<Option<Value>, AppError> {
    let row = query("SELECT name, color, created_at FROM label WHERE id = ?")
        .bind(entity_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(row.map(|row| {
        json!({
            "id": entity_id,
            "name": row.get::<String, _>("name"),
            "color": row.get::<String, _>("color"),
            "created_at": row.get::<String, _>("created_at"),
        })
    }))
}

async fn issue_document(
    conn: &mut SqliteConnection,
    entity_id: &str,
) -> Result<Option<Value>, AppError> {
    let row = query(
        "SELECT number, title, description, status, priority, due_date, position, \
                parent_id, project_id, archived_at, created_at \
         FROM issue WHERE id = ?",
    )
    .bind(entity_id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let label_ids = query_scalar::<_, String>(
        "SELECT label_id FROM issue_label WHERE issue_id = ? ORDER BY label_id",
    )
    .bind(entity_id)
    .fetch_all(&mut *conn)
    .await?;

    Ok(Some(json!({
        "id": entity_id,
        "number": row.get::<i64, _>("number"),
        "title": row.get::<String, _>("title"),
        "description": row.get::<String, _>("description"),
        "status": row.get::<String, _>("status"),
        "priority": row.get::<String, _>("priority"),
        "due_date": row.get::<Option<String>, _>("due_date"),
        "position": row.get::<f64, _>("position"),
        "parent_id": row.get::<Option<String>, _>("parent_id"),
        "project_id": row.get::<String, _>("project_id"),
        "archived_at": row.get::<Option<String>, _>("archived_at"),
        "label_ids": label_ids,
        "created_at": row.get::<String, _>("created_at"),
    })))
}

async fn comment_document(
    conn: &mut SqliteConnection,
    entity_id: &str,
) -> Result<Option<Value>, AppError> {
    let row = query(
        "SELECT issue_id, parent_id, author_type, author_name, body, metadata, created_at \
         FROM issue_comment WHERE id = ?",
    )
    .bind(entity_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(|row| {
        json!({
            "id": entity_id,
            "issue_id": row.get::<String, _>("issue_id"),
            "parent_id": row.get::<Option<String>, _>("parent_id"),
            "author_type": row.get::<String, _>("author_type"),
            "author_name": row.get::<Option<String>, _>("author_name"),
            "body": row.get::<String, _>("body"),
            "metadata": row.get::<Option<String>, _>("metadata"),
            "created_at": row.get::<String, _>("created_at"),
        })
    }))
}

async fn activity_document(
    conn: &mut SqliteConnection,
    entity_id: &str,
) -> Result<Option<Value>, AppError> {
    let row = query("SELECT issue_id, kind, payload, created_at FROM issue_activity WHERE id = ?")
        .bind(entity_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(row.map(|row| {
        json!({
            "id": entity_id,
            "issue_id": row.get::<String, _>("issue_id"),
            "kind": row.get::<String, _>("kind"),
            "payload": row.get::<String, _>("payload"),
            "created_at": row.get::<String, _>("created_at"),
        })
    }))
}

/// Side effects of applying one document that the caller may need to record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyEffects {
    /// New name assigned because the incoming project/label name collided.
    pub renamed_to: Option<String>,
}

/// Writes a merged document back to the business tables.
///
/// The document must already be validated and merged by the caller. Local-only
/// columns (`is_default`, `revision`, `tenant_id`, `updated_at`) are preserved
/// on updates; issues bump `revision` so the local optimistic-concurrency API
/// sees the change.
pub async fn apply_upsert(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    entity_type: EntityType,
    document: &Value,
    now: &str,
) -> Result<ApplyEffects, AppError> {
    set_applying(conn, true).await?;
    let result = apply_upsert_unchecked(conn, tenant, entity_type, document, now).await;
    let reset = set_applying(conn, false).await;
    match (result, reset) {
        (Err(error), _) | (Ok(_), Err(error)) => Err(error),
        (Ok(effects), Ok(())) => Ok(effects),
    }
}

/// [`apply_upsert`] without toggling the guard.
///
/// The page/apply path sets `sync_guard.applying = 1` once for the whole
/// transaction, so per-entity calls must not clear it.
pub async fn apply_upsert_unchecked(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    entity_type: EntityType,
    document: &Value,
    now: &str,
) -> Result<ApplyEffects, AppError> {
    entity::validate_document(entity_type, document)
        .map_err(|error| internal(format!("invalid sync document: {error}")))?;
    let entity_id = string_field(document, "id")?.to_owned();

    match entity_type {
        EntityType::Project => apply_project(conn, tenant, &entity_id, document).await,
        EntityType::Label => apply_label(conn, tenant, &entity_id, document).await,
        EntityType::Issue => {
            apply_issue(conn, tenant, &entity_id, document, now).await?;
            Ok(ApplyEffects::default())
        }
        EntityType::Comment => {
            apply_comment(conn, &entity_id, document, now).await?;
            Ok(ApplyEffects::default())
        }
        EntityType::Activity => {
            apply_activity(conn, &entity_id, document).await?;
            Ok(ApplyEffects::default())
        }
    }
}

/// [`apply_delete`] without toggling the guard.
pub async fn apply_delete_unchecked(
    conn: &mut SqliteConnection,
    entity_type: EntityType,
    entity_id: &str,
    now: &str,
) -> Result<(), AppError> {
    match entity_type {
        EntityType::Project => delete_project(conn, entity_id, now).await,
        EntityType::Label => delete_label(conn, entity_id).await,
        EntityType::Comment => delete_comment(conn, entity_id).await,
        EntityType::Issue | EntityType::Activity => Err(internal(format!(
            "{entity_type} does not support sync deletes"
        ))),
    }
}

/// Applies a delete with trigger suppression.
pub async fn apply_delete(
    conn: &mut SqliteConnection,
    entity_type: EntityType,
    entity_id: &str,
    now: &str,
) -> Result<(), AppError> {
    set_applying(conn, true).await?;
    let result = apply_delete_unchecked(conn, entity_type, entity_id, now).await;
    let reset = set_applying(conn, false).await;
    result.and(reset)
}

/// Per-entity winners stored locally in `sync_entity_state`.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredState {
    /// Winning HLC for every field that has been merged.
    pub field_hlcs: BTreeMap<String, Hlc>,
    /// Greatest HLC observed for this entity.
    pub updated_hlc: Hlc,
    /// Tombstone flag; a deleted entity never accepts another upsert.
    pub deleted: bool,
}

/// Reads the stored merge state, treating malformed rows as absent.
pub async fn read_state(
    conn: &mut SqliteConnection,
    entity_type: EntityType,
    entity_id: &str,
) -> Result<Option<StoredState>, AppError> {
    let row = query(
        "SELECT field_hlcs, updated_hlc, deleted FROM sync_entity_state \
         WHERE entity_type = ? AND entity_id = ?",
    )
    .bind(entity_type.as_str())
    .bind(entity_id)
    .fetch_optional(&mut *conn)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };
    let fields_text: String = row.get("field_hlcs");
    let field_hlcs = serde_json::from_str(&fields_text).unwrap_or_default();
    let updated_text: String = row.get("updated_hlc");
    let Ok(updated_hlc) = updated_text.parse() else {
        tracing::warn!(
            entity_type = %entity_type,
            entity_id,
            "stored sync state has an invalid updated_hlc; ignoring it"
        );
        return Ok(None);
    };
    Ok(Some(StoredState {
        field_hlcs,
        updated_hlc,
        deleted: row.get::<i64, _>("deleted") == 1,
    }))
}

/// Writes the merge state produced by `sync-core`.
pub async fn write_state(
    conn: &mut SqliteConnection,
    entity_type: EntityType,
    entity_id: &str,
    state: &EntityState,
    now: &str,
) -> Result<(), AppError> {
    let field_hlcs = serde_json::to_string(&state.field_hlcs)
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
    .bind(entity_type.as_str())
    .bind(entity_id)
    .bind(field_hlcs)
    .bind(state.updated_hlc.to_string())
    .bind(i64::from(state.deleted))
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Sets the database-wide apply guard.
pub(crate) async fn set_applying(
    conn: &mut SqliteConnection,
    applying: bool,
) -> Result<(), AppError> {
    query("UPDATE sync_guard SET applying = ? WHERE id = 1")
        .bind(i64::from(applying))
        .execute(&mut *conn)
        .await?;
    Ok(())
}

async fn apply_project(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    entity_id: &str,
    document: &Value,
) -> Result<ApplyEffects, AppError> {
    let name = string_field(document, "name")?;
    let color = string_field(document, "color")?;
    let created_at = string_field(document, "created_at")?;
    let unique = unique_name(conn, "project", tenant, name, entity_id).await?;
    let renamed_to = (unique != name).then(|| unique.clone());
    let name = unique;

    if row_exists(conn, "project", entity_id).await? {
        query("UPDATE project SET name = ?, color = ? WHERE id = ? AND tenant_id = ?")
            .bind(name)
            .bind(color)
            .bind(entity_id)
            .bind(tenant.to_string())
            .execute(&mut *conn)
            .await?;
    } else {
        query(
            "INSERT INTO project (id, tenant_id, name, color, is_default, created_at) \
             VALUES (?, ?, ?, ?, 0, ?)",
        )
        .bind(entity_id)
        .bind(tenant.to_string())
        .bind(name)
        .bind(color)
        .bind(created_at)
        .execute(&mut *conn)
        .await?;
    }
    Ok(ApplyEffects { renamed_to })
}

async fn apply_label(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    entity_id: &str,
    document: &Value,
) -> Result<ApplyEffects, AppError> {
    let name = string_field(document, "name")?;
    let color = string_field(document, "color")?;
    let created_at = string_field(document, "created_at")?;
    let unique = unique_name(conn, "label", tenant, name, entity_id).await?;
    let renamed_to = (unique != name).then(|| unique.clone());
    let name = unique;

    if row_exists(conn, "label", entity_id).await? {
        query("UPDATE label SET name = ?, color = ? WHERE id = ? AND tenant_id = ?")
            .bind(name)
            .bind(color)
            .bind(entity_id)
            .bind(tenant.to_string())
            .execute(&mut *conn)
            .await?;
    } else {
        query("INSERT INTO label (id, tenant_id, name, color, created_at) VALUES (?, ?, ?, ?, ?)")
            .bind(entity_id)
            .bind(tenant.to_string())
            .bind(name)
            .bind(color)
            .bind(created_at)
            .execute(&mut *conn)
            .await?;
    }
    Ok(ApplyEffects { renamed_to })
}

async fn apply_issue(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    entity_id: &str,
    document: &Value,
    now: &str,
) -> Result<(), AppError> {
    let number = i64::try_from(unsigned_field(document, "number")?)
        .map_err(|_| internal("issue number does not fit in SQLite".to_owned()))?;
    let title = string_field(document, "title")?;
    let description = string_field(document, "description")?;
    let status = string_field(document, "status")?;
    let priority = string_field(document, "priority")?;
    let due_date = optional_string_field(document, "due_date");
    let position = number_field(document, "position")?;
    let parent_id = optional_string_field(document, "parent_id");
    let project_id = string_field(document, "project_id")?;
    let archived_at = optional_string_field(document, "archived_at");
    let label_ids = string_array_field(document, "label_ids")?;
    let created_at = string_field(document, "created_at")?;

    let project_id = if project_exists(conn, tenant, project_id).await? {
        project_id.to_owned()
    } else {
        ensure_default_project(conn, tenant).await?
    };
    let parent_id = match parent_id {
        Some(parent) if parent == entity_id || !issue_exists(conn, tenant, &parent).await? => None,
        parent => parent,
    };
    let label_ids = existing_label_ids(conn, tenant, &label_ids).await?;

    if issue_exists(conn, tenant, entity_id).await? {
        query(
            "UPDATE issue SET number = ?, title = ?, description = ?, status = ?, priority = ?, \
                    due_date = ?, position = ?, parent_id = ?, project_id = ?, archived_at = ?, \
                    revision = revision + 1, updated_at = ? \
             WHERE id = ? AND tenant_id = ?",
        )
        .bind(number)
        .bind(title)
        .bind(description)
        .bind(status)
        .bind(priority)
        .bind(due_date)
        .bind(position)
        .bind(parent_id)
        .bind(project_id)
        .bind(archived_at)
        .bind(now)
        .bind(entity_id)
        .bind(tenant.to_string())
        .execute(&mut *conn)
        .await?;
    } else {
        query(
            "INSERT INTO issue \
             (id, tenant_id, number, title, description, status, priority, due_date, position, \
              parent_id, project_id, revision, archived_at, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?)",
        )
        .bind(entity_id)
        .bind(tenant.to_string())
        .bind(number)
        .bind(title)
        .bind(description)
        .bind(status)
        .bind(priority)
        .bind(due_date)
        .bind(position)
        .bind(parent_id)
        .bind(project_id)
        .bind(archived_at)
        .bind(created_at)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    }

    query("DELETE FROM issue_label WHERE issue_id = ?")
        .bind(entity_id)
        .execute(&mut *conn)
        .await?;
    for label_id in label_ids {
        query("INSERT INTO issue_label (tenant_id, issue_id, label_id) VALUES (?, ?, ?)")
            .bind(tenant.to_string())
            .bind(entity_id)
            .bind(label_id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

async fn apply_comment(
    conn: &mut SqliteConnection,
    entity_id: &str,
    document: &Value,
    now: &str,
) -> Result<(), AppError> {
    let issue_id = string_field(document, "issue_id")?;
    let issue_tenant = query_scalar::<_, String>("SELECT tenant_id FROM issue WHERE id = ?")
        .bind(issue_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| AppError::Conflict {
            code: "sync_missing_issue",
            message: "comment references an unknown issue",
        })?;
    let parent_id = match optional_string_field(document, "parent_id") {
        Some(parent) if parent == entity_id => None,
        Some(parent) if !comment_in_issue(conn, &parent, issue_id).await? => None,
        parent => parent,
    };
    let author_type = string_field(document, "author_type")?;
    let author_name = optional_string_field(document, "author_name");
    let body = string_field(document, "body")?;
    let metadata = optional_string_field(document, "metadata");
    let created_at = string_field(document, "created_at")?;

    if row_exists(conn, "issue_comment", entity_id).await? {
        query(
            "UPDATE issue_comment SET issue_id = ?, parent_id = ?, author_type = ?, \
                    author_name = ?, body = ?, metadata = ?, updated_at = ? \
             WHERE id = ?",
        )
        .bind(issue_id)
        .bind(parent_id)
        .bind(author_type)
        .bind(author_name)
        .bind(body)
        .bind(metadata)
        .bind(now)
        .bind(entity_id)
        .execute(&mut *conn)
        .await?;
    } else {
        query(
            "INSERT INTO issue_comment \
             (id, tenant_id, issue_id, parent_id, author_type, author_name, body, metadata, \
              created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(entity_id)
        .bind(issue_tenant)
        .bind(issue_id)
        .bind(parent_id)
        .bind(author_type)
        .bind(author_name)
        .bind(body)
        .bind(metadata)
        .bind(created_at)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn apply_activity(
    conn: &mut SqliteConnection,
    entity_id: &str,
    document: &Value,
) -> Result<(), AppError> {
    let issue_id = string_field(document, "issue_id")?;
    let issue_tenant = query_scalar::<_, String>("SELECT tenant_id FROM issue WHERE id = ?")
        .bind(issue_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| AppError::Conflict {
            code: "sync_missing_issue",
            message: "activity references an unknown issue",
        })?;
    let kind = string_field(document, "kind")?;
    let payload = string_field(document, "payload")?;
    let created_at = string_field(document, "created_at")?;

    if row_exists(conn, "issue_activity", entity_id).await? {
        query("UPDATE issue_activity SET issue_id = ?, kind = ?, payload = ? WHERE id = ?")
            .bind(issue_id)
            .bind(kind)
            .bind(payload)
            .bind(entity_id)
            .execute(&mut *conn)
            .await?;
    } else {
        query(
            "INSERT INTO issue_activity (id, tenant_id, issue_id, kind, payload, created_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(entity_id)
        .bind(issue_tenant)
        .bind(issue_id)
        .bind(kind)
        .bind(payload)
        .bind(created_at)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn delete_project(
    conn: &mut SqliteConnection,
    entity_id: &str,
    now: &str,
) -> Result<(), AppError> {
    let Some(tenant_text) =
        query_scalar::<_, String>("SELECT tenant_id FROM project WHERE id = ? LIMIT 1")
            .bind(entity_id)
            .fetch_optional(&mut *conn)
            .await?
    else {
        return Ok(());
    };
    let tenant = tenant_text
        .parse::<TenantId>()
        .map_err(|error| internal(format!("project tenant is not a UUID: {error}")))?;

    let issue_ids =
        query_scalar::<_, String>("SELECT id FROM issue WHERE tenant_id = ? AND project_id = ?")
            .bind(tenant.to_string())
            .bind(entity_id)
            .fetch_all(&mut *conn)
            .await?;
    let default_id = query_scalar::<_, String>(
        "SELECT id FROM project WHERE tenant_id = ? AND is_default = 1 LIMIT 1",
    )
    .bind(tenant.to_string())
    .fetch_optional(&mut *conn)
    .await?;

    // `issue.project_id` has a foreign key, so cards must move before the
    // project row can be deleted.
    let replacement = if default_id.as_deref().is_some_and(|id| id != entity_id) {
        default_id.expect("default project checked above")
    } else {
        // The deleted project is the default (or there is no default): demote
        // it first, then promote another project or create a local default.
        query("UPDATE project SET is_default = 0 WHERE tenant_id = ? AND is_default = 1")
            .bind(tenant.to_string())
            .execute(&mut *conn)
            .await?;
        let other = query_scalar::<_, String>(
            "SELECT id FROM project WHERE tenant_id = ? AND id <> ? \
             ORDER BY created_at ASC, id ASC LIMIT 1",
        )
        .bind(tenant.to_string())
        .bind(entity_id)
        .fetch_optional(&mut *conn)
        .await?;
        match other {
            Some(id) => {
                query("UPDATE project SET is_default = 1 WHERE id = ?")
                    .bind(&id)
                    .execute(&mut *conn)
                    .await?;
                id
            }
            None => {
                // The last project is going away; create a local default so
                // cards always have a destination. It is local-only until it
                // is pushed, so record it explicitly.
                let id = Uuid::now_v7().to_string();
                query(
                    "INSERT INTO project (id, tenant_id, name, color, is_default, created_at) \
                     VALUES (?, ?, '默认项目', '#64748b', 1, ?)",
                )
                .bind(&id)
                .bind(tenant.to_string())
                .bind(now)
                .execute(&mut *conn)
                .await?;
                mark_dirty(conn, "project", &id, "[\"*\"]").await?;
                id
            }
        }
    };

    for issue_id in &issue_ids {
        query(
            "UPDATE issue SET project_id = ?, revision = revision + 1, updated_at = ? WHERE id = ?",
        )
        .bind(&replacement)
        .bind(now)
        .bind(issue_id)
        .execute(&mut *conn)
        .await?;
        // The reassignment is local and must reach other devices even though
        // triggers are suppressed for this apply transaction.
        mark_dirty(conn, "issue", issue_id, "[\"project_id\"]").await?;
    }

    query("DELETE FROM project WHERE id = ? AND tenant_id = ?")
        .bind(entity_id)
        .bind(tenant.to_string())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

async fn delete_label(conn: &mut SqliteConnection, entity_id: &str) -> Result<(), AppError> {
    let Some(tenant_text) =
        query_scalar::<_, String>("SELECT tenant_id FROM label WHERE id = ? LIMIT 1")
            .bind(entity_id)
            .fetch_optional(&mut *conn)
            .await?
    else {
        return Ok(());
    };
    query("DELETE FROM issue_label WHERE label_id = ? AND tenant_id = ?")
        .bind(entity_id)
        .bind(&tenant_text)
        .execute(&mut *conn)
        .await?;
    query("DELETE FROM label WHERE id = ? AND tenant_id = ?")
        .bind(entity_id)
        .bind(&tenant_text)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

async fn delete_comment(conn: &mut SqliteConnection, entity_id: &str) -> Result<(), AppError> {
    if !row_exists(conn, "issue_comment", entity_id).await? {
        return Ok(());
    }

    let descendants = query_scalar::<_, String>(
        "WITH RECURSIVE descendants(id) AS ( \
             SELECT id FROM issue_comment WHERE parent_id = ?1 \
             UNION \
             SELECT child.id FROM issue_comment AS child \
             JOIN descendants ON child.parent_id = descendants.id \
         ) SELECT id FROM descendants",
    )
    .bind(entity_id)
    .fetch_all(&mut *conn)
    .await?;

    // Delete leaves first so the parent foreign key never blocks. Replies are
    // one level deep in practice; the loop also tolerates deeper trees.
    let mut pending = descendants;
    while !pending.is_empty() {
        let mut still_pending = Vec::new();
        let mut deleted_any = false;
        for id in pending {
            if has_comment_child(conn, &id).await? {
                still_pending.push(id);
                continue;
            }
            query("DELETE FROM issue_comment WHERE id = ?")
                .bind(&id)
                .execute(&mut *conn)
                .await?;
            // Concurrent replies were not part of the origin's delete change,
            // so record their deletion as a local change.
            mark_dirty(conn, "comment", &id, "[\"__deleted__\"]").await?;
            deleted_any = true;
        }
        if !deleted_any {
            tracing::warn!(
                comment_id = entity_id,
                remaining = still_pending.len(),
                "comment delete cycle detected; leaving descendants in place"
            );
            break;
        }
        pending = still_pending;
    }

    query("DELETE FROM issue_comment WHERE id = ?")
        .bind(entity_id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

async fn has_comment_child(conn: &mut SqliteConnection, entity_id: &str) -> Result<bool, AppError> {
    let found = query_scalar::<_, i64>("SELECT 1 FROM issue_comment WHERE parent_id = ? LIMIT 1")
        .bind(entity_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(found.is_some())
}

async fn unique_name(
    conn: &mut SqliteConnection,
    table: &str,
    tenant: TenantId,
    name: &str,
    entity_id: &str,
) -> Result<String, AppError> {
    let taken = query_scalar::<_, i64>(&format!(
        "SELECT 1 FROM {table} WHERE tenant_id = ? AND name = ? AND id <> ? LIMIT 1"
    ))
    .bind(tenant.to_string())
    .bind(name)
    .bind(entity_id)
    .fetch_optional(&mut *conn)
    .await?;
    if taken.is_none() {
        return Ok(name.to_owned());
    }
    let suffix: String = entity_id.chars().take(8).collect();
    let suffix = format!(" ({suffix})");
    let max_chars = match table {
        "label" => entity::MAX_LABEL_NAME_CHARS,
        _ => entity::MAX_PROJECT_NAME_CHARS,
    };
    let available = max_chars.saturating_sub(suffix.chars().count());
    let base: String = name.trim().chars().take(available).collect();
    Ok(format!("{base}{suffix}"))
}

async fn row_exists(
    conn: &mut SqliteConnection,
    table: &str,
    entity_id: &str,
) -> Result<bool, AppError> {
    let found = query_scalar::<_, i64>(&format!("SELECT 1 FROM {table} WHERE id = ? LIMIT 1"))
        .bind(entity_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(found.is_some())
}

async fn project_exists(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    entity_id: &str,
) -> Result<bool, AppError> {
    let found =
        query_scalar::<_, i64>("SELECT 1 FROM project WHERE tenant_id = ? AND id = ? LIMIT 1")
            .bind(tenant.to_string())
            .bind(entity_id)
            .fetch_optional(&mut *conn)
            .await?;
    Ok(found.is_some())
}

async fn issue_exists(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    entity_id: &str,
) -> Result<bool, AppError> {
    let found =
        query_scalar::<_, i64>("SELECT 1 FROM issue WHERE tenant_id = ? AND id = ? LIMIT 1")
            .bind(tenant.to_string())
            .bind(entity_id)
            .fetch_optional(&mut *conn)
            .await?;
    Ok(found.is_some())
}

async fn comment_in_issue(
    conn: &mut SqliteConnection,
    comment_id: &str,
    issue_id: &str,
) -> Result<bool, AppError> {
    let found =
        query_scalar::<_, i64>("SELECT 1 FROM issue_comment WHERE id = ? AND issue_id = ? LIMIT 1")
            .bind(comment_id)
            .bind(issue_id)
            .fetch_optional(&mut *conn)
            .await?;
    Ok(found.is_some())
}

async fn existing_label_ids(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    ids: &[String],
) -> Result<Vec<String>, AppError> {
    let mut existing = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        if !seen.insert(id.as_str()) {
            // Old or malformed sync data may contain duplicate ids; the
            // issue_label primary key would abort the whole apply page.
            continue;
        }
        let found =
            query_scalar::<_, i64>("SELECT 1 FROM label WHERE tenant_id = ? AND id = ? LIMIT 1")
                .bind(tenant.to_string())
                .bind(id)
                .fetch_optional(&mut *conn)
                .await?;
        if found.is_some() {
            existing.push(id.clone());
        }
    }
    Ok(existing)
}

pub(crate) async fn mark_dirty(
    conn: &mut SqliteConnection,
    entity_type: &str,
    entity_id: &str,
    fields: &str,
) -> Result<(), AppError> {
    query(
        "INSERT INTO sync_dirty (entity_type, entity_id, fields, dirty_at_ms) \
         VALUES (?, ?, ?, ?) \
         ON CONFLICT(entity_type, entity_id) DO UPDATE SET \
             fields = CASE \
                 WHEN instr(sync_dirty.fields, '\"__deleted__\"') > 0 \
                     OR instr(excluded.fields, '\"__deleted__\"') > 0 THEN '[\"__deleted__\"]' \
                 WHEN sync_dirty.fields = '[\"*\"]' OR excluded.fields = '[\"*\"]' THEN '[\"*\"]' \
                 ELSE (SELECT json_group_array(value) FROM ( \
                     SELECT value FROM json_each(sync_dirty.fields) \
                     UNION \
                     SELECT value FROM json_each(excluded.fields) \
                 )) \
             END, \
             dirty_at_ms = MAX(sync_dirty.dirty_at_ms, excluded.dirty_at_ms)",
    )
    .bind(entity_type)
    .bind(entity_id)
    .bind(fields)
    .bind(i64::try_from(lease::now_ms()).unwrap_or(i64::MAX))
    .execute(&mut *conn)
    .await?;
    Ok(())
}

fn table_name(entity_type: EntityType) -> &'static str {
    match entity_type {
        EntityType::Project => "project",
        EntityType::Label => "label",
        EntityType::Issue => "issue",
        EntityType::Comment => "issue_comment",
        EntityType::Activity => "issue_activity",
    }
}

fn string_field<'a>(document: &'a Value, field: &str) -> Result<&'a str, AppError> {
    document
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| internal(format!("document field `{field}` must be a string")))
}

fn optional_string_field(document: &Value, field: &str) -> Option<String> {
    document
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn unsigned_field(document: &Value, field: &str) -> Result<u64, AppError> {
    document.get(field).and_then(Value::as_u64).ok_or_else(|| {
        internal(format!(
            "document field `{field}` must be an unsigned integer"
        ))
    })
}

fn number_field(document: &Value, field: &str) -> Result<f64, AppError> {
    document
        .get(field)
        .and_then(Value::as_f64)
        .ok_or_else(|| internal(format!("document field `{field}` must be a number")))
}

fn string_array_field(document: &Value, field: &str) -> Result<Vec<String>, AppError> {
    let Some(Value::Array(items)) = document.get(field) else {
        return Err(internal(format!(
            "document field `{field}` must be an array of strings"
        )));
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| internal(format!("document field `{field}` must contain strings")))
        })
        .collect()
}

fn internal(message: String) -> AppError {
    AppError::Unexpected(anyhow::anyhow!(message))
}

/// Returns the number of protocol fields present in a document, used by tests.
#[cfg(test)]
fn sync_field_names(document: &Value) -> Vec<String> {
    document
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use sqlx::{query_as::query_as, query_scalar::query_scalar};

    use super::*;
    use crate::{modules::sync::triggers, platform::tenant::LOCAL_TENANT_ID, test_support::state};

    fn tenant() -> TenantId {
        LOCAL_TENANT_ID
    }

    fn now() -> &'static str {
        "2026-12-11T00:00:00Z"
    }

    async fn insert_label(conn: &mut SqliteConnection, id: &str, name: &str) {
        query("INSERT INTO label (id, tenant_id, name, color, created_at) VALUES (?, ?, ?, '#123456', ?)")
            .bind(id)
            .bind(tenant().to_string())
            .bind(name)
            .bind(now())
            .execute(&mut *conn)
            .await
            .expect("label");
    }

    async fn insert_issue(conn: &mut SqliteConnection, id: &str, number: i64, title: &str) {
        query(
            "INSERT INTO issue (id, tenant_id, number, title, status, position, project_id, created_at, updated_at)
             VALUES (?, ?, ?, ?, 'backlog', 1024, ?, ?, ?)",
        )
        .bind(id)
        .bind(tenant().to_string())
        .bind(number)
        .bind(title)
        .bind(format!("default-{LOCAL_TENANT_ID}"))
        .bind(now())
        .bind(now())
        .execute(&mut *conn)
        .await
        .expect("issue");
    }

    #[tokio::test]
    async fn collision_rename_fits_the_name_limit() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");
        let long = "x".repeat(entity::MAX_LABEL_NAME_CHARS);
        insert_label(&mut conn, "label-1", &long).await;
        let unique = unique_name(&mut conn, "label", tenant(), &long, "label-2")
            .await
            .expect("unique name");
        assert!(
            unique.chars().count() <= entity::MAX_LABEL_NAME_CHARS,
            "{unique} is too long"
        );
    }

    #[tokio::test]
    async fn documents_include_exactly_the_protocol_fields() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");

        insert_label(&mut conn, "label-1", "bug").await;
        insert_issue(&mut conn, "issue-1", 1, "Card").await;
        query("INSERT INTO issue_label (tenant_id, issue_id, label_id) VALUES (?, 'issue-1', 'label-1')")
            .bind(tenant().to_string())
            .execute(&mut *conn)
            .await
            .expect("link");
        query(
            "INSERT INTO issue_comment (id, tenant_id, issue_id, author_type, body, metadata, created_at, updated_at) \
             VALUES ('comment-1', ?, 'issue-1', 'user', 'hi', '{\"k\":1}', ?, ?)",
        )
        .bind(tenant().to_string())
        .bind(now())
        .bind(now())
        .execute(&mut *conn)
        .await
        .expect("comment");
        query(
            "INSERT INTO issue_activity (id, tenant_id, issue_id, kind, payload, created_at) \
             VALUES ('activity-1', ?, 'issue-1', 'created', '{\"n\":1}', ?)",
        )
        .bind(tenant().to_string())
        .bind(now())
        .execute(&mut *conn)
        .await
        .expect("activity");

        let cases = [
            (EntityType::Project, format!("default-{LOCAL_TENANT_ID}")),
            (EntityType::Label, "label-1".to_owned()),
            (EntityType::Issue, "issue-1".to_owned()),
            (EntityType::Comment, "comment-1".to_owned()),
            (EntityType::Activity, "activity-1".to_owned()),
        ];
        for (entity_type, id) in cases {
            let document = document_for(&mut conn, entity_type, &id)
                .await
                .expect("document")
                .expect("row");
            let expected: BTreeSet<String> = entity::sync_fields(entity_type)
                .iter()
                .map(|field| (*field).to_owned())
                .collect();
            let actual: BTreeSet<String> = sync_field_names(&document).into_iter().collect();
            assert_eq!(actual, expected, "{entity_type} fields");
            assert_eq!(document["id"], id);
        }

        let issue = document_for(&mut conn, EntityType::Issue, "issue-1")
            .await
            .expect("issue")
            .expect("row");
        assert_eq!(issue["label_ids"], json!(["label-1"]));
        let comment = document_for(&mut conn, EntityType::Comment, "comment-1")
            .await
            .expect("comment")
            .expect("row");
        assert_eq!(comment["metadata"], json!("{\"k\":1}"));
        let activity = document_for(&mut conn, EntityType::Activity, "activity-1")
            .await
            .expect("activity")
            .expect("row");
        assert_eq!(activity["payload"], json!("{\"n\":1}"));
    }

    #[tokio::test]
    async fn upserts_roundtrip_every_entity_type() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");

        insert_label(&mut conn, "label-1", "bug").await;
        insert_issue(&mut conn, "issue-1", 1, "Card").await;
        query("INSERT INTO issue_label (tenant_id, issue_id, label_id) VALUES (?, 'issue-1', 'label-1')")
            .bind(tenant().to_string())
            .execute(&mut *conn)
            .await
            .expect("link");
        query(
            "INSERT INTO issue_comment (id, tenant_id, issue_id, author_type, body, metadata, created_at, updated_at) \
             VALUES ('comment-1', ?, 'issue-1', 'user', 'hi', NULL, ?, ?)",
        )
        .bind(tenant().to_string())
        .bind(now())
        .bind(now())
        .execute(&mut *conn)
        .await
        .expect("comment");
        query(
            "INSERT INTO issue_activity (id, tenant_id, issue_id, kind, payload, created_at) \
             VALUES ('activity-1', ?, 'issue-1', 'created', '{}', ?)",
        )
        .bind(tenant().to_string())
        .bind(now())
        .execute(&mut *conn)
        .await
        .expect("activity");

        // The issue is last: deleting it cascades to its comments and
        // activity, which must already have been roundtripped.
        let cases = [
            (EntityType::Comment, "comment-1"),
            (EntityType::Activity, "activity-1"),
            (EntityType::Label, "label-1"),
            (EntityType::Issue, "issue-1"),
        ];
        for (entity_type, id) in cases {
            let before = document_for(&mut conn, entity_type, id)
                .await
                .expect("document")
                .unwrap_or_else(|| panic!("missing {entity_type} row before roundtrip"));
            match entity_type {
                EntityType::Label => {
                    query("DELETE FROM issue_label WHERE label_id = 'label-1'")
                        .execute(&mut *conn)
                        .await
                        .expect("unlink");
                    query("DELETE FROM label WHERE id = 'label-1'")
                        .execute(&mut *conn)
                        .await
                        .expect("delete");
                }
                EntityType::Issue => {
                    query("DELETE FROM issue_label WHERE issue_id = 'issue-1'")
                        .execute(&mut *conn)
                        .await
                        .expect("unlink");
                    query("DELETE FROM issue WHERE id = 'issue-1'")
                        .execute(&mut *conn)
                        .await
                        .expect("delete");
                }
                EntityType::Comment => {
                    query("DELETE FROM issue_comment WHERE id = 'comment-1'")
                        .execute(&mut *conn)
                        .await
                        .expect("delete");
                }
                EntityType::Activity => {
                    query("DELETE FROM issue_activity WHERE id = 'activity-1'")
                        .execute(&mut *conn)
                        .await
                        .expect("delete");
                }
                EntityType::Project => unreachable!(),
            }

            apply_upsert(&mut conn, tenant(), entity_type, &before, now())
                .await
                .expect("apply");
            let after = document_for(&mut conn, entity_type, id)
                .await
                .expect("document")
                .expect("row");
            assert_eq!(after, before, "{entity_type} roundtrip");
        }
    }

    #[tokio::test]
    async fn project_roundtrip_preserves_is_default() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");

        let id = format!("default-{LOCAL_TENANT_ID}");
        let before = document_for(&mut conn, EntityType::Project, &id)
            .await
            .expect("document")
            .expect("row");
        apply_upsert(&mut conn, tenant(), EntityType::Project, &before, now())
            .await
            .expect("apply");
        let is_default: i64 = query_scalar("SELECT is_default FROM project WHERE id = ?")
            .bind(&id)
            .fetch_one(&mut *conn)
            .await
            .expect("is_default");
        assert_eq!(is_default, 1);
        let after = document_for(&mut conn, EntityType::Project, &id)
            .await
            .expect("document")
            .expect("row");
        assert_eq!(after, before);
    }

    #[tokio::test]
    async fn issue_update_bumps_revision_and_resolves_missing_references() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");

        insert_label(&mut conn, "label-1", "bug").await;
        insert_issue(&mut conn, "issue-1", 1, "Card").await;
        let mut document = document_for(&mut conn, EntityType::Issue, "issue-1")
            .await
            .expect("document")
            .expect("row");
        document["title"] = json!("Renamed");
        document["project_id"] = json!("missing-project");
        document["parent_id"] = json!("missing-parent");
        document["label_ids"] = json!(["label-1", "missing-label"]);
        document["updated_at"] = json!("2099-01-01T00:00:00Z");

        apply_upsert(
            &mut conn,
            tenant(),
            EntityType::Issue,
            &document,
            "2026-12-12T00:00:00Z",
        )
        .await
        .expect("apply");

        let row = query("SELECT title, project_id, parent_id, revision, created_at, updated_at FROM issue WHERE id = 'issue-1'")
            .fetch_one(&mut *conn)
            .await
            .expect("row");
        assert_eq!(row.get::<String, _>("title"), "Renamed");
        assert_eq!(
            row.get::<String, _>("project_id"),
            format!("default-{LOCAL_TENANT_ID}")
        );
        assert_eq!(row.get::<Option<String>, _>("parent_id"), None);
        assert_eq!(row.get::<i64, _>("revision"), 1);
        assert_eq!(row.get::<String, _>("created_at"), now());
        assert_eq!(row.get::<String, _>("updated_at"), "2026-12-12T00:00:00Z");
        let labels: Vec<String> =
            query_scalar("SELECT label_id FROM issue_label WHERE issue_id = 'issue-1'")
                .fetch_all(&mut *conn)
                .await
                .expect("labels");
        assert_eq!(labels, ["label-1".to_owned()]);
    }

    #[tokio::test]
    async fn comment_parent_fallback_keeps_root_comments() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");

        insert_issue(&mut conn, "issue-1", 1, "Card").await;
        let document = json!({
            "id": "comment-1",
            "issue_id": "issue-1",
            "parent_id": "missing-parent",
            "author_type": "user",
            "author_name": null,
            "body": "hello",
            "metadata": null,
            "created_at": now(),
        });
        apply_upsert(&mut conn, tenant(), EntityType::Comment, &document, now())
            .await
            .expect("apply");
        let parent: Option<String> =
            query_scalar("SELECT parent_id FROM issue_comment WHERE id = 'comment-1'")
                .fetch_one(&mut *conn)
                .await
                .expect("parent");
        assert_eq!(parent, None);
    }

    #[tokio::test]
    async fn delete_project_reassigns_cards_and_marks_them_dirty() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");

        query(
            "INSERT INTO project (id, tenant_id, name, color, is_default, created_at) \
             VALUES ('project-2', ?, 'Other', '#123456', 0, ?)",
        )
        .bind(tenant().to_string())
        .bind(now())
        .execute(&mut *conn)
        .await
        .expect("project");
        query(
            "INSERT INTO issue (id, tenant_id, number, title, status, position, project_id, created_at, updated_at) \
             VALUES ('issue-1', ?, 1, 'Card', 'backlog', 1024, 'project-2', ?, ?)",
        )
        .bind(tenant().to_string())
        .bind(now())
        .bind(now())
        .execute(&mut *conn)
        .await
        .expect("issue");

        apply_delete(&mut conn, EntityType::Project, "project-2", now())
            .await
            .expect("delete");

        let project: Option<String> =
            query_scalar("SELECT project_id FROM issue WHERE id = 'issue-1'")
                .fetch_one(&mut *conn)
                .await
                .expect("project");
        assert_eq!(project, Some(format!("default-{LOCAL_TENANT_ID}")));
        let gone: Option<String> = query_scalar("SELECT id FROM project WHERE id = 'project-2'")
            .fetch_optional(&mut *conn)
            .await
            .expect("project");
        assert_eq!(gone, None);
        let dirty: Vec<(String, String, String)> =
            query_as("SELECT entity_type, entity_id, fields FROM sync_dirty ORDER BY entity_id")
                .fetch_all(&mut *conn)
                .await
                .expect("dirty");
        assert!(dirty.contains(&(
            "issue".to_owned(),
            "issue-1".to_owned(),
            "[\"project_id\"]".to_owned()
        )));
    }

    #[tokio::test]
    async fn deleting_the_default_project_promotes_another() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");

        query(
            "INSERT INTO project (id, tenant_id, name, color, is_default, created_at) \
             VALUES ('project-2', ?, 'Other', '#123456', 0, ?)",
        )
        .bind(tenant().to_string())
        .bind(now())
        .execute(&mut *conn)
        .await
        .expect("project");

        apply_delete(
            &mut conn,
            EntityType::Project,
            &format!("default-{LOCAL_TENANT_ID}"),
            now(),
        )
        .await
        .expect("delete");

        let default_id: String =
            query_scalar("SELECT id FROM project WHERE tenant_id = ? AND is_default = 1")
                .bind(tenant().to_string())
                .fetch_one(&mut *conn)
                .await
                .expect("default");
        assert_eq!(default_id, "project-2");
    }

    #[tokio::test]
    async fn delete_label_removes_links() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");

        insert_label(&mut conn, "label-1", "bug").await;
        insert_issue(&mut conn, "issue-1", 1, "Card").await;
        query("INSERT INTO issue_label (tenant_id, issue_id, label_id) VALUES (?, 'issue-1', 'label-1')")
            .bind(tenant().to_string())
            .execute(&mut *conn)
            .await
            .expect("link");

        apply_delete(&mut conn, EntityType::Label, "label-1", now())
            .await
            .expect("delete");
        let labels: i64 = query_scalar("SELECT COUNT(*) FROM label")
            .fetch_one(&mut *conn)
            .await
            .expect("labels");
        let links: i64 = query_scalar("SELECT COUNT(*) FROM issue_label")
            .fetch_one(&mut *conn)
            .await
            .expect("links");
        assert_eq!(labels, 0);
        assert_eq!(links, 0);
    }

    #[tokio::test]
    async fn delete_comment_removes_replies_first_and_marks_them_dirty() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");

        insert_issue(&mut conn, "issue-1", 1, "Card").await;
        query(
            "INSERT INTO issue_comment (id, tenant_id, issue_id, parent_id, author_type, body, created_at, updated_at) \
             VALUES ('root', ?, 'issue-1', NULL, 'user', 'root', ?, ?)",
        )
        .bind(tenant().to_string())
        .bind(now())
        .bind(now())
        .execute(&mut *conn)
        .await
        .expect("root");
        query(
            "INSERT INTO issue_comment (id, tenant_id, issue_id, parent_id, author_type, body, created_at, updated_at) \
             VALUES ('reply', ?, 'issue-1', 'root', 'user', 'reply', ?, ?)",
        )
        .bind(tenant().to_string())
        .bind(now())
        .bind(now())
        .execute(&mut *conn)
        .await
        .expect("reply");

        apply_delete(&mut conn, EntityType::Comment, "root", now())
            .await
            .expect("delete");

        let comments: i64 = query_scalar("SELECT COUNT(*) FROM issue_comment")
            .fetch_one(&mut *conn)
            .await
            .expect("comments");
        assert_eq!(comments, 0);
        let dirty: Vec<(String, String, String)> =
            query_as("SELECT entity_type, entity_id, fields FROM sync_dirty ORDER BY entity_id")
                .fetch_all(&mut *conn)
                .await
                .expect("dirty");
        assert_eq!(
            dirty,
            vec![(
                "comment".to_owned(),
                "reply".to_owned(),
                "[\"__deleted__\"]".to_owned()
            )]
        );
    }

    #[tokio::test]
    async fn apply_suppresses_business_triggers() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");
        triggers::install(&mut conn).await.expect("install");
        query("DELETE FROM sync_dirty")
            .execute(&mut *conn)
            .await
            .expect("clear");

        insert_label(&mut conn, "label-1", "bug").await;
        query("DELETE FROM sync_dirty")
            .execute(&mut *conn)
            .await
            .expect("clear");

        let mut document = document_for(&mut conn, EntityType::Label, "label-1")
            .await
            .expect("document")
            .expect("row");
        document["name"] = json!("renamed");
        apply_upsert(&mut conn, tenant(), EntityType::Label, &document, now())
            .await
            .expect("apply");

        let dirty: i64 = query_scalar("SELECT COUNT(*) FROM sync_dirty")
            .fetch_one(&mut *conn)
            .await
            .expect("dirty");
        assert_eq!(dirty, 0, "apply must not feed its own changes back");
        let guard: i64 = query_scalar("SELECT applying FROM sync_guard WHERE id = 1")
            .fetch_one(&mut *conn)
            .await
            .expect("guard");
        assert_eq!(guard, 0);
    }

    #[tokio::test]
    async fn issue_and_activity_deletes_are_rejected() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");

        for entity_type in [EntityType::Issue, EntityType::Activity] {
            let result = apply_delete(&mut conn, entity_type, "anything", now()).await;
            assert!(result.is_err(), "{entity_type} deletes must be rejected");
        }
        let guard: i64 = query_scalar("SELECT applying FROM sync_guard WHERE id = 1")
            .fetch_one(&mut *conn)
            .await
            .expect("guard");
        assert_eq!(guard, 0);
    }

    #[tokio::test]
    async fn missing_rows_produce_no_document() {
        let (_temp_dir, state) = state().await;
        let mut conn = state.pool.acquire().await.expect("connection");
        for entity_type in EntityType::ALL {
            assert!(
                document_for(&mut conn, entity_type, "missing")
                    .await
                    .expect("document")
                    .is_none()
            );
            assert!(
                !entity_exists(&mut conn, entity_type, "missing")
                    .await
                    .expect("exists")
            );
        }
    }
}
