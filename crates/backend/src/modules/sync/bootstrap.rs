//! Seed-device bootstrap: upload the local board to an empty hub.
//!
//! The upload is streamed as NDJSON in dependency order. Numbers are uploaded
//! unchanged; the hub sets its counter to `max(number) + 1`. After the hub
//! confirms, local entity state and the cursor are written; dirty/outbox rows
//! created before the upload started are cleared, while edits made during the
//! upload are kept for the next capture.

use std::{collections::BTreeMap, path::PathBuf};

use bytes::Bytes;
use lighthouse_task_board_sync_core::{entity, hlc::Hlc, protocol::EntityType};
use serde_json::json;
use sqlx::{query::query, query_scalar::query_scalar, row::Row};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

use crate::{
    modules::sync::{
        capture::{self, LAST_HLC_KEY, LAST_PULL_CURSOR_KEY, LAST_SYNC_AT_KEY},
        client::{BootstrapResponse, SyncClient},
        documents, lease, numbers,
        restore::backup_database,
        service::{SyncService, SyncState, client_error_to_app},
        triggers,
    },
    platform::{clock::now_rfc3339, error::AppError, tenant::LOCAL_TENANT_ID},
};

/// Entities per keyset page while streaming.
const PAGE_SIZE: i64 = 200;

/// What a bootstrap uploaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapSummary {
    /// Entities uploaded and recorded in `sync_entity_state`.
    pub entities: usize,
    /// Cursor returned by the hub.
    pub cursor: u64,
    /// Backup created before the upload.
    pub backup: PathBuf,
    /// Next issue number known to the hub.
    pub next_number: u64,
}

/// Uploads this device's board into an empty hub workspace.
pub async fn bootstrap(service: &SyncService) -> Result<BootstrapSummary, AppError> {
    let transport = service.transport().await?;
    service.require_owner().await?;

    let info = transport.client.info().await.map_err(client_error_to_app)?;
    if info.workspace.initialized {
        return Err(AppError::Conflict {
            code: "workspace_initialized",
            message: "The sync workspace already contains data",
        });
    }

    let backup = backup_database(service.pool(), service.data_dir()).await?;
    service
        .finish_manual_operation(SyncState::Syncing, None)
        .await;

    let result = bootstrap_inner(service, &transport.client, transport.device_id, backup).await;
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

async fn bootstrap_inner(
    service: &SyncService,
    client: &SyncClient,
    device_id: Uuid,
    backup: PathBuf,
) -> Result<BootstrapSummary, AppError> {
    let upload_started_ms = i64::try_from(lease::now_ms()).unwrap_or(i64::MAX);
    let upload_started_at = now_rfc3339()?;
    let (sender, receiver) = mpsc::channel::<Result<Bytes, std::io::Error>>(8);
    let pool = service.pool().clone();
    let producer = tokio::spawn(async move {
        if let Err(error) = produce(&pool, device_id, sender.clone()).await {
            let _ = sender
                .send(Err(std::io::Error::other(error.to_string())))
                .await;
            return Err(error);
        }
        Ok::<(), AppError>(())
    });

    let response = client
        .bootstrap(ReceiverStream::new(receiver))
        .await
        .map_err(client_error_to_app);
    let response = match response {
        Ok(response) => response,
        Err(error) => {
            let _ = producer.await;
            return Err(error);
        }
    };
    producer
        .await
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))??;

    let entities = finalize_bootstrap(
        service,
        device_id,
        &response,
        upload_started_ms,
        &upload_started_at,
    )
    .await?;

    if let Err(error) = service.reserve_after_restore(client).await {
        tracing::warn!(%error, "failed to reserve numbers after bootstrap");
    }
    if let Err(error) = client.ack(response.cursor).await {
        tracing::debug!(%error, "failed to ack after bootstrap");
    }

    Ok(BootstrapSummary {
        entities,
        cursor: response.cursor,
        backup,
        next_number: response.next_number,
    })
}

async fn produce(
    pool: &crate::platform::db::DatabasePool,
    device_id: Uuid,
    sender: mpsc::Sender<Result<Bytes, std::io::Error>>,
) -> Result<(), AppError> {
    let mut conn = pool.acquire().await?;
    for entity_type in EntityType::ALL {
        let mut after = String::new();
        loop {
            let (table, time_column) = table_and_time(entity_type);
            let tenant = LOCAL_TENANT_ID.to_string();
            let rows = query(&format!(
                "SELECT id, {time_column} AS entity_time FROM {table} \
                 WHERE tenant_id = ? AND id > ? ORDER BY id ASC LIMIT ?"
            ))
            .bind(&tenant)
            .bind(&after)
            .bind(PAGE_SIZE)
            .fetch_all(&mut *conn)
            .await?;
            if rows.is_empty() {
                break;
            }

            let mut chunk = Vec::new();
            for row in rows {
                let id: String = row.get("id");
                let timestamp: String = row.get("entity_time");
                after = id.clone();
                let Some(document) = documents::document_for(&mut conn, entity_type, &id).await?
                else {
                    continue;
                };
                let hlc = hlc_at(&timestamp, device_id);
                let field_hlcs: BTreeMap<String, Hlc> = entity::sync_fields(entity_type)
                    .iter()
                    .map(|field| ((*field).to_owned(), hlc))
                    .collect();
                let line = json!({
                    "entity_type": entity_type,
                    "entity_id": id.clone(),
                    "payload": document,
                    "field_hlcs": field_hlcs,
                    "hlc": hlc.to_string(),
                });
                let mut bytes = serde_json::to_vec(&line)
                    .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
                bytes.push(b'\n');
                chunk.extend_from_slice(&bytes);
            }
            if chunk.is_empty() {
                break;
            }
            if sender.send(Ok(Bytes::from(chunk))).await.is_err() {
                // The client stopped reading (network failure); the caller
                // surfaces the transport error.
                return Ok(());
            }
        }
    }
    Ok(())
}

