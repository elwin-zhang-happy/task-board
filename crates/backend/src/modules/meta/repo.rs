//! Tenant-guarded repository functions for system metadata.

use crate::platform::{db::DatabasePool, tenant::TenantId};
use serde::Serialize;
use sqlx::query_as::query_as;

/// Tenant identity exposed by `/api/meta`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TenantInfo {
    /// Tenant UUID.
    pub id: String,
    /// Human-readable tenant name.
    pub name: String,
}

/// A fixed workflow status exposed by `/api/meta`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct StatusDefinition {
    /// Stable status key used by issues and move requests.
    pub key: String,
    /// Human-readable label.
    pub name: String,
    /// Hex color displayed by clients.
    pub color: String,
    /// Workflow category used for rollups.
    pub category: String,
    /// Display and board-column order.
    pub position: i64,
    /// Whether the status is supplied by the system.
    pub is_system: bool,
}

/// Loads the tenant row used by `/api/meta`.
///
/// Returns `None` when the tenant does not exist.
pub async fn get_tenant(
    pool: &DatabasePool,
    tenant: TenantId,
) -> Result<Option<TenantInfo>, sqlx::Error> {
    let row = query_as::<_, (String, String)>("SELECT id, name FROM tenant WHERE id = ?1")
        .bind(tenant.to_string())
        .fetch_optional(pool)
        .await?;

    Ok(row.map(|(id, name)| TenantInfo { id, name }))
}

/// Lists all fixed statuses for an existing tenant.
///
/// `status_def` is system-level and intentionally has no `tenant_id`, but the
/// tenant parameter keeps repository access tenant-scoped and returns no rows
/// when the tenant does not exist.
pub async fn list_statuses(
    pool: &DatabasePool,
    tenant: TenantId,
) -> Result<Vec<StatusDefinition>, sqlx::Error> {
    let rows = query_as::<_, (String, String, String, String, i64, i64)>(
        r#"
SELECT
    status_def.key,
    status_def.name,
    status_def.color,
    status_def.category,
    status_def.position,
    status_def.is_system
FROM status_def
WHERE EXISTS (
    SELECT 1 FROM tenant WHERE tenant.id = ?1
)
ORDER BY status_def.position
"#,
    )
    .bind(tenant.to_string())
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(
            |(key, name, color, category, position, is_system)| StatusDefinition {
                key,
                name,
                color,
                category,
                position,
                is_system: is_system != 0,
            },
        )
        .collect())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::platform::{db::initialize_database, tenant::LOCAL_TENANT_ID};

    async fn database() -> (TempDir, DatabasePool) {
        let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
        let database_path = temp_dir.path().join("lighthouse-task-board.db");
        let database_url = format!("sqlite://{}", database_path.display());
        let pool = initialize_database(&database_url)
            .await
            .expect("database should initialize");
        (temp_dir, pool)
    }

    #[tokio::test]
    async fn lists_seven_statuses_in_board_order() {
        let (_temp_dir, pool) = database().await;
        let statuses = list_statuses(&pool, LOCAL_TENANT_ID)
            .await
            .expect("statuses should load");

        assert_eq!(statuses.len(), 7);
        assert_eq!(statuses[0].key, "backlog");
        assert_eq!(statuses[6].key, "cancelled");
        assert!(statuses.iter().all(|status| status.is_system));
        pool.close().await;
    }

    #[tokio::test]
    async fn missing_tenant_returns_no_statuses() {
        let (_temp_dir, pool) = database().await;
        let missing_tenant = "00000000-0000-0000-0000-000000000002"
            .parse::<TenantId>()
            .expect("tenant UUID should parse");

        let statuses = list_statuses(&pool, missing_tenant)
            .await
            .expect("tenant-scoped query should succeed");

        assert!(statuses.is_empty());
        pool.close().await;
    }
}
