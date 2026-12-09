//! Tenant-guarded SQL and row mapping for issues.

use std::collections::{HashMap, HashSet};

use sqlx::{
    executor::Executor, query::query, query_as::query_as, query_builder::QueryBuilder,
    query_scalar::query_scalar, row::Row,
};
use sqlx_sqlite::{Sqlite, SqliteConnection, SqliteRow};

use crate::{
    modules::issues::dto::{Issue, LabelRef, ParentRef, ProjectRef, SubtaskProgress},
    platform::{db::DatabasePool, tenant::TenantId},
};

/// One issue row as selected by the queries below.
#[derive(Debug)]
pub struct IssueRow {
    /// Issue identifier.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Tenant-local issue number.
    pub number: i64,
    /// Title.
    pub title: String,
    /// Description.
    pub description: String,
    /// Workflow status key.
    pub status: String,
    /// Priority name.
    pub priority: String,
    /// Due date when set.
    pub due_date: Option<String>,
    /// Board position within the status column.
    pub position: f64,
    /// Parent issue identifier when nested.
    pub parent_id: Option<String>,
    /// Project the issue belongs to.
    pub project_id: String,
    /// Optimistic concurrency revision.
    pub revision: i64,
    /// Archival timestamp when archived.
    pub archived_at: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Last update timestamp.
    pub updated_at: String,
}

impl<'r> sqlx::from_row::FromRow<'r, SqliteRow> for IssueRow {
    fn from_row(row: &'r SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            tenant_id: row.try_get("tenant_id")?,
            number: row.try_get("number")?,
            title: row.try_get("title")?,
            description: row.try_get("description")?,
            status: row.try_get("status")?,
            priority: row.try_get("priority")?,
            due_date: row.try_get("due_date")?,
            position: row.try_get("position")?,
            parent_id: row.try_get("parent_id")?,
            project_id: row.try_get("project_id")?,
            revision: row.try_get("revision")?,
            archived_at: row.try_get("archived_at")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

/// One card of a board column as ordered by position.
#[derive(Debug)]
pub struct ColumnCard {
    /// Issue identifier.
    pub id: String,
    /// Board position inside the column.
    pub position: f64,
}

impl<'r> sqlx::from_row::FromRow<'r, SqliteRow> for ColumnCard {
    fn from_row(row: &'r SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            position: row.try_get("position")?,
        })
    }
}

/// Values required to insert a new issue.
pub struct NewIssue<'a> {
    /// Pre-generated issue UUID.
    pub id: &'a str,
    /// Tenant-local number.
    pub number: i64,
    /// Trimmed title.
    pub title: &'a str,
    /// Description.
    pub description: &'a str,
    /// Initial status key.
    pub status: &'a str,
    /// Priority name.
    pub priority: &'a str,
    /// Due date (`YYYY-MM-DD`) when set.
    pub due_date: Option<&'a str>,
    /// Board position within the status column.
    pub position: f64,
    /// Parent issue identifier when nested.
    pub parent_id: Option<&'a str>,
    /// Project the issue belongs to.
    pub project_id: &'a str,
    /// RFC 3339 timestamp used for `created_at` and `updated_at`.
    pub now: &'a str,
}

/// Mutable issue fields applied by a PATCH.
pub struct IssueChanges<'a> {
    /// New title.
    pub title: &'a str,
    /// New description.
    pub description: &'a str,
    /// New priority.
    pub priority: &'a str,
    /// New due date; `None` clears the column.
    pub due_date: Option<&'a str>,
    /// New parent; `None` detaches the issue.
    pub parent_id: Option<&'a str>,
    /// New project; every issue always belongs to one.
    pub project_id: &'a str,
}

/// Sort columns accepted by [`list`].
///
/// The variants map to constant SQL fragments; a request value is never
/// interpolated into the statement.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum IssueSort {
    /// Board order: workflow position, then column position.
    #[default]
    Board,
    /// Tenant-local issue number.
    Number,
    /// Title, case-insensitive.
    Title,
    /// Workflow status order.
    Status,
    /// Priority rank, most urgent first.
    Priority,
    /// Due date, with undated issues last.
    DueDate,
    /// Creation timestamp.
    CreatedAt,
    /// Last update timestamp.
    UpdatedAt,
}

