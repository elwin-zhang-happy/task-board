//! Tenant-guarded SQL and row mapping for agents.

use sqlx::{query::query, query_as::query_as, query_scalar::query_scalar, row::Row};
use sqlx_sqlite::{SqliteConnection, SqliteRow};

use crate::{
    modules::agents::dto::Agent,
    platform::{db::DatabasePool, tenant::TenantId},
};

/// One agent row as selected by the queries below.
#[derive(Debug)]
pub struct AgentRow {
    /// Agent identifier.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Display name.
    pub name: String,
    /// Runtime identifier.
    pub runtime: String,
    /// Optional model.
    pub model: Option<String>,
    /// Absolute repository path.
    pub repo_path: String,
    /// Permission mode.
    pub permission_mode: String,
    /// Optional turn limit.
    pub max_turns: Option<i64>,
    /// Wall-clock limit per run.
    pub timeout_secs: i64,
    /// Concurrent-run limit.
    pub concurrency: i64,
    /// Optional budget cap.
    pub max_budget_usd: Option<f64>,
    /// Resolved CLI path.
    pub cli_path: Option<String>,
    /// Whether runs may be started.
    pub enabled: bool,
    /// Creation timestamp.
    pub created_at: String,
    /// Last update timestamp.
    pub updated_at: String,
}

