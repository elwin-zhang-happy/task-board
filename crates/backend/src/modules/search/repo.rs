//! Full-text search over `issue` rows.

use sqlx::{from_row::FromRow, query_as::query_as, row::Row};
use sqlx_sqlite::SqliteRow;

use crate::{
    modules::issues::repo::IssueRow,
    platform::{db::DatabasePool, tenant::TenantId},
};

/// One indexed issue with its generated excerpt.
#[derive(Debug)]
pub struct SearchRow {
    /// The issue fields selected from the content table.
    pub row: IssueRow,
    /// Excerpt produced by FTS5, with the service's private markers.
    pub snippet: String,
}

impl<'r> FromRow<'r, SqliteRow> for SearchRow {
    fn from_row(row: &'r SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            row: IssueRow::from_row(row)?,
            snippet: row.try_get("snippet")?,
        })
    }
}

/// Selects the issue columns plus a snippet around the best match.
///
/// The markers are private-use characters rather than HTML tags: the service
/// escapes the excerpt before turning them into `<mark>`/`</mark>`, so text
/// that itself contains markup cannot inject any.
const SEARCH_SELECT: &str = "\
SELECT issue.id, issue.tenant_id, issue.number, issue.title, issue.description, issue.status, \
       issue.priority, issue.due_date, issue.position, issue.parent_id, issue.revision, \
       issue.archived_at, issue.created_at, issue.updated_at, \
       snippet(issue_fts, -1, '\u{e000}', '\u{e001}', '…', 32) AS snippet \
FROM issue_fts JOIN issue ON issue.rowid = issue_fts.rowid \
WHERE issue_fts MATCH ? AND issue.tenant_id = ? AND issue.archived_at IS NULL \
ORDER BY bm25(issue_fts), issue.updated_at DESC, issue.id ASC \
LIMIT ?";

/// Searches the tenant's active issues with an FTS5 match expression.
///
/// Tenancy and archival are applied to the content table, not the index: the
/// FTS table only answers "which rows match"; the join decides whether the
/// caller may see them.
pub async fn search(
    pool: &DatabasePool,
    tenant: TenantId,
    match_expression: &str,
    limit: i64,
) -> Result<Vec<SearchRow>, sqlx::Error> {
    query_as::<_, SearchRow>(SEARCH_SELECT)
        .bind(match_expression)
        .bind(tenant.to_string())
        .bind(limit)
        .fetch_all(pool)
        .await
}
