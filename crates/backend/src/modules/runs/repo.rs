//! Tenant-guarded SQL and row mapping for runs.

use sqlx::{query::query, query_as::query_as, query_scalar::query_scalar, row::Row};
use sqlx_sqlite::{SqliteConnection, SqliteRow};

use crate::{
    modules::runs::dto::Run,
    platform::{db::DatabasePool, tenant::TenantId},
};

/// One run row as selected by the queries below.
#[derive(Clone, Debug)]
pub struct RunRow {
    /// Run identifier.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Issue the run belongs to.
    pub issue_id: String,
    /// Run whose session this run resumes, when it is a follow-up.
    pub parent_run_id: Option<String>,
    /// Agent configured for the run.
    pub agent_id: String,
    /// Current status.
    pub status: String,
    /// 1-based position among the agent's queued runs; `null` unless queued.
    pub queue_position: Option<i64>,
    /// Issue snapshot used as the prompt.
    pub prompt: String,
    /// Issue status captured when the run was triggered.
    pub previous_status: Option<String>,
    /// Issue revision snapshot.
    pub issue_revision: i64,
    /// CLI session identifier.
    pub session_id: Option<String>,
    /// Worktree path.
    pub worktree_path: Option<String>,
    /// Git branch.
    pub branch: Option<String>,
    /// Process exit code.
    pub exit_code: Option<i64>,
    /// Machine-readable failure code.
    pub error_code: Option<String>,
    /// Human-readable failure message.
    pub error_message: Option<String>,
    /// Cost reported by the runtime.
    pub cost_usd: Option<f64>,
    /// When cancellation was requested.
    pub cancel_requested_at: Option<String>,
    /// When the run started.
    pub started_at: Option<String>,
    /// When the run ended.
    pub ended_at: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Last update timestamp.
    pub updated_at: String,
}

