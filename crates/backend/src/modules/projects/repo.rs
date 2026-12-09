//! Tenant-guarded SQL and row mapping for projects.

use sqlx::{query::query, query_as::query_as, query_scalar::query_scalar, row::Row};
use sqlx_sqlite::{SqliteConnection, SqliteRow};

use crate::{
    modules::projects::dto::Project,
    platform::{db::DatabasePool, tenant::TenantId},
};

/// One project row as selected by the queries below.
#[derive(Debug)]
pub struct ProjectRow {
    /// Project identifier.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Display name.
    pub name: String,
    /// Hex color.
    pub color: String,
    /// Whether this is the tenant's default project.
    pub is_default: i64,
    /// Creation timestamp.
    pub created_at: String,
}

impl<'r> sqlx::from_row::FromRow<'r, SqliteRow> for ProjectRow {
    fn from_row(row: &'r SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            tenant_id: row.try_get("tenant_id")?,
            name: row.try_get("name")?,
            color: row.try_get("color")?,
            is_default: row.try_get("is_default")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

/// Maps a raw row into the API representation.
pub fn row_to_project(row: ProjectRow) -> Project {
    Project {
        id: row.id,
        tenant_id: row.tenant_id,
        name: row.name,
        color: row.color,
        is_default: row.is_default != 0,
        created_at: row.created_at,
    }
}

const PROJECT_COLUMNS: &str = "id, tenant_id, name, color, is_default, created_at";

fn select_one() -> String {
    format!("SELECT {PROJECT_COLUMNS} FROM project WHERE tenant_id = ? AND id = ?")
}

fn update_returning() -> String {
    format!(
        "UPDATE project SET name = ?, color = ? \
         WHERE tenant_id = ? AND id = ? \
         RETURNING {PROJECT_COLUMNS}"
    )
}

/// Lists every project of the tenant, default first, then by creation order.
pub async fn list(pool: &DatabasePool, tenant: TenantId) -> Result<Vec<ProjectRow>, sqlx::Error> {
    let sql = format!(
        "SELECT {PROJECT_COLUMNS} FROM project \
         WHERE tenant_id = ? \
         ORDER BY is_default DESC, created_at ASC, id ASC"
    );
    query_as::<_, ProjectRow>(&sql)
        .bind(tenant.to_string())
        .fetch_all(pool)
        .await
}

/// Loads one project scoped to the tenant.
pub async fn get(
    pool: &DatabasePool,
    tenant: TenantId,
    id: &str,
) -> Result<Option<ProjectRow>, sqlx::Error> {
    query_as::<_, ProjectRow>(&select_one())
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Loads one project on a transaction connection.
pub async fn get_in(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<Option<ProjectRow>, sqlx::Error> {
    query_as::<_, ProjectRow>(&select_one())
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Returns whether `id` names a project of the tenant.
pub async fn exists(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<bool, sqlx::Error> {
    let found =
        query_scalar::<_, i64>("SELECT 1 FROM project WHERE tenant_id = ? AND id = ? LIMIT 1")
            .bind(tenant.to_string())
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?;

    Ok(found.is_some())
}

/// Returns which of `ids` exist for the tenant.
pub async fn existing_project_ids(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    ids: &[String],
) -> Result<std::collections::HashSet<String>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(std::collections::HashSet::new());
    }

    let mut builder: sqlx::query_builder::QueryBuilder<'_, sqlx_sqlite::Sqlite> =
        sqlx::query_builder::QueryBuilder::new("SELECT id FROM project WHERE tenant_id = ");
    builder.push_bind(tenant.to_string());
    builder.push(" AND id IN (");
    let mut separated = builder.separated(", ");
    for id in ids {
        separated.push_bind(id.clone());
    }
    builder.push(")");

    let rows = builder
        .build_query_scalar::<String>()
        .fetch_all(&mut *conn)
        .await?;
    Ok(rows.into_iter().collect())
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
                "SELECT 1 FROM project WHERE tenant_id = ? AND name = ? AND id <> ?",
            )
            .bind(tenant.to_string())
            .bind(name)
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?
        }
        None => {
            query_scalar::<_, i64>("SELECT 1 FROM project WHERE tenant_id = ? AND name = ?")
                .bind(tenant.to_string())
                .bind(name)
                .fetch_optional(&mut *conn)
                .await?
        }
    };

    Ok(found.is_some())
}

/// Counts every project of the tenant.
pub async fn count(conn: &mut SqliteConnection, tenant: TenantId) -> Result<i64, sqlx::Error> {
    query_scalar::<_, i64>("SELECT COUNT(*) FROM project WHERE tenant_id = ?")
        .bind(tenant.to_string())
        .fetch_one(&mut *conn)
        .await
}

/// Counts every issue (archived included) assigned to one project.
pub async fn count_issues(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    project_id: &str,
) -> Result<i64, sqlx::Error> {
    query_scalar::<_, i64>("SELECT COUNT(*) FROM issue WHERE tenant_id = ? AND project_id = ?")
        .bind(tenant.to_string())
        .bind(project_id)
        .fetch_one(&mut *conn)
        .await
}

/// Returns the tenant's default project identifier, if one exists.
pub async fn default_project_id(
    conn: &mut SqliteConnection,
    tenant: TenantId,
) -> Result<Option<String>, sqlx::Error> {
    query_scalar::<_, String>(
        "SELECT id FROM project WHERE tenant_id = ? AND is_default = 1 LIMIT 1",
    )
    .bind(tenant.to_string())
    .fetch_optional(&mut *conn)
    .await
}

/// Returns the tenant's oldest project identifier, if any.
pub async fn first_project_id(
    conn: &mut SqliteConnection,
    tenant: TenantId,
) -> Result<Option<String>, sqlx::Error> {
    query_scalar::<_, String>(
        "SELECT id FROM project WHERE tenant_id = ? \
         ORDER BY created_at ASC, id ASC LIMIT 1",
    )
    .bind(tenant.to_string())
    .fetch_optional(&mut *conn)
    .await
}

/// Marks one project as the tenant's default.
pub async fn mark_default(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<(), sqlx::Error> {
    query("UPDATE project SET is_default = 1 WHERE tenant_id = ? AND id = ?")
        .bind(tenant.to_string())
        .bind(id)
        .execute(&mut *conn)
        .await?;

    Ok(())
}

/// Inserts a new project inside a write transaction.
#[allow(clippy::too_many_arguments)]
pub async fn insert(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    name: &str,
    color: &str,
    is_default: bool,
    now: &str,
) -> Result<(), sqlx::Error> {
    query(
        "INSERT INTO project (id, tenant_id, name, color, is_default, created_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(tenant.to_string())
    .bind(name)
    .bind(color)
    .bind(i64::from(is_default))
    .bind(now)
    .execute(&mut *conn)
    .await?;

    Ok(())
}

/// Applies a PATCH to one project, returning the updated row.
pub async fn update(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    name: &str,
    color: &str,
) -> Result<Option<ProjectRow>, sqlx::Error> {
    query_as::<_, ProjectRow>(&update_returning())
        .bind(name)
        .bind(color)
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Deletes one project inside a write transaction.
pub async fn delete(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<(), sqlx::Error> {
    query("DELETE FROM project WHERE tenant_id = ? AND id = ?")
        .bind(tenant.to_string())
        .bind(id)
        .execute(&mut *conn)
        .await?;

    Ok(())
}
