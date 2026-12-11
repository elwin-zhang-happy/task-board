//! Draining the outbox into `POST /api/sync/push` (docs/sync.md §5.3).
//!
//! A batch is removed from `sync_outbox` only after the hub answered for every
//! row. Network failures and 5xx leave the rows in place; `op_id` makes the
//! retry idempotent. Rejected rows are deleted too, and the hub's `current`
//! document is applied locally so the loser converges immediately.

use std::{collections::HashSet, sync::Arc};

use lighthouse_task_board_sync_core::{
    hlc::Hlc,
    protocol::{
        Change, ChangeOp, EntityType, MAX_PUSH_BYTES, MAX_PUSH_CHANGES, PROTOCOL_VERSION,
        PushRequest,
    },
};
use serde_json::Value;
use sqlx::{query::query, query_scalar::query_scalar, row::Row};
use sqlx_sqlite::SqliteConnection;
use thiserror::Error;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::{
    modules::{
        runs::EventBus,
        sync::{
            apply::{Applier, ApplyError},
            capture::{self, LAST_PULL_CURSOR_KEY},
            client::{SyncClient, SyncClientError},
        },
    },
    platform::{clock::now_rfc3339, db::DatabasePool, error::AppError, tenant::LOCAL_TENANT_ID},
};

/// Result of one outbox drain.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PushStats {
    /// Batches sent.
    pub batches: usize,
    /// Outbox rows the hub accepted.
    pub accepted: usize,
    /// Outbox rows the hub rejected (and whose current state was applied).
    pub rejected: usize,
    /// Number reassignments applied locally.
    pub reassigned: usize,
    /// Conflict rows written while applying rejected state.
    pub conflicts: usize,
}