async fn finalize_bootstrap(
    service: &SyncService,
    device_id: Uuid,
    response: &BootstrapResponse,
    upload_started_ms: i64,
    upload_started_at: &str,
) -> Result<usize, AppError> {
    let now = now_rfc3339()?;
    let _guard = service.write_lock().lock().await;
    let mut transaction = service.pool().begin_with("BEGIN IMMEDIATE").await?;
    let result = async {
        let conn = &mut *transaction;
        let mut entities = 0usize;
        let mut max_hlc: Option<Hlc> = None;
        for entity_type in EntityType::ALL {
            let (table, time_column) = table_and_time(entity_type);
            let mut after = String::new();
            loop {
                let rows = query(&format!(
                    "SELECT id, {time_column} AS entity_time FROM {table} \
                     WHERE tenant_id = ? AND id > ? ORDER BY id ASC LIMIT ?"
                ))
                .bind(LOCAL_TENANT_ID.to_string())
                .bind(&after)
                .bind(PAGE_SIZE)
                .fetch_all(&mut *conn)
                .await?;
                if rows.is_empty() {
                    break;
                }
                for row in rows {
                    let id: String = row.get("id");
                    let timestamp: String = row.get("entity_time");
                    after = id.clone();
                    let Some(document) = documents::document_for(conn, entity_type, &id).await?
                    else {
                        continue;
                    };
                    let hlc = hlc_at(&timestamp, device_id);
                    let field_hlcs: BTreeMap<String, Hlc> = entity::sync_fields(entity_type)
                        .iter()
                        .map(|field| ((*field).to_owned(), hlc))
                        .collect();
                    let state = lighthouse_task_board_sync_core::merge::EntityState {
                        payload: document,
                        field_hlcs,
                        updated_hlc: hlc,
                        deleted: false,
                    };
                    documents::write_state(conn, entity_type, &id, &state, &now).await?;
                    max_hlc = Some(max_hlc.map_or(hlc, |seen| seen.max(hlc)));
                    entities += 1;
                }
            }
        }

        query("DELETE FROM sync_dirty WHERE dirty_at_ms < ?")
            .bind(upload_started_ms)
            .execute(&mut *conn)
            .await?;
        query("DELETE FROM sync_outbox WHERE created_at < ?")
            .bind(upload_started_at)
            .execute(&mut *conn)
            .await?;
        capture::write_meta(conn, LAST_PULL_CURSOR_KEY, &response.cursor.to_string()).await?;
        capture::write_meta(conn, LAST_SYNC_AT_KEY, &now).await?;
        if let Some(max_hlc) = max_hlc {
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
            i64::try_from(response.next_number).unwrap_or(i64::MAX),
        )
        .await?;
        numbers::clear_blocks(conn).await?;
        triggers::install(&mut *conn).await?;
        Ok::<usize, AppError>(entities)
    }
    .await;

    match result {
        Ok(entities) => {
            transaction.commit().await?;
            query("UPDATE board_revision SET revision = revision + 1 WHERE id = 1")
                .execute(service.pool())
                .await?;
            let revision: i64 = query_scalar("SELECT revision FROM board_revision WHERE id = 1")
                .fetch_one(service.pool())
                .await?;
            service
                .events()
                .publish_all("board.changed", json!({ "revision": revision }));
            Ok(entities)
        }
        Err(error) => {
            let _ = transaction.rollback().await;
            Err(error)
        }
    }
}

fn table_and_time(entity_type: EntityType) -> (&'static str, &'static str) {
    match entity_type {
        EntityType::Project => ("project", "created_at"),
        EntityType::Label => ("label", "created_at"),
        EntityType::Issue => ("issue", "updated_at"),
        EntityType::Comment => ("issue_comment", "updated_at"),
        EntityType::Activity => ("issue_activity", "created_at"),
    }
}

fn hlc_at(timestamp: &str, device_id: Uuid) -> Hlc {
    let millis = OffsetDateTime::parse(timestamp.trim(), &Rfc3339)
        .ok()
        .and_then(|time| u64::try_from(time.unix_timestamp_nanos() / 1_000_000).ok())
        .unwrap_or_else(lease::now_ms);
    Hlc::new(millis, 0, device_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hlc_uses_the_row_timestamp_and_device_node() {
        let device_id = Uuid::now_v7();
        let hlc = hlc_at("2026-12-11T00:00:00Z", device_id);
        assert_eq!(hlc.node, device_id);
        assert_eq!(hlc.counter, 0);
        assert!(hlc.physical_ms > 1_700_000_000_000);
    }

    #[test]
    fn every_entity_type_maps_to_a_table() {
        for entity_type in EntityType::ALL {
            let (table, time) = table_and_time(entity_type);
            assert!(!table.is_empty());
            assert!(!time.is_empty());
        }
    }
}
