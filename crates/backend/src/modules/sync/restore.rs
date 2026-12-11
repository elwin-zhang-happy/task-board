//! Snapshot restore: rebuild this device from the hub (docs/sync.md §8.5).
//!
//! The snapshot is streamed to a private temporary file first, so applying can
//! work in bounded batches without holding a network connection inside the
//! write transaction. Local cards the hub does not know about are archived
//! (keeping their `run` foreign keys), comments/activities are removed, and
//! projects/labels fall back to deletion.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use lighthouse_task_board_sync_core::{
    hlc::Hlc,
    protocol::{EntityType, SnapshotLine},
};
use serde_json::{Value, json};
use sqlx::{query::query, query_scalar::query_scalar, row::Row};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

use crate::{
    modules::sync::{
        apply::{Applier, RemoteEntity, apply_error_to_app, read_clock_offset},
        capture::{self, LAST_HLC_KEY, LAST_PULL_CURSOR_KEY, LAST_SYNC_AT_KEY},
        client::{SyncClient, SyncClientError},
        config, documents, lease, numbers,
        service::{SyncService, SyncState, client_error_to_app},
        triggers,
    },
    platform::{clock::now_rfc3339, db::DatabasePool, error::AppError, tenant::LOCAL_TENANT_ID},
};

/// Entities per snapshot apply transaction.
const SNAPSHOT_BATCH: usize = 128;

/// What a restore changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreSummary {
    /// Entities applied from the snapshot.
    pub entities: usize,
    /// Cursor stored after the snapshot.
    pub cursor: u64,
    /// Backup created before touching data.
    pub backup: PathBuf,
    /// Outbox export, when the outbox was not empty.
    pub recovery: Option<PathBuf>,
    /// Numbers available after the restore.
    pub numbers: i64,
}

struct SeenSnapshot {
    entities: HashSet<(EntityType, String)>,
    cursor: u64,
    next_number: u64,
    max_hlc: Option<Hlc>,
    end_seen: bool,
}

/// Restores this device from a hub snapshot.
pub async fn restore(service: &SyncService) -> Result<RestoreSummary, AppError> {
    let transport = service.transport().await?;
    service.require_owner().await?;

    let info = transport.client.info().await.map_err(client_error_to_app)?;
    if !info.workspace.initialized {
        return Err(AppError::Conflict {
            code: "workspace_empty",
            message: "The sync workspace is empty; bootstrap this device instead",
        });
    }

    let backup = backup_database(service.pool(), service.data_dir()).await?;
    let recovery = export_outbox(service).await?;
    service
        .finish_manual_operation(SyncState::Syncing, None)
        .await;

    let result = restore_inner(
        service,
        &transport.client,
        transport.device_id,
        &backup,
        recovery,
    )
    .await;
    match result {
        Ok(summary) => {
            service.finish_manual_operation(SyncState::Idle, None).await;
            Ok(summary)
        }
        Err(error) => {
            service
                .finish_manual_operation(SyncState::Idle, Some(error.to_string()))
                .await;
            Err(error)
        }
    }
}

async fn restore_inner(
    service: &SyncService,
    client: &SyncClient,
    device_id: Uuid,
    backup: &Path,
    recovery: Option<PathBuf>,
) -> Result<RestoreSummary, AppError> {
    let snapshot_path = service
        .data_dir()
        .join(format!("sync-snapshot-{}.ndjson", lease::now_ms()));
    let seen = match download_snapshot(client, &snapshot_path).await {
        Ok(seen) => seen,
        Err(error) => {
            let _ = tokio::fs::remove_file(&snapshot_path).await;
            return Err(client_error_to_app(error));
        }
    };

    if !seen.end_seen {
        return Err(AppError::Upstream {
            message: "the snapshot ended before its `end` marker".to_owned(),
        });
    }
    let applied = async {
        prepare_local_issues(service, &seen).await?;
        let offset = {
            let mut conn = service.pool().acquire().await?;
            read_clock_offset(&mut conn).await?
        };
        let applied =
            apply_snapshot_file(service, client, device_id, offset, &snapshot_path).await?;
        cleanup_absent(service, &seen).await?;
        finalize_restore(service, &seen).await?;
        Ok::<usize, AppError>(applied)
    }
    .await;

    let _ = tokio::fs::remove_file(&snapshot_path).await;
    let applied = applied?;

    if let Err(error) = service.reserve_after_restore(client).await {
        tracing::warn!(%error, "failed to reserve numbers after restore");
    }
    if let Err(error) = client.ack(seen.cursor).await {
        tracing::debug!(%error, "failed to ack after restore");
    }
    let balance = {
        let mut conn = service.pool().acquire().await?;
        numbers::balance(&mut conn).await?
    };

    Ok(RestoreSummary {
        entities: applied,
        cursor: seen.cursor,
        backup: backup.to_path_buf(),
        recovery,
        numbers: balance,
    })
}