/// Filters accepted by [`list`].
///
/// Values inside one filter match any of them; different filters combine with
/// `AND`.
#[derive(Debug, Default)]
pub struct IssueFilters {
    /// Include archived issues.
    pub include_archived: bool,
    /// Restrict to these status keys.
    pub status: Vec<String>,
    /// Restrict to these priority names.
    pub priority: Vec<String>,
    /// Restrict to issues carrying at least one of these label UUIDs.
    pub label_id: Vec<String>,
    /// Restrict to these project ids.
    pub project_id: Vec<String>,
    /// Case-insensitive substring over title and description.
    pub q: Option<String>,
    /// Sort column.
    pub sort: IssueSort,
    /// Whether the sort runs descending.
    pub descending: bool,
    /// Maximum rows to return.
    pub limit: i64,
    /// Rows to skip.
    pub offset: i64,
}

/// The columns that make up one issue row, in [`IssueRow`] order.
///
/// Every projection of `issue` reads this list, so adding a column means
/// editing here and in `IssueRow`, not restating fourteen names in eight
/// separate SQL strings.
pub(crate) const ISSUE_COLUMNS: &str = "id, tenant_id, number, title, description, status, \
     priority, due_date, position, parent_id, project_id, revision, archived_at, created_at, \
     updated_at";

