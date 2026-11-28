//! Tenant-guarded SQL and row mapping for issues.

use std::collections::{HashMap, HashSet};

use sqlx::{
    executor::Executor, query::query, query_as::query_as, query_builder::QueryBuilder,
    query_scalar::query_scalar, row::Row,
};
use sqlx_sqlite::{Sqlite, SqliteConnection, SqliteRow};

use crate::{
    modules::issues::dto::{Issue, LabelRef},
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
}

/// Filters accepted by [`list`].
#[derive(Debug, Default)]
pub struct IssueFilters {
    /// Include archived issues.
    pub include_archived: bool,
    /// Restrict to one status key.
    pub status: Option<String>,
    /// Restrict to one priority name.
    pub priority: Option<String>,
    /// Restrict to issues carrying this label UUID.
    pub label_id: Option<String>,
    /// Case-insensitive substring over title and description.
    pub q: Option<String>,
    /// Maximum rows to return.
    pub limit: i64,
    /// Rows to skip.
    pub offset: i64,
}

const SELECT_ANY: &str = "\
SELECT id, tenant_id, number, title, description, status, priority, due_date, position, revision, \
       archived_at, created_at, updated_at \
FROM issue WHERE tenant_id = ? AND id = ?";

const SELECT_ACTIVE: &str = "\
SELECT id, tenant_id, number, title, description, status, priority, due_date, position, revision, \
       archived_at, created_at, updated_at \
FROM issue WHERE tenant_id = ? AND id = ? AND archived_at IS NULL";

const UPDATE_RETURNING: &str = "\
UPDATE issue \
SET title = ?, description = ?, priority = ?, due_date = ?, revision = revision + 1, updated_at = ? \
WHERE tenant_id = ? AND id = ? AND revision = ? AND archived_at IS NULL \
RETURNING id, tenant_id, number, title, description, status, priority, due_date, position, revision, \
          archived_at, created_at, updated_at";

const ARCHIVE_RETURNING: &str = "\
UPDATE issue \
SET archived_at = ?, updated_at = ?, revision = revision + 1 \
WHERE tenant_id = ? AND id = ? AND archived_at IS NULL \
RETURNING id, tenant_id, number, title, description, status, priority, due_date, position, revision, \
          archived_at, created_at, updated_at";

const MOVE_RETURNING: &str = "\
UPDATE issue \
SET status = ?, position = ?, revision = revision + 1, updated_at = ? \
WHERE tenant_id = ? AND id = ? AND revision = ? AND archived_at IS NULL \
RETURNING id, tenant_id, number, title, description, status, priority, due_date, position, revision, \
          archived_at, created_at, updated_at";

const COLUMN_SELECT: &str = "\
SELECT id, position FROM issue \
WHERE tenant_id = ? AND status = ? AND archived_at IS NULL AND id <> ? \
ORDER BY position ASC, id ASC";

const ITEM_SELECT: &str = "\
SELECT issue.id, issue.tenant_id, issue.number, issue.title, issue.description, issue.status, \
       issue.priority, issue.due_date, issue.position, issue.revision, issue.archived_at, \
       issue.created_at, issue.updated_at \
FROM issue JOIN status_def ON status_def.key = issue.status";

const COUNT_SELECT: &str =
    "SELECT COUNT(*) FROM issue JOIN status_def ON status_def.key = issue.status";

/// Maps a raw row into the API representation, attaching the given labels.
pub fn row_to_issue(row: IssueRow, labels: Vec<LabelRef>) -> Issue {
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

/// Returns the label ids currently attached to one issue.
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
    query_as::<_, IssueRow>(SELECT_ANY)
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
    query_as::<_, IssueRow>(SELECT_ACTIVE)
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
    query_as::<_, IssueRow>(SELECT_ANY)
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

/// Computes the next board position at the bottom of a status column.
pub async fn next_position(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    status: &str,
) -> Result<f64, sqlx::Error> {
    query_scalar::<_, f64>(
        "SELECT COALESCE(MAX(position), 0.0) + 1024.0 FROM issue \
         WHERE tenant_id = ? AND status = ? AND archived_at IS NULL",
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
        "INSERT INTO issue (id, tenant_id, number, title, description, status, priority, due_date, \
         position, revision, archived_at, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 0, NULL, ?, ?)",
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
    query_as::<_, IssueRow>(UPDATE_RETURNING)
        .bind(changes.title)
        .bind(changes.description)
        .bind(changes.priority)
        .bind(changes.due_date)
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
    query_as::<_, IssueRow>(ARCHIVE_RETURNING)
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
    query_as::<_, IssueRow>(MOVE_RETURNING)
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

fn push_filters(builder: &mut QueryBuilder<'_, Sqlite>, tenant: TenantId, filters: &IssueFilters) {
    builder.push(" WHERE issue.tenant_id = ");
    builder.push_bind(tenant.to_string());

    if !filters.include_archived {
        builder.push(" AND issue.archived_at IS NULL");
    }
    if let Some(status) = &filters.status {
        builder.push(" AND issue.status = ");
        builder.push_bind(status.clone());
    }
    if let Some(priority) = &filters.priority {
        builder.push(" AND issue.priority = ");
        builder.push_bind(priority.clone());
    }
    if let Some(q) = &filters.q {
        builder.push(" AND (instr(lower(issue.title), lower(");
        builder.push_bind(q.clone());
        builder.push(")) > 0 OR instr(lower(issue.description), lower(");
        builder.push_bind(q.clone());
        builder.push(")) > 0)");
    }
    if let Some(label_id) = &filters.label_id {
        builder.push(
            " AND EXISTS (SELECT 1 FROM issue_label \
             WHERE issue_label.tenant_id = issue.tenant_id \
             AND issue_label.issue_id = issue.id AND issue_label.label_id = ",
        );
        builder.push_bind(label_id.clone());
        builder.push(")");
    }
}

/// Lists issues for a tenant and returns the page plus the unpaged total.
pub async fn list(
    pool: &DatabasePool,
    tenant: TenantId,
    filters: &IssueFilters,
) -> Result<(Vec<IssueRow>, i64), sqlx::Error> {
    let mut items: QueryBuilder<'_, Sqlite> = QueryBuilder::new(ITEM_SELECT);
    push_filters(&mut items, tenant, filters);
    items.push(" ORDER BY status_def.position ASC, issue.position ASC, issue.id ASC LIMIT ");
    items.push_bind(filters.limit);
    items.push(" OFFSET ");
    items.push_bind(filters.offset);
    let rows = items.build_query_as::<IssueRow>().fetch_all(pool).await?;

    let mut count: QueryBuilder<'_, Sqlite> = QueryBuilder::new(COUNT_SELECT);
    push_filters(&mut count, tenant, filters);
    let total = count.build_query_scalar::<i64>().fetch_one(pool).await?;

    Ok((rows, total))
}