async fn download_snapshot(
    client: &SyncClient,
    path: &Path,
) -> Result<SeenSnapshot, SyncClientError> {
    let mut reader = client.snapshot().await?;
    let mut file = tokio::fs::File::create(path).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).await;
    }

    let mut entities = HashSet::new();
    let mut cursor = 0u64;
    let mut next_number = 0u64;
    let mut max_hlc: Option<Hlc> = None;
    let mut end_seen = false;

    while let Some(line) = reader.next_line().await? {
        match line {
            SnapshotLine::Entity {
                entity_type,
                entity_id,
                deleted,
                payload,
                field_hlcs,
                updated_hlc,
            } => {
                if deleted {
                    continue;
                }
                entities.insert((entity_type, entity_id.clone()));
                let mut maximum = updated_hlc;
                for hlc in field_hlcs.values() {
                    maximum = maximum.max(*hlc);
                }
                max_hlc = Some(max_hlc.map_or(maximum, |seen| seen.max(maximum)));

                let line = SnapshotLine::Entity {
                    entity_type,
                    entity_id,
                    deleted,
                    payload,
                    field_hlcs,
                    updated_hlc,
                };
                let mut bytes = serde_json::to_vec(&line)?;
                bytes.push(b'\n');
                file.write_all(&bytes).await?;
            }
            SnapshotLine::End {
                cursor: end_cursor,
                next_number: end_next,
            } => {
                cursor = end_cursor;
                next_number = end_next;
                end_seen = true;
            }
        }
    }
    file.flush().await?;
    drop(file);

    Ok(SeenSnapshot {
        entities,
        cursor,
        next_number,
        max_hlc,
        end_seen,
    })
}

async fn prepare_local_issues(service: &SyncService, seen: &SeenSnapshot) -> Result<(), AppError> {
    let now = now_rfc3339()?;
    let _guard = service.write_lock().lock().await;
    let mut transaction = service.pool().begin_with("BEGIN IMMEDIATE").await?;
    let result = async {
        let conn = &mut *transaction;
        let local_max: i64 = query_scalar("SELECT COALESCE(MAX(number), 0) FROM issue")
            .fetch_one(&mut *conn)
            .await?;
        let mut next = i64::try_from(seen.next_number)
            .unwrap_or(local_max)
            .max(local_max.saturating_add(1));
        // Move every local card above the snapshot range first. Server numbers
        // are applied below; this also avoids UNIQUE collisions when two cards
        // swap numbers between the local and remote views.
        let rows = query("SELECT id FROM issue WHERE tenant_id = ? ORDER BY number ASC")
            .bind(LOCAL_TENANT_ID.to_string())
            .fetch_all(&mut *conn)
            .await?;
        for row in rows {
            let id: String = row.get("id");
            query("UPDATE issue SET number = ?, updated_at = ? WHERE id = ?")
                .bind(next)
                .bind(&now)
                .bind(&id)
                .execute(&mut *conn)
                .await?;
            next = next.saturating_add(1);
        }
        Ok::<(), AppError>(())
    }
    .await;

    match result {
        Ok(()) => {
            transaction.commit().await?;
            Ok(())
        }
        Err(error) => {
            let _ = transaction.rollback().await;
            Err(error)
        }
    }
}