/// The same projection qualified with `issue.`, for statements that join.
pub(crate) fn qualified_issue_columns() -> String {
    ISSUE_COLUMNS
        .split(", ")
        .map(|column| format!("issue.{column}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn select_any() -> String {
    format!("SELECT {ISSUE_COLUMNS} FROM issue WHERE tenant_id = ? AND id = ?")
}

fn select_active() -> String {
    format!(
        "SELECT {ISSUE_COLUMNS} FROM issue WHERE tenant_id = ? AND id = ? AND archived_at IS NULL"
    )
}

fn update_returning() -> String {
    format!(
        "UPDATE issue \
         SET title = ?, description = ?, priority = ?, due_date = ?, parent_id = ?, project_id = ?, \
             revision = revision + 1, updated_at = ? \
         WHERE tenant_id = ? AND id = ? AND revision = ? AND archived_at IS NULL \
         RETURNING {ISSUE_COLUMNS}"
    )
}

fn archive_returning() -> String {
    format!(
        "UPDATE issue \
         SET archived_at = ?, updated_at = ?, revision = revision + 1 \
         WHERE tenant_id = ? AND id = ? AND archived_at IS NULL \
         RETURNING {ISSUE_COLUMNS}"
    )
}

fn move_returning() -> String {
    format!(
        "UPDATE issue \
         SET status = ?, position = ?, revision = revision + 1, updated_at = ? \
         WHERE tenant_id = ? AND id = ? AND revision = ? AND archived_at IS NULL \
         RETURNING {ISSUE_COLUMNS}"
    )
}

const COLUMN_SELECT: &str = "\
SELECT id, position FROM issue \
WHERE tenant_id = ? AND status = ? AND archived_at IS NULL AND id <> ? \
ORDER BY position ASC, id ASC";

fn item_select() -> String {
    format!(
        "SELECT {} FROM issue JOIN status_def ON status_def.key = issue.status",
        qualified_issue_columns()
    )
}

fn children_select() -> String {
    format!(
        "SELECT {} FROM issue JOIN status_def ON status_def.key = issue.status \
         WHERE issue.tenant_id = ? AND issue.parent_id = ? AND issue.archived_at IS NULL \
         ORDER BY status_def.position ASC, issue.position ASC, issue.id ASC",
        qualified_issue_columns()
    )
}

const COUNT_SELECT: &str =
    "SELECT COUNT(*) FROM issue JOIN status_def ON status_def.key = issue.status";

/// Maps a raw row into the API representation, attaching the given labels.
pub fn row_to_issue(
    row: IssueRow,
    labels: Vec<LabelRef>,
    parent: Option<ParentRef>,
    project: ProjectRef,
    subtask_progress: SubtaskProgress,
) -> Issue {
    Issue {
        id: row.id,
        tenant_id: row.tenant_id,
        number: row.number,
        title: row.title,
        description: row.description,
        status: row.status,
        priority: row.priority,
        due_date: row.due_date,
        position: row.position,
        parent_id: row.parent_id,
        project_id: row.project_id,
        project,
        parent,
        subtask_progress,
        revision: row.revision,
        labels,
        archived_at: row.archived_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

const LABELS_SELECT: &str = "\
SELECT issue_label.issue_id, label.id AS label_id, label.name, label.color \
FROM issue_label JOIN label \
  ON label.tenant_id = issue_label.tenant_id AND label.id = issue_label.label_id \
WHERE issue_label.tenant_id = ";

/// Loads the labels of many issues in one query, keyed by issue id.
///
/// The board reads a page of issues and then asks for their labels once, which
/// keeps the list endpoint at two statements regardless of page size.
pub async fn labels_for_issues<'e, E>(
    executor: E,
    tenant: TenantId,
    issue_ids: &[String],
) -> Result<HashMap<String, Vec<LabelRef>>, sqlx::Error>
where
    E: Executor<'e, Database = Sqlite>,
{
    if issue_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let mut builder: QueryBuilder<'_, Sqlite> = QueryBuilder::new(LABELS_SELECT);
    builder.push_bind(tenant.to_string());
    builder.push(" AND issue_label.issue_id IN (");
    let mut separated = builder.separated(", ");
    for id in issue_ids {
        separated.push_bind(id.clone());
    }
    builder.push(") ORDER BY issue_label.issue_id, label.name COLLATE NOCASE ASC, label.id ASC");

    let rows = builder.build().fetch_all(executor).await?;
    let mut labels: HashMap<String, Vec<LabelRef>> = HashMap::new();
    for row in rows {
        let issue_id: String = row.try_get("issue_id")?;
        labels.entry(issue_id).or_default().push(LabelRef {
            id: row.try_get("label_id")?,
            name: row.try_get("name")?,
            color: row.try_get("color")?,
        });
    }

    Ok(labels)
}

/// Loads the project summaries of many issues in one query, keyed by project id.
pub async fn projects_for_issues<'e, E>(
    executor: E,
    tenant: TenantId,
    project_ids: &[String],
) -> Result<HashMap<String, ProjectRef>, sqlx::Error>
where
    E: Executor<'e, Database = Sqlite>,
{
    if project_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let mut builder: QueryBuilder<'_, Sqlite> =
        QueryBuilder::new("SELECT id, name, color FROM project WHERE tenant_id = ");
    builder.push_bind(tenant.to_string());
    builder.push(" AND id IN (");
    let mut separated = builder.separated(", ");
    for id in project_ids {
        separated.push_bind(id.clone());
    }
    builder.push(")");

    let rows = builder.build().fetch_all(executor).await?;
    let mut projects = HashMap::new();
    for row in rows {
        let id: String = row.try_get("id")?;
        projects.insert(
            id.clone(),
            ProjectRef {
                id,
                name: row.try_get("name")?,
                color: row.try_get("color")?,
            },
        );
    }

    Ok(projects)
}

/// Loads parent summaries for many issues in one query, keyed by parent id.
pub async fn parents_for_issues<'e, E>(
    executor: E,
    tenant: TenantId,
    parent_ids: &[String],
) -> Result<HashMap<String, ParentRef>, sqlx::Error>
where
    E: Executor<'e, Database = Sqlite>,
{
    if parent_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let mut builder: QueryBuilder<'_, Sqlite> =
        QueryBuilder::new("SELECT id, number, title, archived_at FROM issue WHERE tenant_id = ");
    builder.push_bind(tenant.to_string());
    builder.push(" AND id IN (");
    let mut separated = builder.separated(", ");
    for id in parent_ids {
        separated.push_bind(id.clone());
    }
    builder.push(")");

    let rows = builder.build().fetch_all(executor).await?;
    let mut parents = HashMap::new();
    for row in rows {
        let id: String = row.try_get("id")?;
        parents.insert(
            id.clone(),
            ParentRef {
                id,
                number: row.try_get("number")?,
                title: row.try_get("title")?,
                archived_at: row.try_get("archived_at")?,
            },
        );
    }

    Ok(parents)
}

/// Counts the direct children of many issues in one query, keyed by parent id.
///
/// Archived children are left out, matching the children endpoint, and only
/// the `done` and `closed` status categories count as completed.
pub async fn subtask_progress<'e, E>(
    executor: E,
    tenant: TenantId,
    parent_ids: &[String],
) -> Result<HashMap<String, SubtaskProgress>, sqlx::Error>
where
    E: Executor<'e, Database = Sqlite>,
{
    if parent_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let mut builder: QueryBuilder<'_, Sqlite> = QueryBuilder::new(
        "SELECT issue.parent_id, COUNT(*) AS total, \
                COALESCE(SUM(CASE WHEN status_def.category IN ('done', 'closed') \
                                   THEN 1 ELSE 0 END), 0) AS completed \
         FROM issue JOIN status_def ON status_def.key = issue.status \
         WHERE issue.tenant_id = ",
    );
    builder.push_bind(tenant.to_string());
    builder.push(" AND issue.archived_at IS NULL AND issue.parent_id IN (");
    let mut separated = builder.separated(", ");
    for id in parent_ids {
        separated.push_bind(id.clone());
    }
    builder.push(") GROUP BY issue.parent_id");

    let rows = builder.build().fetch_all(executor).await?;
    let mut progress = HashMap::new();
    for row in rows {
        progress.insert(
            row.try_get::<String, _>("parent_id")?,
            SubtaskProgress {
                total: row.try_get("total")?,
                completed: row.try_get("completed")?,
            },
        );
    }

    Ok(progress)
}