impl<'r> sqlx::from_row::FromRow<'r, SqliteRow> for RunRow {
    fn from_row(row: &'r SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            tenant_id: row.try_get("tenant_id")?,
            issue_id: row.try_get("issue_id")?,
            parent_run_id: row.try_get("parent_run_id")?,
            agent_id: row.try_get("agent_id")?,
            status: row.try_get("status")?,
            queue_position: row.try_get("queue_position").unwrap_or(None),
            prompt: row.try_get("prompt")?,
            previous_status: row.try_get("previous_status")?,
            issue_revision: row.try_get("issue_revision")?,
            session_id: row.try_get("session_id")?,
            worktree_path: row.try_get("worktree_path")?,
            branch: row.try_get("branch")?,
            exit_code: row.try_get("exit_code")?,
            error_code: row.try_get("error_code")?,
            error_message: row.try_get("error_message")?,
            cost_usd: row.try_get("cost_usd")?,
            cancel_requested_at: row.try_get("cancel_requested_at")?,
            started_at: row.try_get("started_at")?,
            ended_at: row.try_get("ended_at")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

/// Maps a raw row into the API representation.
pub fn row_to_run(row: RunRow) -> Run {
    Run {
        id: row.id,
        tenant_id: row.tenant_id,
        issue_id: row.issue_id,
        parent_run_id: row.parent_run_id,
        agent_id: row.agent_id,
        status: row.status,
        queue_position: row.queue_position,
        prompt: row.prompt,
        previous_status: row.previous_status,
        issue_revision: row.issue_revision,
        session_id: row.session_id,
        worktree_path: row.worktree_path,
        branch: row.branch,
        exit_code: row.exit_code,
        error_code: row.error_code,
        error_message: row.error_message,
        cost_usd: row.cost_usd,
        cancel_requested_at: row.cancel_requested_at,
        started_at: row.started_at,
        ended_at: row.ended_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

/// An issue snapshot read while triggering or starting a run.
#[derive(Debug)]
pub struct RunIssue {
    /// Issue identifier.
    pub id: String,
    /// Tenant-local number.
    pub number: i64,
    /// Title.
    pub title: String,
    /// Description.
    pub description: String,
    /// Current workflow status.
    pub status: String,
    /// Optimistic concurrency revision.
    pub revision: i64,
    /// Archival timestamp, when archived.
    pub archived_at: Option<String>,
}

/// Values required to insert a queued run.
pub struct NewRun<'a> {
    /// Pre-generated run UUID.
    pub id: &'a str,
    /// Issue the run belongs to.
    pub issue_id: &'a str,
    /// Agent configured for the run.
    pub agent_id: &'a str,
    /// Session to resume, copied from the parent run for a follow-up.
    pub session_id: Option<&'a str>,
    /// Worktree to reuse, copied from the parent run for a follow-up.
    pub worktree_path: Option<&'a str>,
    /// Branch to reuse, copied from the parent run for a follow-up.
    pub branch: Option<&'a str>,
    /// Parent run when this run continues an existing session.
    pub parent_run_id: Option<&'a str>,
    /// Issue snapshot used as the prompt.
    pub prompt: &'a str,
    /// Issue status captured at trigger time.
    pub previous_status: &'a str,
    /// Issue revision captured at trigger time.
    pub issue_revision: i64,
    /// RFC 3339 timestamp for `created_at` and `updated_at`.
    pub now: &'a str,
}

/// Values applied when a running run reaches a terminal status.
pub struct FinishRun<'a> {
    /// Terminal status.
    pub status: &'a str,
    /// Process exit code.
    pub exit_code: Option<i64>,
    /// Machine-readable failure code.
    pub error_code: Option<&'a str>,
    /// Human-readable failure message.
    pub error_message: Option<&'a str>,
    /// Cost reported by the runtime.
    pub cost_usd: Option<f64>,
    /// CLI session identifier.
    pub session_id: Option<&'a str>,
    /// Worktree path.
    pub worktree_path: Option<&'a str>,
    /// Git branch.
    pub branch: Option<&'a str>,
    /// RFC 3339 terminal timestamp.
    pub now: &'a str,
}

const SELECT_RUN: &str = "\
SELECT id, tenant_id, issue_id, parent_run_id, agent_id, status, prompt, previous_status, issue_revision, \
       session_id, worktree_path, branch, exit_code, error_code, error_message, cost_usd, \
       cancel_requested_at, started_at, ended_at, created_at, updated_at \
FROM run WHERE tenant_id = ? AND id = ?";

const RETURNING_RUN: &str = "\
RETURNING id, tenant_id, issue_id, parent_run_id, agent_id, status, prompt, previous_status, issue_revision, \
          session_id, worktree_path, branch, exit_code, error_code, error_message, cost_usd, \
          cancel_requested_at, started_at, ended_at, created_at, updated_at";

const SELECT_QUEUED: &str = "\
SELECT id, tenant_id, issue_id, parent_run_id, agent_id, status, prompt, previous_status, issue_revision, \
       session_id, worktree_path, branch, exit_code, error_code, error_message, cost_usd, \
       cancel_requested_at, started_at, ended_at, created_at, updated_at \
FROM run WHERE status = 'queued' ORDER BY created_at ASC, id ASC";

const SELECT_RUNNING: &str = "\
SELECT id, tenant_id, issue_id, parent_run_id, agent_id, status, prompt, previous_status, issue_revision, \
       session_id, worktree_path, branch, exit_code, error_code, error_message, cost_usd, \
       cancel_requested_at, started_at, ended_at, created_at, updated_at \
FROM run WHERE status = 'running' ORDER BY created_at ASC, id ASC";

/// Inserts one queued run inside a write transaction.
pub async fn insert(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    new: &NewRun<'_>,
) -> Result<(), sqlx::Error> {
    query(
        "INSERT INTO run \
         (id, tenant_id, issue_id, parent_run_id, agent_id, status, prompt, previous_status, \
          issue_revision, session_id, worktree_path, branch, exit_code, error_code, error_message, \
          cost_usd, cancel_requested_at, started_at, ended_at, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, 'queued', ?, ?, ?, ?, ?, ?, NULL, NULL, NULL, NULL, \
                 NULL, NULL, NULL, ?, ?)",
    )
    .bind(new.id)
    .bind(tenant.to_string())
    .bind(new.issue_id)
    .bind(new.parent_run_id)
    .bind(new.agent_id)
    .bind(new.prompt)
    .bind(new.previous_status)
    .bind(new.issue_revision)
    .bind(new.session_id)
    .bind(new.worktree_path)
    .bind(new.branch)
    .bind(new.now)
    .bind(new.now)
    .execute(&mut *conn)
    .await?;

    Ok(())
}

/// Loads one run, scoped to the tenant.
pub async fn get(
    pool: &DatabasePool,
    tenant: TenantId,
    id: &str,
) -> Result<Option<RunRow>, sqlx::Error> {
    query_as::<_, RunRow>(SELECT_RUN)
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Loads one run on a transaction connection.
pub async fn get_in(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<Option<RunRow>, sqlx::Error> {
    query_as::<_, RunRow>(SELECT_RUN)
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Lists runs of the tenant, newest first.
pub async fn list(
    pool: &DatabasePool,
    tenant: TenantId,
    issue_id: Option<&str>,
    statuses: &[String],
) -> Result<Vec<RunRow>, sqlx::Error> {
    let mut sql = String::from(
        "SELECT id, tenant_id, issue_id, parent_run_id, agent_id, status, prompt, previous_status, \
         issue_revision, session_id, worktree_path, branch, exit_code, error_code, \
         error_message, cost_usd, cancel_requested_at, started_at, ended_at, created_at, \
         updated_at FROM run WHERE tenant_id = ?",
    );
    if issue_id.is_some() {
        sql.push_str(" AND issue_id = ?");
    }
    if !statuses.is_empty() {
        sql.push_str(" AND status IN (");
        sql.push_str(&vec!["?"; statuses.len()].join(", "));
        sql.push(')');
    }
    sql.push_str(" ORDER BY created_at DESC, id DESC");

    let mut query = query_as::<_, RunRow>(&sql).bind(tenant.to_string());
    if let Some(issue_id) = issue_id {
        query = query.bind(issue_id);
    }
    for status in statuses {
        query = query.bind(status);
    }
    query.fetch_all(pool).await
}

/// Returns every queued run of one tenant in FIFO order.
///
/// Queue positions are computed from this list, so the order must match the
/// scheduler's `(created_at, id)` ordering exactly.
pub async fn list_queued_for_tenant(
    pool: &DatabasePool,
    tenant: TenantId,
) -> Result<Vec<RunRow>, sqlx::Error> {
    query_as::<_, RunRow>(
        "SELECT id, tenant_id, issue_id, parent_run_id, agent_id, status, prompt, previous_status, \
         issue_revision, session_id, worktree_path, branch, exit_code, error_code, \
         error_message, cost_usd, cancel_requested_at, started_at, ended_at, created_at, \
         updated_at FROM run \
         WHERE tenant_id = ? AND status = 'queued' ORDER BY created_at ASC, id ASC",
    )
    .bind(tenant.to_string())
    .fetch_all(pool)
    .await
}

/// Counts queued runs of the same agent that are ahead of one run.
pub async fn queued_ahead(
    pool: &DatabasePool,
    tenant: TenantId,
    agent_id: &str,
    created_at: &str,
    id: &str,
) -> Result<i64, sqlx::Error> {
    query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM run \
         WHERE tenant_id = ? AND agent_id = ? AND status = 'queued' \
           AND (created_at < ? OR (created_at = ? AND id < ?))",
    )
    .bind(tenant.to_string())
    .bind(agent_id)
    .bind(created_at)
    .bind(created_at)
    .bind(id)
    .fetch_one(pool)
    .await
}

/// Counts queued runs ahead of one run on a transaction connection.
pub async fn queued_ahead_in(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    agent_id: &str,
    created_at: &str,
    id: &str,
) -> Result<i64, sqlx::Error> {
    query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM run \
         WHERE tenant_id = ? AND agent_id = ? AND status = 'queued' \
           AND (created_at < ? OR (created_at = ? AND id < ?))",
    )
    .bind(tenant.to_string())
    .bind(agent_id)
    .bind(created_at)
    .bind(created_at)
    .bind(id)
    .fetch_one(&mut *conn)
    .await
}

/// Returns every queued run across tenants, in FIFO order.
///
/// The scheduler is process-wide, so it scans all tenants; tenant scoping is
/// enforced by the HTTP layer.
pub async fn list_queued(pool: &DatabasePool) -> Result<Vec<RunRow>, sqlx::Error> {
    query_as::<_, RunRow>(SELECT_QUEUED).fetch_all(pool).await
}

/// Returns every running run across tenants, for startup/exit recovery.
pub async fn list_running(pool: &DatabasePool) -> Result<Vec<RunRow>, sqlx::Error> {
    query_as::<_, RunRow>(SELECT_RUNNING).fetch_all(pool).await
}

/// Reports whether the issue already has a queued or running run.
pub async fn active_for_issue(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    issue_id: &str,
) -> Result<bool, sqlx::Error> {
    let found = query_scalar::<_, i64>(
        "SELECT 1 FROM run \
         WHERE tenant_id = ? AND issue_id = ? AND status IN ('queued', 'running') LIMIT 1",
    )
    .bind(tenant.to_string())
    .bind(issue_id)
    .fetch_optional(&mut *conn)
    .await?;

    Ok(found.is_some())
}

/// Cancels a queued run; `None` means it already left the queue.
pub async fn cancel_queued(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    now: &str,
) -> Result<Option<RunRow>, sqlx::Error> {
    query_as::<_, RunRow>(&format!(
        "UPDATE run SET status = 'cancelled', error_code = 'cancelled', \
         error_message = 'cancelled while queued', ended_at = ?, updated_at = ? \
         WHERE tenant_id = ? AND id = ? AND status = 'queued' {RETURNING_RUN}"
    ))
    .bind(now)
    .bind(now)
    .bind(tenant.to_string())
    .bind(id)
    .fetch_optional(&mut *conn)
    .await
}

/// Records a cancellation request for a running run.
///
/// Repeated requests keep the original timestamp; the row is returned either
/// way so the caller can answer idempotently.
pub async fn request_cancel(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    now: &str,
) -> Result<Option<RunRow>, sqlx::Error> {
    query_as::<_, RunRow>(&format!(
        "UPDATE run SET cancel_requested_at = COALESCE(cancel_requested_at, ?), updated_at = ? \
         WHERE tenant_id = ? AND id = ? AND status = 'running' {RETURNING_RUN}"
    ))
    .bind(now)
    .bind(now)
    .bind(tenant.to_string())
    .bind(id)
    .fetch_optional(&mut *conn)
    .await
}

/// Moves a queued run to `running`; `None` means it was cancelled first.
pub async fn start_running(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    issue_revision: i64,
    now: &str,
) -> Result<Option<RunRow>, sqlx::Error> {
    query_as::<_, RunRow>(&format!(
        "UPDATE run SET status = 'running', issue_revision = ?, started_at = ?, updated_at = ? \
         WHERE tenant_id = ? AND id = ? AND status = 'queued' {RETURNING_RUN}"
    ))
    .bind(issue_revision)
    .bind(now)
    .bind(now)
    .bind(tenant.to_string())
    .bind(id)
    .fetch_optional(&mut *conn)
    .await
}

/// Fails a queued run without ever starting it.
pub async fn fail_queued(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    error_code: &str,
    error_message: &str,
    now: &str,
) -> Result<Option<RunRow>, sqlx::Error> {
    query_as::<_, RunRow>(&format!(
        "UPDATE run SET status = 'failed', error_code = ?, error_message = ?, \
         ended_at = ?, updated_at = ? \
         WHERE tenant_id = ? AND id = ? AND status = 'queued' {RETURNING_RUN}"
    ))
    .bind(error_code)
    .bind(error_message)
    .bind(now)
    .bind(now)
    .bind(tenant.to_string())
    .bind(id)
    .fetch_optional(&mut *conn)
    .await
}

/// Moves a running run to a terminal status; `None` means it was already
/// reconciled (for example by exit recovery).
pub async fn finish(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    finish: &FinishRun<'_>,
) -> Result<Option<RunRow>, sqlx::Error> {
    query_as::<_, RunRow>(&format!(
        "UPDATE run SET status = ?, exit_code = ?, error_code = ?, error_message = ?, \
         cost_usd = ?, session_id = COALESCE(?, session_id), worktree_path = COALESCE(?, worktree_path), \
         branch = COALESCE(?, branch), ended_at = ?, updated_at = ? \
         WHERE tenant_id = ? AND id = ? AND status = 'running' {RETURNING_RUN}"
    ))
    .bind(finish.status)
    .bind(finish.exit_code)
    .bind(finish.error_code)
    .bind(finish.error_message)
    .bind(finish.cost_usd)
    .bind(finish.session_id)
    .bind(finish.worktree_path)
    .bind(finish.branch)
    .bind(finish.now)
    .bind(finish.now)
    .bind(tenant.to_string())
    .bind(id)
    .fetch_optional(&mut *conn)
    .await
}

/// Loads an issue that is not archived, for triggering or starting a run.
pub async fn get_active_issue(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<Option<RunIssue>, sqlx::Error> {
    let row = query_as::<_, (String, i64, String, String, String, i64, Option<String>)>(
        "SELECT id, number, title, description, status, revision, archived_at \
         FROM issue WHERE tenant_id = ? AND id = ? AND archived_at IS NULL",
    )
    .bind(tenant.to_string())
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;

    Ok(row.map(
        |(id, number, title, description, status, revision, archived_at)| RunIssue {
            id,
            number,
            title,
            description,
            status,
            revision,
            archived_at,
        },
    ))
}

/// Loads an issue including archived rows, for recovery comments.
pub async fn get_issue_any(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<Option<RunIssue>, sqlx::Error> {
    let row = query_as::<_, (String, i64, String, String, String, i64, Option<String>)>(
        "SELECT id, number, title, description, status, revision, archived_at \
         FROM issue WHERE tenant_id = ? AND id = ?",
    )
    .bind(tenant.to_string())
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;

    Ok(row.map(
        |(id, number, title, description, status, revision, archived_at)| RunIssue {
            id,
            number,
            title,
            description,
            status,
            revision,
            archived_at,
        },
    ))
}

/// Moves an issue from `expected_status` to `in_progress`, returning the new
/// revision.
///
/// `None` means the issue was archived or its status changed, which the
/// caller reports as `issue_changed`.
pub async fn start_issue(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    expected_status: &str,
    now: &str,
) -> Result<Option<i64>, sqlx::Error> {
    query_scalar::<_, i64>(
        "UPDATE issue SET status = 'in_progress', revision = revision + 1, updated_at = ? \
         WHERE tenant_id = ? AND id = ? AND status = ? AND archived_at IS NULL \
         RETURNING revision",
    )
    .bind(now)
    .bind(tenant.to_string())
    .bind(id)
    .bind(expected_status)
    .fetch_optional(&mut *conn)
    .await
}

/// Moves an issue out of `in_progress`, but only while it is still there and
/// not archived.
///
/// Returns `false` when the user has changed the status or archived the issue
/// during the run; callers must not overwrite that.
pub async fn leave_in_progress(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    target_status: &str,
    now: &str,
) -> Result<bool, sqlx::Error> {
    let result = query(
        "UPDATE issue SET status = ?, revision = revision + 1, updated_at = ? \
         WHERE tenant_id = ? AND id = ? AND status = 'in_progress' AND archived_at IS NULL",
    )
    .bind(target_status)
    .bind(now)
    .bind(tenant.to_string())
    .bind(id)
    .execute(&mut *conn)
    .await?;

    Ok(result.rows_affected() > 0)
}

/// Appends a system comment to the issue inside a write transaction.
#[allow(clippy::too_many_arguments)]
pub async fn insert_comment(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    issue_id: &str,
    author_name: &str,
    body: &str,
    now: &str,
) -> Result<(), sqlx::Error> {
    query(
        "INSERT INTO issue_comment \
         (id, tenant_id, issue_id, parent_id, author_type, author_name, body, metadata, \
          created_at, updated_at) \
         VALUES (?, ?, ?, NULL, 'system', ?, ?, NULL, ?, ?)",
    )
    .bind(id)
    .bind(tenant.to_string())
    .bind(issue_id)
    .bind(author_name)
    .bind(body)
    .bind(now)
    .bind(now)
    .execute(&mut *conn)
    .await?;

    Ok(())
}

/// Appends an agent comment with run metadata inside a write transaction.
#[allow(clippy::too_many_arguments)]
pub async fn insert_agent_comment(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    issue_id: &str,
    author_name: &str,
    body: &str,
    metadata: Option<&str>,
    now: &str,
) -> Result<(), sqlx::Error> {
    query(
        "INSERT INTO issue_comment \
         (id, tenant_id, issue_id, parent_id, author_type, author_name, body, metadata, \
          created_at, updated_at) \
         VALUES (?, ?, ?, NULL, 'agent', ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(tenant.to_string())
    .bind(issue_id)
    .bind(author_name)
    .bind(body)
    .bind(metadata)
    .bind(now)
    .bind(now)
    .execute(&mut *conn)
    .await?;

    Ok(())
}