async fn apply_snapshot_file(
    service: &SyncService,
    client: &SyncClient,
    device_id: Uuid,
    clock_offset_ms: i64,
    path: &Path,
) -> Result<usize, AppError> {
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    let mut lines = BufReader::new(file).lines();
    let applier = Applier::new(
        service.pool(),
        service.write_lock(),
        service.events(),
        client,
        device_id,
        clock_offset_ms,
    );

    let mut batch = Vec::with_capacity(SNAPSHOT_BATCH);
    let mut applied = 0;
    while let Some(line) = lines
        .next_line()
        .await
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?
    {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let parsed: SnapshotLine = serde_json::from_str(line)
            .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
        match RemoteEntity::from_snapshot(parsed) {
            Some(Ok(entity)) => batch.push(entity),
            Some(Err(error)) => {
                tracing::warn!(%error, "skipping an invalid snapshot entity");
                continue;
            }
            None => continue,
        }
        if batch.len() >= SNAPSHOT_BATCH {
            applied += applier
                .apply_snapshot_batch(std::mem::take(&mut batch))
                .await
                .map_err(apply_error_to_app)?;
        }
    }
    if !batch.is_empty() {
        applied += applier
            .apply_snapshot_batch(batch)
            .await
            .map_err(apply_error_to_app)?;
    }
    Ok(applied)
}