/// Reports whether walking up from `start_id` reaches `target_id`.
///
/// `UNION` (not `UNION ALL`) keeps a pre-existing cycle from looping forever.
pub async fn reaches_issue(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    start_id: &str,
    target_id: &str,
) -> Result<bool, sqlx::Error> {
    let found = query_scalar::<_, i64>(
        "WITH RECURSIVE ancestors(id) AS ( \
             SELECT ?1 \
             UNION \
             SELECT parent.parent_id FROM issue AS parent \
             JOIN ancestors ON parent.id = ancestors.id \
             WHERE parent.tenant_id = ?2 AND parent.parent_id IS NOT NULL \
         ) \
         SELECT 1 FROM ancestors WHERE id = ?3 LIMIT 1",
    )
    .bind(start_id)
    .bind(tenant.to_string())
    .bind(target_id)
    .fetch_optional(&mut *conn)
    .await?;

    Ok(found.is_some())
}

/// Lists the active direct children of one issue for the tenant.
pub async fn list_children(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    parent_id: &str,
) -> Result<Vec<IssueRow>, sqlx::Error> {
    query_as::<_, IssueRow>(&children_select())
        .bind(tenant.to_string())
        .bind(parent_id)
        .fetch_all(&mut *conn)
        .await
}
pub async fn label_ids_for_issue(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    issue_id: &str,
) -> Result<Vec<String>, sqlx::Error> {
    query_scalar::<_, String>(
        "SELECT label_id FROM issue_label WHERE tenant_id = ? AND issue_id = ? ORDER BY label_id",
    )
    .bind(tenant.to_string())
    .bind(issue_id)
    .fetch_all(&mut *conn)
    .await
}

/// Returns which of `label_ids` exist for the tenant.
pub async fn existing_label_ids(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    label_ids: &[String],
) -> Result<HashSet<String>, sqlx::Error> {
    if label_ids.is_empty() {
        return Ok(HashSet::new());
    }

    let mut builder: QueryBuilder<'_, Sqlite> =
        QueryBuilder::new("SELECT id FROM label WHERE tenant_id = ");
    builder.push_bind(tenant.to_string());
    builder.push(" AND id IN (");
    let mut separated = builder.separated(", ");
    for id in label_ids {
        separated.push_bind(id.clone());
    }
    builder.push(")");

    let rows = builder
        .build_query_scalar::<String>()
        .fetch_all(&mut *conn)
        .await?;
    Ok(rows.into_iter().collect())
}

