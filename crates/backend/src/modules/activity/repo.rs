//! Tenant-guarded SQL for the issue activity log.

use sqlx::{query::query, query_as::query_as, query_scalar::query_scalar, row::Row};
use sqlx_sqlite::{SqliteConnection, SqliteRow};

use crate::platform::tenant::TenantId;

/// One activity row as selected by the queries below.
#[derive(Debug)]
pub struct ActivityRow {
    /// Activity identifier.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Issue the activity belongs to.
    pub issue_id: String,
    /// Kind of activity.
    pub kind: String,
    /// Serialized JSON payload.
    pub payload: String,
    /// Creation timestamp.
    pub created_at: String,
}

impl<'r> sqlx::from_row::FromRow<'r, SqliteRow> for ActivityRow {
    fn from_row(row: &'r SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            tenant_id: row.try_get("tenant_id")?,
            issue_id: row.try_get("issue_id")?,
            kind: row.try_get("kind")?,
            payload: row.try_get("payload")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

const SELECT_LIST: &str = "\
SELECT id, tenant_id, issue_id, kind, payload, created_at \
FROM issue_activity WHERE tenant_id = ? AND issue_id = ? \
ORDER BY created_at ASC, id ASC";

/// Reports whether an issue exists for the tenant, archived or not.
pub async fn issue_exists(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    issue_id: &str,
) -> Result<bool, sqlx::Error> {
    let found =
        query_scalar::<_, i64>("SELECT 1 FROM issue WHERE tenant_id = ?1 AND id = ?2 LIMIT 1")
            .bind(tenant.to_string())
            .bind(issue_id)
            .fetch_optional(&mut *conn)
            .await?;

    Ok(found.is_some())
}

/// Appends one activity row inside a write transaction.
pub async fn insert(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    issue_id: &str,
    kind: &str,
    payload: &str,
    now: &str,
) -> Result<(), sqlx::Error> {
    query(
        "INSERT INTO issue_activity (id, tenant_id, issue_id, kind, payload, created_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(tenant.to_string())
    .bind(issue_id)
    .bind(kind)
    .bind(payload)
    .bind(now)
    .execute(&mut *conn)
    .await?;

    Ok(())
}

/// Lists the activity of one issue, oldest first.
pub async fn list(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    issue_id: &str,
) -> Result<Vec<ActivityRow>, sqlx::Error> {
    query_as::<_, ActivityRow>(SELECT_LIST)
        .bind(tenant.to_string())
        .bind(issue_id)
        .fetch_all(&mut *conn)
        .await
}