async fn cleanup_absent(service: &SyncService, seen: &SeenSnapshot) -> Result<(), AppError> {
    let now = now_rfc3339()?;
    let _guard = service.write_lock().lock().await;
    let mut transaction = service.pool().begin_with("BEGIN IMMEDIATE").await?;
    let result = async {
        let conn = &mut *transaction;
        documents::set_applying(conn, true).await?;
        // Parents may be removed before their children inside one statement
        // batch; defer the foreign-key check to commit time.
        query("PRAGMA defer_foreign_keys = ON")
            .execute(&mut *conn)
            .await?;

        let issue_rows = query("SELECT id, archived_at FROM issue WHERE tenant_id = ?")
            .bind(LOCAL_TENANT_ID.to_string())
            .fetch_all(&mut *conn)
            .await?;
        for row in issue_rows {
            let id: String = row.get("id");
            if seen.entities.contains(&(EntityType::Issue, id.clone())) {
                continue;
            }
            let archived: Option<String> = row.get("archived_at");
            if archived.is_none() {
                query("UPDATE issue SET archived_at = ?, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(&now)
                    .bind(&id)
                    .execute(&mut *conn)
                    .await?;
            }
        }

        let comment_ids: Vec<String> = query_scalar("SELECT id FROM issue_comment")
            .fetch_all(&mut *conn)
            .await?;
        for id in comment_ids {
            if !seen.entities.contains(&(EntityType::Comment, id.clone())) {
                documents::apply_delete_unchecked(conn, EntityType::Comment, &id, &now).await?;
            }
        }

        let activity_ids: Vec<String> = query_scalar("SELECT id FROM issue_activity")
            .fetch_all(&mut *conn)
            .await?;
        for id in activity_ids {
            if !seen.entities.contains(&(EntityType::Activity, id.clone())) {
                query("DELETE FROM issue_activity WHERE id = ?")
                    .bind(&id)
                    .execute(&mut *conn)
                    .await?;
            }
        }

        let label_ids: Vec<String> = query_scalar("SELECT id FROM label")
            .fetch_all(&mut *conn)
            .await?;
        for id in label_ids {
            if !seen.entities.contains(&(EntityType::Label, id.clone())) {
                documents::apply_delete_unchecked(conn, EntityType::Label, &id, &now).await?;
            }
        }

        let project_rows = query("SELECT id, is_default FROM project WHERE tenant_id = ?")
            .bind(LOCAL_TENANT_ID.to_string())
            .fetch_all(&mut *conn)
            .await?;
        for row in project_rows {
            let id: String = row.get("id");
            let is_default: i64 = row.get("is_default");
            if seen.entities.contains(&(EntityType::Project, id.clone())) {
                continue;
            }
            if is_default == 1 {
                // The local default project is kept and pushed on the next
                // round, matching docs/sync.md §8.5.
                documents::mark_dirty(conn, "project", &id, "[\"*\"]").await?;
            } else {
                documents::apply_delete_unchecked(conn, EntityType::Project, &id, &now).await?;
            }
        }

        documents::set_applying(conn, false).await?;
        Ok::<(), AppError>(())
    }
    .await;

    match result {
        Ok(()) => {
            transaction.commit().await?;
            bumps_and_publishes(service).await?;
            Ok(())
        }
        Err(error) => {
            let _ = transaction.rollback().await;
            Err(error)
        }
    }
}

async fn finalize_restore(service: &SyncService, seen: &SeenSnapshot) -> Result<(), AppError> {
    let now = now_rfc3339()?;
    let _guard = service.write_lock().lock().await;
    let mut transaction = service.pool().begin_with("BEGIN IMMEDIATE").await?;
    let result = async {
        let conn = &mut *transaction;
        query("DELETE FROM sync_dirty").execute(&mut *conn).await?;
        query("DELETE FROM sync_outbox").execute(&mut *conn).await?;
        capture::write_meta(conn, LAST_PULL_CURSOR_KEY, &seen.cursor.to_string()).await?;
        capture::write_meta(conn, LAST_SYNC_AT_KEY, &now).await?;
        if let Some(max_hlc) = seen.max_hlc {
            let last = capture::read_meta(conn, LAST_HLC_KEY)
                .await?
                .and_then(|value| value.parse::<Hlc>().ok());
            let observed = Hlc::observe(last.as_ref(), &max_hlc, capture::corrected_now_ms(0));
            capture::write_meta(conn, LAST_HLC_KEY, &observed.to_string()).await?;
        }
        numbers::reset_counter_to_max_plus_one(conn, LOCAL_TENANT_ID).await?;
        numbers::raise_counter(
            conn,
            LOCAL_TENANT_ID,
            i64::try_from(seen.next_number).unwrap_or(i64::MAX),
        )
        .await?;
        triggers::install(&mut *conn).await?;
        Ok::<(), AppError>(())
    }
    .await;

    match result {
        Ok(()) => {
            transaction.commit().await?;
            Ok(())
        }
        Err(error) => {
            let _ = transaction.rollback().await;
            Err(error)
        }
    }
}

async fn bumps_and_publishes(service: &SyncService) -> Result<(), AppError> {
    query("UPDATE board_revision SET revision = revision + 1 WHERE id = 1")
        .execute(service.pool())
        .await?;
    let revision: i64 = query_scalar("SELECT revision FROM board_revision WHERE id = 1")
        .fetch_one(service.pool())
        .await?;
    service
        .events()
        .publish_all("board.changed", json!({ "revision": revision }));
    Ok(())
}

/// Creates a timestamped backup next to the database.
pub(crate) async fn backup_database(
    pool: &DatabasePool,
    data_dir: &Path,
) -> Result<PathBuf, AppError> {
    let backup_dir = data_dir.join("backups");
    tokio::fs::create_dir_all(&backup_dir)
        .await
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    let path = backup_dir.join(format!("sync-backup-{}.db", lease::now_ms()));
    let escaped = path.display().to_string().replace('\'', "''");
    query(&format!("VACUUM INTO '{escaped}'"))
        .execute(pool)
        .await
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    let metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    if metadata.len() == 0 {
        return Err(AppError::Unexpected(anyhow::anyhow!(
            "sync backup is empty: {}",
            path.display()
        )));
    }
    Ok(path)
}

async fn export_outbox(service: &SyncService) -> Result<Option<PathBuf>, AppError> {
    let pending: i64 = query_scalar("SELECT COUNT(*) FROM sync_outbox")
        .fetch_one(service.pool())
        .await?;
    if pending == 0 {
        return Ok(None);
    }

    let rows = query(
        "SELECT seq, op_id, entity_type, entity_id, op, payload, field_hlcs, hlc, created_at \
         FROM sync_outbox ORDER BY seq ASC",
    )
    .fetch_all(service.pool())
    .await?;
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        let payload: Option<String> = row.get("payload");
        entries.push(json!({
            "seq": row.get::<i64, _>("seq"),
            "op_id": row.get::<String, _>("op_id"),
            "entity_type": row.get::<String, _>("entity_type"),
            "entity_id": row.get::<String, _>("entity_id"),
            "op": row.get::<String, _>("op"),
            "payload": payload.and_then(|text| serde_json::from_str::<Value>(&text).ok()),
            "field_hlcs": row.get::<String, _>("field_hlcs"),
            "hlc": row.get::<String, _>("hlc"),
            "created_at": row.get::<String, _>("created_at"),
        }));
    }
    let path = service
        .data_dir()
        .join(format!("sync-recovery-{}.json", lease::now_ms()));
    let contents = serde_json::to_vec_pretty(&entries)
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    config::write_private_file(&path, &contents)
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    Ok(Some(path))
}