/// Replaces the label set of one issue inside a write transaction.
pub async fn replace_labels(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    issue_id: &str,
    label_ids: &[String],
) -> Result<(), sqlx::Error> {
    query("DELETE FROM issue_label WHERE tenant_id = ? AND issue_id = ?")
        .bind(tenant.to_string())
        .bind(issue_id)
        .execute(&mut *conn)
        .await?;

    for label_id in label_ids {
        query("INSERT INTO issue_label (tenant_id, issue_id, label_id) VALUES (?, ?, ?)")
            .bind(tenant.to_string())
            .bind(issue_id)
            .bind(label_id)
            .execute(&mut *conn)
            .await?;
    }

    Ok(())
}

/// Returns which of `statuses` exist for an existing tenant.
pub async fn existing_statuses(
    pool: &DatabasePool,
    tenant: TenantId,
    statuses: &[String],
) -> Result<HashSet<String>, sqlx::Error> {
    if statuses.is_empty() {
        return Ok(HashSet::new());
    }

    let mut builder: QueryBuilder<'_, Sqlite> =
        QueryBuilder::new("SELECT key FROM status_def WHERE key IN (");
    let mut separated = builder.separated(", ");
    for status in statuses {
        separated.push_bind(status.clone());
    }
    builder.push(") AND EXISTS (SELECT 1 FROM tenant WHERE id = ");
    builder.push_bind(tenant.to_string());
    builder.push(")");

    let rows = builder
        .build_query_scalar::<String>()
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().collect())
}

/// Returns whether a status key exists for an existing tenant.
pub async fn status_exists(
    pool: &DatabasePool,
    tenant: TenantId,
    status: &str,
) -> Result<bool, sqlx::Error> {
    let found = query_scalar::<_, i64>(
        "SELECT 1 FROM status_def WHERE key = ?1 AND EXISTS (SELECT 1 FROM tenant WHERE id = ?2)",
    )
    .bind(status)
    .bind(tenant.to_string())
    .fetch_optional(pool)
    .await?;

    Ok(found.is_some())
}

