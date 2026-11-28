//! Tenant-guarded SQL and row mapping for labels.

use sqlx::{query::query, query_as::query_as, query_scalar::query_scalar, row::Row};
use sqlx_sqlite::{SqliteConnection, SqliteRow};

use crate::{
    modules::labels::dto::Label,
    platform::{db::DatabasePool, tenant::TenantId},
};

/// One label row as selected by the queries below.
#[derive(Debug)]
pub struct LabelRow {
    /// Label identifier.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Display name.
    pub name: String,
    /// Hex color.
    pub color: String,
    /// Creation timestamp.
    pub created_at: String,
}

impl<'r> sqlx::from_row::FromRow<'r, SqliteRow> for LabelRow {
    fn from_row(row: &'r SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            tenant_id: row.try_get("tenant_id")?,
            name: row.try_get("name")?,
            color: row.try_get("color")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

/// Maps a raw row into the API representation.
pub fn row_to_label(row: LabelRow) -> Label {
    Label {
        id: row.id,
        tenant_id: row.tenant_id,
        name: row.name,
        color: row.color,
        created_at: row.created_at,
    }
}

const SELECT_LABEL: &str =
    "SELECT id, tenant_id, name, color, created_at FROM label WHERE tenant_id = ? AND id = ?";

const LIST_LABELS: &str = "\
SELECT id, tenant_id, name, color, created_at FROM label \
WHERE tenant_id = ? ORDER BY name COLLATE NOCASE ASC, id ASC";

const UPDATE_RETURNING: &str = "\
UPDATE label SET name = ?, color = ? WHERE tenant_id = ? AND id = ? \
RETURNING id, tenant_id, name, color, created_at";

/// Lists every label of the tenant, ordered by name.
pub async fn list(pool: &DatabasePool, tenant: TenantId) -> Result<Vec<LabelRow>, sqlx::Error> {
    query_as::<_, LabelRow>(LIST_LABELS)
        .bind(tenant.to_string())
        .fetch_all(pool)
        .await
}

/// Loads one label scoped to the tenant.
pub async fn get(
    pool: &DatabasePool,
    tenant: TenantId,
    id: &str,
) -> Result<Option<LabelRow>, sqlx::Error> {
    query_as::<_, LabelRow>(SELECT_LABEL)
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Loads one label on a transaction connection.
pub async fn get_in(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<Option<LabelRow>, sqlx::Error> {
    query_as::<_, LabelRow>(SELECT_LABEL)
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Returns whether the tenant already uses `name`, optionally ignoring one id.
pub async fn name_taken(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    name: &str,
    exclude_id: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let found = match exclude_id {
        Some(id) => {
            query_scalar::<_, i64>(
                "SELECT 1 FROM label WHERE tenant_id = ? AND name = ? AND id <> ?",
            )
            .bind(tenant.to_string())
            .bind(name)
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?
        }
        None => {
            query_scalar::<_, i64>("SELECT 1 FROM label WHERE tenant_id = ? AND name = ?")
                .bind(tenant.to_string())
                .bind(name)
                .fetch_optional(&mut *conn)
                .await?
        }
    };

    Ok(found.is_some())
}

/// Inserts a new label inside a write transaction.
pub async fn insert(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    name: &str,
    color: &str,
    now: &str,
) -> Result<(), sqlx::Error> {
    query("INSERT INTO label (id, tenant_id, name, color, created_at) VALUES (?, ?, ?, ?, ?)")
        .bind(id)
        .bind(tenant.to_string())
        .bind(name)
        .bind(color)
        .bind(now)
        .execute(&mut *conn)
        .await?;

    Ok(())
}

/// Applies a PATCH to one label, returning the updated row.
pub async fn update(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    name: &str,
    color: &str,
) -> Result<Option<LabelRow>, sqlx::Error> {
    query_as::<_, LabelRow>(UPDATE_RETURNING)
        .bind(name)
        .bind(color)
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Deletes every task association pointing at the label.
///
/// The schema also cascades these rows, but the cleanup is explicit so a
/// schema change that drops the cascade cannot leave dangling links behind.
pub async fn delete_issue_links(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    label_id: &str,
) -> Result<(), sqlx::Error> {
    query("DELETE FROM issue_label WHERE tenant_id = ? AND label_id = ?")
        .bind(tenant.to_string())
        .bind(label_id)
        .execute(&mut *conn)
        .await?;

    Ok(())
}

/// Deletes one label inside a write transaction.
pub async fn delete(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<(), sqlx::Error> {
    query("DELETE FROM label WHERE tenant_id = ? AND id = ?")
        .bind(tenant.to_string())
        .bind(id)
        .execute(&mut *conn)
        .await?;

    Ok(())
}
