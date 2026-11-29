//! Tenant-guarded persistence for run events.

use sqlx::{query::query, query_as::query_as, row::Row};
use sqlx_sqlite::SqliteRow;

use crate::platform::{db::DatabasePool, error::AppError, tenant::TenantId};

/// One event waiting to be inserted.
#[derive(Clone, Debug)]
pub struct NewRunEvent {
    /// Run the event belongs to.
    pub run_id: String,
    /// Dense per-run sequence number.
    pub seq: i64,
    /// Event kind.
    pub kind: String,
    /// Serialized, redacted payload.
    pub payload: String,
    /// RFC 3339 timestamp.
    pub created_at: String,
}

/// Most events one replay response returns.
///
/// A run may persist up to 50,000 events; returning them all would build a
/// multi-megabyte JSON body and exhaust the client's memory. The timeline only
/// renders the newest 2,000 anyway, so the replay returns that window.
pub const REPLAY_LIMIT: i64 = 2_000;

/// One event row read back for replay.
#[derive(Debug)]
pub struct RunEventRow {
    /// Run the event belongs to.
    pub run_id: String,
    /// Dense per-run sequence number.
    pub seq: i64,
    /// Event kind.
    pub kind: String,
    /// Serialized payload.
    pub payload: String,
    /// RFC 3339 timestamp.
    pub created_at: String,
}

impl<'r> sqlx::from_row::FromRow<'r, SqliteRow> for RunEventRow {
    fn from_row(row: &'r SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            run_id: row.try_get("run_id")?,
            seq: row.try_get("seq")?,
            kind: row.try_get("kind")?,
            payload: row.try_get("payload")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

/// Inserts a batch of events for one run in one transaction.
///
/// `INSERT OR IGNORE` keeps retries idempotent. Sequence allocation happens in
/// the event writer, so a conflict means the same batch was already stored.
pub async fn append_batch(
    pool: &DatabasePool,
    tenant: TenantId,
    events: &[NewRunEvent],
) -> Result<(), AppError> {
    if events.is_empty() {
        return Ok(());
    }

    crate::platform::db::with_write_tx(pool, move |tx| {
        let events = events.to_vec();
        Box::pin(async move {
            let conn = &mut **tx;
            for event in &events {
                query(
                    "INSERT OR IGNORE INTO run_event \
                     (tenant_id, run_id, seq, kind, payload, created_at) \
                     VALUES (?, ?, ?, ?, ?, ?)",
                )
                .bind(tenant.to_string())
                .bind(&event.run_id)
                .bind(event.seq)
                .bind(&event.kind)
                .bind(&event.payload)
                .bind(&event.created_at)
                .execute(&mut *conn)
                .await?;
            }
            Ok(())
        })
    })
    .await
}

/// Lists the newest `limit` events after `after_seq`, oldest first.
///
/// The inner query takes the newest rows so an initial replay of a long run
/// starts at the end; the outer ordering keeps the API contract (ascending
/// `seq`) that the timeline relies on.
pub async fn list_after(
    pool: &DatabasePool,
    tenant: TenantId,
    run_id: &str,
    after_seq: i64,
    limit: i64,
) -> Result<Vec<RunEventRow>, sqlx::Error> {
    query_as::<_, RunEventRow>(
        "SELECT run_id, seq, kind, payload, created_at FROM (\
           SELECT run_id, seq, kind, payload, created_at FROM run_event \
           WHERE tenant_id = ? AND run_id = ? AND seq > ? \
           ORDER BY seq DESC LIMIT ?\
         ) ORDER BY seq ASC",
    )
    .bind(tenant.to_string())
    .bind(run_id)
    .bind(after_seq)
    .bind(limit.max(1))
    .fetch_all(pool)
    .await
}