impl<'r> sqlx::from_row::FromRow<'r, SqliteRow> for AgentRow {
    fn from_row(row: &'r SqliteRow) -> Result<Self, sqlx::Error> {
        let enabled: i64 = row.try_get("enabled")?;
        Ok(Self {
            id: row.try_get("id")?,
            tenant_id: row.try_get("tenant_id")?,
            name: row.try_get("name")?,
            runtime: row.try_get("runtime")?,
            model: row.try_get("model")?,
            repo_path: row.try_get("repo_path")?,
            permission_mode: row.try_get("permission_mode")?,
            max_turns: row.try_get("max_turns")?,
            timeout_secs: row.try_get("timeout_secs")?,
            concurrency: row.try_get("concurrency")?,
            max_budget_usd: row.try_get("max_budget_usd")?,
            cli_path: row.try_get("cli_path")?,
            enabled: enabled != 0,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

/// Maps a raw row into the API representation.
pub fn row_to_agent(row: AgentRow) -> Agent {
    Agent {
        id: row.id,
        tenant_id: row.tenant_id,
        name: row.name,
        runtime: row.runtime,
        model: row.model,
        repo_path: row.repo_path,
        permission_mode: row.permission_mode,
        max_turns: row.max_turns,
        timeout_secs: row.timeout_secs,
        concurrency: row.concurrency,
        max_budget_usd: row.max_budget_usd,
        cli_path: row.cli_path,
        cli_available: false,
        enabled: row.enabled,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

const SELECT_AGENT: &str = "\
SELECT id, tenant_id, name, runtime, model, repo_path, permission_mode, max_turns, \
       timeout_secs, concurrency, max_budget_usd, cli_path, enabled, created_at, updated_at \
FROM agent WHERE tenant_id = ? AND id = ?";

const LIST_AGENTS: &str = "\
SELECT id, tenant_id, name, runtime, model, repo_path, permission_mode, max_turns, \
       timeout_secs, concurrency, max_budget_usd, cli_path, enabled, created_at, updated_at \
FROM agent WHERE tenant_id = ? ORDER BY name COLLATE NOCASE ASC, id ASC";

const UPDATE_RETURNING: &str = "\
UPDATE agent SET name = ?, runtime = ?, model = ?, repo_path = ?, permission_mode = ?, \
       max_turns = ?, timeout_secs = ?, concurrency = ?, max_budget_usd = ?, cli_path = ?, \
       enabled = ?, updated_at = ? \
WHERE tenant_id = ? AND id = ? \
RETURNING id, tenant_id, name, runtime, model, repo_path, permission_mode, max_turns, \
          timeout_secs, concurrency, max_budget_usd, cli_path, enabled, created_at, updated_at";

/// Lists every agent of the tenant, ordered by name.
pub async fn list(pool: &DatabasePool, tenant: TenantId) -> Result<Vec<AgentRow>, sqlx::Error> {
    query_as::<_, AgentRow>(LIST_AGENTS)
        .bind(tenant.to_string())
        .fetch_all(pool)
        .await
}

/// Loads one agent scoped to the tenant.
pub async fn get(
    pool: &DatabasePool,
    tenant: TenantId,
    id: &str,
) -> Result<Option<AgentRow>, sqlx::Error> {
    query_as::<_, AgentRow>(SELECT_AGENT)
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Loads one agent on a transaction connection.
pub async fn get_in(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<Option<AgentRow>, sqlx::Error> {
    query_as::<_, AgentRow>(SELECT_AGENT)
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Inserts a new agent inside a write transaction.
#[allow(clippy::too_many_arguments)]
pub async fn insert(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    agent: &Agent,
) -> Result<(), sqlx::Error> {
    query(
        "INSERT INTO agent \
         (id, tenant_id, name, runtime, model, repo_path, permission_mode, max_turns, \
          timeout_secs, concurrency, max_budget_usd, cli_path, enabled, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&agent.id)
    .bind(tenant.to_string())
    .bind(&agent.name)
    .bind(&agent.runtime)
    .bind(&agent.model)
    .bind(&agent.repo_path)
    .bind(&agent.permission_mode)
    .bind(agent.max_turns)
    .bind(agent.timeout_secs)
    .bind(agent.concurrency)
    .bind(agent.max_budget_usd)
    .bind(&agent.cli_path)
    .bind(i64::from(agent.enabled))
    .bind(&agent.created_at)
    .bind(&agent.updated_at)
    .execute(&mut *conn)
    .await?;

    Ok(())
}

/// Applies an update to one agent, returning the updated row.
pub async fn update(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    agent: &Agent,
) -> Result<Option<AgentRow>, sqlx::Error> {
    query_as::<_, AgentRow>(UPDATE_RETURNING)
        .bind(&agent.name)
        .bind(&agent.runtime)
        .bind(&agent.model)
        .bind(&agent.repo_path)
        .bind(&agent.permission_mode)
        .bind(agent.max_turns)
        .bind(agent.timeout_secs)
        .bind(agent.concurrency)
        .bind(agent.max_budget_usd)
        .bind(&agent.cli_path)
        .bind(i64::from(agent.enabled))
        .bind(&agent.updated_at)
        .bind(tenant.to_string())
        .bind(&agent.id)
        .fetch_optional(&mut *conn)
        .await
}

/// Stores a freshly resolved CLI path for one agent.
pub async fn update_cli_path(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    cli_path: Option<&str>,
    now: &str,
) -> Result<(), sqlx::Error> {
    query("UPDATE agent SET cli_path = ?, updated_at = ? WHERE tenant_id = ? AND id = ?")
        .bind(cli_path)
        .bind(now)
        .bind(tenant.to_string())
        .bind(id)
        .execute(&mut *conn)
        .await?;

    Ok(())
}

/// Deletes one agent inside a write transaction.
pub async fn delete(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<(), sqlx::Error> {
    query("DELETE FROM agent WHERE tenant_id = ? AND id = ?")
        .bind(tenant.to_string())
        .bind(id)
        .execute(&mut *conn)
        .await?;

    Ok(())
}

/// One enabled agent that should be probed at startup.
#[derive(Debug)]
pub struct ProbeTarget {
    /// Agent identifier.
    pub id: String,
    /// Owning tenant; parsed back into a [`TenantId`] by the caller.
    pub tenant_id: String,
}

/// Lists every enabled agent across tenants for the startup probe.
pub async fn list_enabled(pool: &DatabasePool) -> Result<Vec<ProbeTarget>, sqlx::Error> {
    let rows = query("SELECT id, tenant_id FROM agent WHERE enabled = 1 ORDER BY tenant_id, name")
        .fetch_all(pool)
        .await?;
    rows.into_iter()
        .map(|row| {
            Ok(ProbeTarget {
                id: row.try_get("id")?,
                tenant_id: row.try_get("tenant_id")?,
            })
        })
        .collect()
}

/// Returns whether the tenant has a queued or running run for this agent.
///
/// The `run` table is owned by V1.1-02; until that migration lands there is
/// nothing to check, so a missing table means "no active runs".
pub async fn has_active_runs(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    agent_id: &str,
) -> Result<bool, sqlx::Error> {
    let table =
        query_scalar::<_, i64>("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'run'")
            .fetch_optional(&mut *conn)
            .await?;

    if table.is_none() {
        return Ok(false);
    }

    let active = query_scalar::<_, i64>(
        "SELECT 1 FROM run \
         WHERE tenant_id = ? AND agent_id = ? AND status IN ('queued', 'running') LIMIT 1",
    )
    .bind(tenant.to_string())
    .bind(agent_id)
    .fetch_optional(&mut *conn)
    .await?;

    Ok(active.is_some())
}

/// Returns whether the tenant has any run, active or historical, for this
/// agent.
///
/// `run.agent_id` is a foreign key, so an agent with history cannot be deleted;
/// the service reports that as a conflict instead of letting SQLite fail.
pub async fn has_runs(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    agent_id: &str,
) -> Result<bool, sqlx::Error> {
    let table =
        query_scalar::<_, i64>("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'run'")
            .fetch_optional(&mut *conn)
            .await?;

    if table.is_none() {
        return Ok(false);
    }

    let any =
        query_scalar::<_, i64>("SELECT 1 FROM run WHERE tenant_id = ? AND agent_id = ? LIMIT 1")
            .bind(tenant.to_string())
            .bind(agent_id)
            .fetch_optional(&mut *conn)
            .await?;

    Ok(any.is_some())
}