/// Failure while pushing.
#[derive(Debug, Error)]
pub enum PushError {
    /// The hub call failed.
    #[error(transparent)]
    Client(#[from] SyncClientError),
    /// Applying a rejected `current` document failed.
    #[error(transparent)]
    Apply(#[from] ApplyError),
    /// Local storage failed.
    #[error(transparent)]
    App(#[from] AppError),
}

impl From<sqlx::Error> for PushError {
    fn from(error: sqlx::Error) -> Self {
        Self::App(AppError::from(error))
    }
}

struct OutboxRow {
    op_id: String,
    entity_type: EntityType,
    entity_id: String,
    op: ChangeOp,
    payload: Option<String>,
    field_hlcs: String,
    hlc: Hlc,
}

/// Drains the local outbox into the hub.
pub struct Pusher<'a> {
    pool: &'a DatabasePool,
    write_lock: &'a Arc<Mutex<()>>,
    events: &'a EventBus,
    client: &'a SyncClient,
    device_id: Uuid,
    clock_offset_ms: i64,
}

impl<'a> Pusher<'a> {
    /// Creates a pusher for one synchronization round.
    pub fn new(
        pool: &'a DatabasePool,
        write_lock: &'a Arc<Mutex<()>>,
        events: &'a EventBus,
        client: &'a SyncClient,
        device_id: Uuid,
        clock_offset_ms: i64,
    ) -> Self {
        Self {
            pool,
            write_lock,
            events,
            client,
            device_id,
            clock_offset_ms,
        }
    }

    /// Pushes batches until the outbox is empty.
    pub async fn push_all(&self) -> Result<PushStats, PushError> {
        let mut stats = PushStats::default();
        loop {
            let mut conn = self.pool.acquire().await?;
            let base_cursor = capture::read_meta(&mut conn, LAST_PULL_CURSOR_KEY)
                .await?
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0);
            let rows = load_batch(&mut conn).await?;
            drop(conn);
            if rows.is_empty() {
                return Ok(stats);
            }

            let changes = rows
                .iter()
                .map(build_change)
                .collect::<Result<Vec<_>, _>>()
                .map_err(PushError::App)?;
            let request = PushRequest {
                protocol: PROTOCOL_VERSION,
                base_cursor: Some(base_cursor),
                changes,
            };
            let response = self.client.push(&request).await?;

            let accepted: HashSet<String> = response.accepted.iter().map(Uuid::to_string).collect();
            let rejected: HashSet<String> = response
                .rejected
                .iter()
                .map(|change| change.op_id.to_string())
                .collect();
            let processed: HashSet<&str> = accepted
                .iter()
                .map(String::as_str)
                .chain(rejected.iter().map(String::as_str))
                .collect();
            if !rows
                .iter()
                .any(|row| processed.contains(row.op_id.as_str()))
            {
                return Err(PushError::App(AppError::Unexpected(anyhow::anyhow!(
                    "sync server did not classify any change in the push batch"
                ))));
            }

            if !response.number_reassignments.is_empty() {
                stats.reassigned += self
                    .apply_number_reassignments(&response.number_reassignments)
                    .await?;
            }

            if !response.rejected.is_empty() {
                let currents = response
                    .rejected
                    .into_iter()
                    .filter_map(|rejected| rejected.current)
                    .collect::<Vec<_>>();
                if !currents.is_empty() {
                    let applier = Applier::new(
                        self.pool,
                        self.write_lock,
                        self.events,
                        self.client,
                        self.device_id,
                        self.clock_offset_ms,
                    );
                    let applied = applier.apply_currents(currents).await?;
                    stats.conflicts += applied.conflicts;
                }
            }

            let removed = self.remove_outbox(&accepted, &rejected).await?;
            if removed == 0 {
                return Err(PushError::App(AppError::Unexpected(anyhow::anyhow!(
                    "push response did not match any outbox row"
                ))));
            }
            stats.batches += 1;
            stats.accepted += accepted.len();
            stats.rejected += rejected.len();
        }
    }

    async fn remove_outbox(
        &self,
        accepted: &HashSet<String>,
        rejected: &HashSet<String>,
    ) -> Result<usize, AppError> {
        let _guard = self.write_lock.lock().await;
        let mut conn = self.pool.acquire().await?;
        let mut removed = 0;
        for op_id in accepted.iter().chain(rejected.iter()) {
            let result = query("DELETE FROM sync_outbox WHERE op_id = ?")
                .bind(op_id)
                .execute(&mut *conn)
                .await?;
            removed += usize::try_from(result.rows_affected()).unwrap_or(0);
        }
        Ok(removed)
    }

    async fn apply_number_reassignments(
        &self,
        reassignments: &[lighthouse_task_board_sync_core::protocol::NumberReassignment],
    ) -> Result<usize, AppError> {
        if reassignments.is_empty() {
            return Ok(0);
        }
        let now = now_rfc3339()?;
        let _guard = self.write_lock.lock().await;
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let result = async {
            let conn = &mut *transaction;
            for reassignment in reassignments {
                let number = i64::try_from(reassignment.new)
                    .map_err(|_| AppError::Unexpected(anyhow::anyhow!("issue number overflow")))?;
                let updated = query(
                    "UPDATE issue SET number = ?, revision = revision + 1, updated_at = ? \
                     WHERE id = ? AND tenant_id = ?",
                )
                .bind(number)
                .bind(&now)
                .bind(&reassignment.entity_id)
                .bind(LOCAL_TENANT_ID.to_string())
                .execute(&mut *conn)
                .await?;
                if updated.rows_affected() == 0 {
                    continue;
                }
                rewrite_outbox_number(conn, &reassignment.entity_id, reassignment.new).await?;
            }
            Ok::<(), AppError>(())
        }
        .await;

        match result {
            Ok(()) => {
                transaction.commit().await?;
                drop(_guard);
                self.publish_board_changed().await?;
                Ok(reassignments.len())
            }
            Err(error) => {
                if let Err(rollback_error) = transaction.rollback().await {
                    tracing::warn!(%rollback_error, "failed to roll back number reassignments");
                }
                Err(error)
            }
        }
    }

    async fn publish_board_changed(&self) -> Result<(), AppError> {
        query("UPDATE board_revision SET revision = revision + 1 WHERE id = 1")
            .execute(self.pool)
            .await?;
        let revision: i64 = query_scalar("SELECT revision FROM board_revision WHERE id = 1")
            .fetch_one(self.pool)
            .await?;
        self.events
            .publish_all("board.changed", serde_json::json!({ "revision": revision }));
        Ok(())
    }
}

async fn rewrite_outbox_number(
    conn: &mut SqliteConnection,
    entity_id: &str,
    number: u64,
) -> Result<(), AppError> {
    let rows = query(
        "SELECT seq, payload FROM sync_outbox \
         WHERE entity_type = 'issue' AND entity_id = ? AND payload IS NOT NULL",
    )
    .bind(entity_id)
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        let text: String = row.get("payload");
        let Ok(mut payload) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if let Some(object) = payload.as_object_mut() {
            object.insert("number".to_owned(), Value::from(number));
        }
        let encoded = serde_json::to_string(&payload)
            .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
        query("UPDATE sync_outbox SET payload = ? WHERE seq = ?")
            .bind(encoded)
            .bind(row.get::<i64, _>("seq"))
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

async fn load_batch(conn: &mut SqliteConnection) -> Result<Vec<OutboxRow>, AppError> {
    let rows = query(
        "SELECT seq, op_id, entity_type, entity_id, op, payload, field_hlcs, hlc \
         FROM sync_outbox ORDER BY seq ASC LIMIT ?",
    )
    .bind(i64::try_from(MAX_PUSH_CHANGES).unwrap_or(500))
    .fetch_all(&mut *conn)
    .await?;

    let mut batch = Vec::new();
    let mut bytes = 0usize;
    let mut malformed = Vec::new();
    for row in rows {
        let seq: i64 = row.get("seq");
        let type_text: String = row.get("entity_type");
        let Some(entity_type) = parse_entity_type(&type_text) else {
            malformed.push(seq);
            continue;
        };
        let op_text: String = row.get("op");
        let op = match op_text.as_str() {
            "upsert" => ChangeOp::Upsert,
            "delete" => ChangeOp::Delete,
            _ => {
                malformed.push(seq);
                continue;
            }
        };
        let hlc_text: String = row.get("hlc");
        let Ok(hlc) = hlc_text.parse::<Hlc>() else {
            malformed.push(seq);
            continue;
        };
        let payload: Option<String> = row.get("payload");
        let field_hlcs: String = row.get("field_hlcs");
        let size = payload.as_ref().map_or(0, String::len) + field_hlcs.len() + 256;
        if !batch.is_empty() && bytes + size > MAX_PUSH_BYTES {
            break;
        }
        bytes += size;
        batch.push(OutboxRow {
            op_id: row.get("op_id"),
            entity_type,
            entity_id: row.get("entity_id"),
            op,
            payload,
            field_hlcs,
            hlc,
        });
    }

    for seq in malformed {
        tracing::warn!(seq, "dropping a malformed outbox row");
        query("DELETE FROM sync_outbox WHERE seq = ?")
            .bind(seq)
            .execute(&mut *conn)
            .await?;
    }
    Ok(batch)
}

fn build_change(row: &OutboxRow) -> Result<Change, AppError> {
    let payload = row
        .payload
        .as_deref()
        .map(serde_json::from_str::<Value>)
        .transpose()
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    let field_hlcs = serde_json::from_str(&row.field_hlcs)
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    Ok(Change {
        seq: None,
        device_id: None,
        op_id: Uuid::parse_str(&row.op_id)
            .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?,
        entity_type: row.entity_type,
        entity_id: row.entity_id.clone(),
        op: row.op,
        hlc: row.hlc,
        payload,
        field_hlcs,
        received_at: None,
    })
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