/// Loads one issue, including archived issues, scoped to the tenant.
pub async fn get(
    pool: &DatabasePool,
    tenant: TenantId,
    id: &str,
) -> Result<Option<IssueRow>, sqlx::Error> {
    query_as::<_, IssueRow>(&select_any())
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// Loads one non-archived issue on a transaction connection.
pub async fn get_active(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<Option<IssueRow>, sqlx::Error> {
    query_as::<_, IssueRow>(&select_active())
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Loads one issue on a transaction connection, archived or not.
pub async fn get_any(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<Option<IssueRow>, sqlx::Error> {
    query_as::<_, IssueRow>(&select_any())
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Allocates the next tenant-local issue number inside a write transaction.
pub async fn next_number(
    conn: &mut SqliteConnection,
    tenant: TenantId,
) -> Result<i64, sqlx::Error> {
    let tenant_id = tenant.to_string();

    query(
        "INSERT INTO issue_number_counter (tenant_id, next_number) VALUES (?, 1) \
         ON CONFLICT(tenant_id) DO NOTHING",
    )
    .bind(&tenant_id)
    .execute(&mut *conn)
    .await?;

    query_scalar::<_, i64>(
        "UPDATE issue_number_counter SET next_number = next_number + 1 \
         WHERE tenant_id = ? RETURNING next_number - 1",
    )
    .bind(&tenant_id)
    .fetch_one(&mut *conn)
    .await
}

/// Computes the board position that puts a new issue at the top of a column.
///
/// Columns keep the same 1024 step used by `move`: an empty column starts at
/// 1024 and later arrivals use `MIN(position) - 1024`, so the newest card is
/// always first without renumbering the column.
pub async fn next_position(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    status: &str,
) -> Result<f64, sqlx::Error> {
    query_scalar::<_, f64>(
        "SELECT CASE WHEN COUNT(*) = 0 THEN 1024.0 ELSE MIN(position) - 1024.0 END \
         FROM issue WHERE tenant_id = ? AND status = ? AND archived_at IS NULL",
    )
    .bind(tenant.to_string())
    .bind(status)
    .fetch_one(&mut *conn)
    .await
}

/// Inserts a new issue inside a write transaction.
pub async fn insert(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    new: &NewIssue<'_>,
) -> Result<(), sqlx::Error> {
    query(
        "INSERT INTO issue \
         (id, tenant_id, number, title, description, status, priority, due_date, position, \
          parent_id, project_id, revision, archived_at, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, NULL, ?, ?)",
    )
    .bind(new.id)
    .bind(tenant.to_string())
    .bind(new.number)
    .bind(new.title)
    .bind(new.description)
    .bind(new.status)
    .bind(new.priority)
    .bind(new.due_date)
    .bind(new.position)
    .bind(new.parent_id)
    .bind(new.project_id)
    .bind(new.now)
    .bind(new.now)
    .execute(&mut *conn)
    .await?;

    Ok(())
}

/// Applies a PATCH with a revision compare-and-set, returning the updated row.
///
/// `None` means the row was missing, archived, or its revision no longer
/// matched the value read earlier.
pub async fn update(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    old_revision: i64,
    changes: &IssueChanges<'_>,
    now: &str,
) -> Result<Option<IssueRow>, sqlx::Error> {
    query_as::<_, IssueRow>(&update_returning())
        .bind(changes.title)
        .bind(changes.description)
        .bind(changes.priority)
        .bind(changes.due_date)
        .bind(changes.parent_id)
        .bind(changes.project_id)
        .bind(now)
        .bind(tenant.to_string())
        .bind(id)
        .bind(old_revision)
        .fetch_optional(&mut *conn)
        .await
}

/// Archives an active issue, returning the updated row.
///
/// `None` means the row was missing or already archived.
pub async fn archive(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    now: &str,
) -> Result<Option<IssueRow>, sqlx::Error> {
    query_as::<_, IssueRow>(&archive_returning())
        .bind(now)
        .bind(now)
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Lists the active cards of one board column, excluding the moved card.
///
/// The returned order matches the list endpoint: position, then identifier.
pub async fn list_column(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    status: &str,
    exclude_id: &str,
) -> Result<Vec<ColumnCard>, sqlx::Error> {
    query_as::<_, ColumnCard>(COLUMN_SELECT)
        .bind(tenant.to_string())
        .bind(status)
        .bind(exclude_id)
        .fetch_all(&mut *conn)
        .await
}

/// Applies a status and position change with a revision compare-and-set.
///
/// `None` means the row was missing, archived, or its revision no longer
/// matched the value read earlier in the same transaction.
pub async fn apply_move(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    old_revision: i64,
    status: &str,
    position: f64,
    now: &str,
) -> Result<Option<IssueRow>, sqlx::Error> {
    query_as::<_, IssueRow>(&move_returning())
        .bind(status)
        .bind(position)
        .bind(now)
        .bind(tenant.to_string())
        .bind(id)
        .bind(old_revision)
        .fetch_optional(&mut *conn)
        .await
}

/// Rewrites one sibling's position during a column rebalance.
///
/// Only the position changes: revision and `updated_at` describe user edits, so
/// a rebalance must not invalidate a cached `expected_revision` on a card whose
/// fields did not change.
pub async fn update_position(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    status: &str,
    id: &str,
    position: f64,
) -> Result<(), sqlx::Error> {
    query(
        "UPDATE issue SET position = ? \
         WHERE tenant_id = ? AND status = ? AND id = ? AND archived_at IS NULL",
    )
    .bind(position)
    .bind(tenant.to_string())
    .bind(status)
    .bind(id)
    .execute(&mut *conn)
    .await?;

    Ok(())
}

/// Appends `column IN (...)` for a non-empty filter list.
fn push_in(builder: &mut QueryBuilder<'_, Sqlite>, column: &str, values: &[String]) {
    if values.is_empty() {
        return;
    }

    builder.push(" AND ").push(column).push(" IN (");
    let mut separated = builder.separated(", ");
    for value in values {
        separated.push_bind(value.clone());
    }
    builder.push(")");
}

fn push_filters(builder: &mut QueryBuilder<'_, Sqlite>, tenant: TenantId, filters: &IssueFilters) {
    builder.push(" WHERE issue.tenant_id = ");
    builder.push_bind(tenant.to_string());

    if !filters.include_archived {
        builder.push(" AND issue.archived_at IS NULL");
    }
    push_in(builder, "issue.status", &filters.status);
    push_in(builder, "issue.priority", &filters.priority);
    push_in(builder, "issue.project_id", &filters.project_id);
    if let Some(q) = &filters.q {
        builder.push(" AND (instr(lower(issue.title), lower(");
        builder.push_bind(q.clone());
        builder.push(")) > 0 OR instr(lower(issue.description), lower(");
        builder.push_bind(q.clone());
        builder.push(")) > 0)");
    }
    if !filters.label_id.is_empty() {
        builder.push(
            " AND EXISTS (SELECT 1 FROM issue_label \
             WHERE issue_label.tenant_id = issue.tenant_id \
             AND issue_label.issue_id = issue.id AND issue_label.label_id IN (",
        );
        let mut separated = builder.separated(", ");
        for label_id in &filters.label_id {
            separated.push_bind(label_id.clone());
        }
        builder.push("))");
    }
}

/// Appends the `ORDER BY` clause for a whitelisted sort column.
///
/// Every fragment is a compile-time constant; the only value derived from the
/// request is the direction, which is reduced to `ASC` or `DESC`. `issue.id` is
/// always the final tiebreaker so paging is deterministic.
fn push_order(builder: &mut QueryBuilder<'_, Sqlite>, filters: &IssueFilters) {
    builder.push(" ORDER BY ");
    if filters.sort == IssueSort::Board {
        builder.push("status_def.position ASC, issue.position ASC, issue.id ASC");
        return;
    }

    let direction = if filters.descending { " DESC" } else { " ASC" };
    match filters.sort {
        IssueSort::Board => unreachable!("board order returned above"),
        IssueSort::Number => builder.push("issue.number").push(direction),
        IssueSort::Title => builder.push("issue.title COLLATE NOCASE").push(direction),
        IssueSort::Status => builder
            .push("status_def.position")
            .push(direction)
            .push(", issue.position ASC"),
        IssueSort::Priority => builder
            .push(
                "CASE issue.priority \
                 WHEN 'urgent' THEN 0 WHEN 'high' THEN 1 WHEN 'medium' THEN 2 \
                 WHEN 'low' THEN 3 ELSE 4 END",
            )
            .push(direction),
        // `IS NULL` sorts false before true, so undated issues stay last in
        // both directions.
        IssueSort::DueDate => builder
            .push("issue.due_date IS NULL ASC, issue.due_date")
            .push(direction),
        IssueSort::CreatedAt => builder.push("issue.created_at").push(direction),
        IssueSort::UpdatedAt => builder.push("issue.updated_at").push(direction),
    };
    builder.push(", issue.id ASC");
}

/// Lists issues for a tenant and returns the page plus the unpaged total.
pub async fn list(
    pool: &DatabasePool,
    tenant: TenantId,
    filters: &IssueFilters,
) -> Result<(Vec<IssueRow>, i64), sqlx::Error> {
    let mut items: QueryBuilder<'_, Sqlite> = QueryBuilder::new(item_select());
    push_filters(&mut items, tenant, filters);
    push_order(&mut items, filters);
    items.push(" LIMIT ");
    items.push_bind(filters.limit);
    items.push(" OFFSET ");
    items.push_bind(filters.offset);
    let rows = items.build_query_as::<IssueRow>().fetch_all(pool).await?;

    let mut count: QueryBuilder<'_, Sqlite> = QueryBuilder::new(COUNT_SELECT);
    push_filters(&mut count, tenant, filters);
    let total = count.build_query_scalar::<i64>().fetch_one(pool).await?;

    Ok((rows, total))
}
