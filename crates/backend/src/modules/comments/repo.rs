//! Tenant-guarded SQL for issue comments.

use sqlx::{query::query, query_as::query_as, query_scalar::query_scalar, row::Row};
use sqlx_sqlite::{SqliteConnection, SqliteRow};

use crate::{modules::comments::dto::Comment, platform::tenant::TenantId};

/// One comment row as selected by the queries below.
#[derive(Debug)]
pub struct CommentRow {
    /// Comment identifier.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Issue the comment belongs to.
    pub issue_id: String,
    /// Parent comment when this is a reply.
    pub parent_id: Option<String>,
    /// `user`, `agent`, or `system`.
    pub author_type: String,
    /// Display name for non-user authors.
    pub author_name: Option<String>,
    /// Plain-text body.
    pub body: String,
    /// Creation timestamp.
    pub created_at: String,
    /// Last edit timestamp.
    pub updated_at: String,
}

impl<'r> sqlx::from_row::FromRow<'r, SqliteRow> for CommentRow {
    fn from_row(row: &'r SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            tenant_id: row.try_get("tenant_id")?,
            issue_id: row.try_get("issue_id")?,
            parent_id: row.try_get("parent_id")?,
            author_type: row.try_get("author_type")?,
            author_name: row.try_get("author_name")?,
            body: row.try_get("body")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

/// Values required to insert a new comment.
pub struct NewComment<'a> {
    /// Pre-generated comment UUID.
    pub id: &'a str,
    /// Issue the comment belongs to.
    pub issue_id: &'a str,
    /// Parent comment when this is a reply.
    pub parent_id: Option<&'a str>,
    /// Trimmed plain-text body.
    pub body: &'a str,
    /// RFC 3339 timestamp used for `created_at` and `updated_at`.
    pub now: &'a str,
}

/// Maps a raw row into the API representation.
pub fn row_to_comment(row: CommentRow) -> Comment {
    Comment {
        id: row.id,
        tenant_id: row.tenant_id,
        issue_id: row.issue_id,
        parent_id: row.parent_id,
        author_type: row.author_type,
        author_name: row.author_name,
        body: row.body,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

const SELECT_ANY: &str = "\
SELECT id, tenant_id, issue_id, parent_id, author_type, author_name, body, created_at, updated_at \
FROM issue_comment WHERE tenant_id = ? AND id = ?";

const SELECT_ISSUE: &str = "\
SELECT id, tenant_id, issue_id, parent_id, author_type, author_name, body, created_at, updated_at \
FROM issue_comment WHERE tenant_id = ? AND issue_id = ? \
ORDER BY created_at ASC, id ASC";

const UPDATE_RETURNING: &str = "\
UPDATE issue_comment SET body = ?, updated_at = ? \
WHERE tenant_id = ? AND id = ? \
RETURNING id, tenant_id, issue_id, parent_id, author_type, author_name, body, created_at, updated_at";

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

/// Loads one comment, scoped to the tenant.
pub async fn get(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<Option<CommentRow>, sqlx::Error> {
    query_as::<_, CommentRow>(SELECT_ANY)
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Lists every comment of one issue, oldest first.
pub async fn list(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    issue_id: &str,
) -> Result<Vec<CommentRow>, sqlx::Error> {
    query_as::<_, CommentRow>(SELECT_ISSUE)
        .bind(tenant.to_string())
        .bind(issue_id)
        .fetch_all(&mut *conn)
        .await
}

/// Inserts a user comment inside a write transaction.
pub async fn insert(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    new: &NewComment<'_>,
) -> Result<(), sqlx::Error> {
    query(
        "INSERT INTO issue_comment \
         (id, tenant_id, issue_id, parent_id, author_type, author_name, body, metadata, \
          created_at, updated_at) \
         VALUES (?, ?, ?, ?, 'user', NULL, ?, NULL, ?, ?)",
    )
    .bind(new.id)
    .bind(tenant.to_string())
    .bind(new.issue_id)
    .bind(new.parent_id)
    .bind(new.body)
    .bind(new.now)
    .bind(new.now)
    .execute(&mut *conn)
    .await?;

    Ok(())
}

/// Replaces a comment body, returning the updated row.
pub async fn update_body(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
    body: &str,
    now: &str,
) -> Result<Option<CommentRow>, sqlx::Error> {
    query_as::<_, CommentRow>(UPDATE_RETURNING)
        .bind(body)
        .bind(now)
        .bind(tenant.to_string())
        .bind(id)
        .fetch_optional(&mut *conn)
        .await
}

/// Deletes the direct replies of one comment.
///
/// Replies are one level deep, so this also clears everything that hangs off
/// the comment.
pub async fn delete_replies(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    parent_id: &str,
) -> Result<(), sqlx::Error> {
    query("DELETE FROM issue_comment WHERE tenant_id = ? AND parent_id = ?")
        .bind(tenant.to_string())
        .bind(parent_id)
        .execute(&mut *conn)
        .await?;

    Ok(())
}

/// Deletes one comment.
pub async fn delete(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<(), sqlx::Error> {
    query("DELETE FROM issue_comment WHERE tenant_id = ? AND id = ?")
        .bind(tenant.to_string())
        .bind(id)
        .execute(&mut *conn)
        .await?;

    Ok(())
}
