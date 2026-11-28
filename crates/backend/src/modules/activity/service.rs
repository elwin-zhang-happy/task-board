//! Business rules for reading and recording issue activity.

use serde_json::Value;
use sqlx_sqlite::SqliteConnection;
use uuid::Uuid;

use crate::{
    AppState,
    modules::activity::{
        dto::{Activity, ActivityList},
        repo,
    },
    platform::{error::AppError, tenant::TenantId},
};

/// Records one activity entry inside the caller's write transaction.
///
/// Callers pass a payload describing the change; the log is written by the
/// service that performs the write, never reported by the client.
pub async fn record(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    issue_id: &str,
    kind: &str,
    payload: Value,
    now: &str,
) -> Result<(), AppError> {
    let payload = serde_json::to_string(&payload)
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    let id = Uuid::now_v7().to_string();

    repo::insert(conn, tenant, &id, issue_id, kind, &payload, now).await?;
    Ok(())
}

/// Lists the activity of one issue.
///
/// The issue must belong to the tenant; a cross-tenant id is indistinguishable
/// from a missing one and returns `404`.
pub async fn list(
    state: &AppState,
    tenant: TenantId,
    issue_id: &str,
) -> Result<ActivityList, AppError> {
    let mut conn = state.pool.acquire().await?;
    if !repo::issue_exists(&mut conn, tenant, issue_id).await? {
        return Err(AppError::NotFound { resource: "issue" });
    }

    let rows = repo::list(&mut conn, tenant, issue_id).await?;
    let items = rows
        .into_iter()
        .map(|row| {
            let payload = serde_json::from_str(&row.payload).unwrap_or_else(|error| {
                tracing::warn!(%error, activity_id = %row.id, "activity payload is not valid JSON");
                Value::Object(Default::default())
            });
            Activity {
                id: row.id,
                tenant_id: row.tenant_id,
                issue_id: row.issue_id,
                kind: row.kind,
                payload,
                created_at: row.created_at,
            }
        })
        .collect::<Vec<_>>();
    let total = items.len() as i64;

    Ok(ActivityList { items, total })
}
