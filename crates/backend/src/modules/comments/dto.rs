//! Request and response shapes for the Comment API.

use serde::{Deserialize, Deserializer, Serialize};

/// Deserializer that distinguishes an absent field from an explicit `null`.
///
/// Mirrors the issue DTO: a comment body is never nullable, so `null` is
/// rejected instead of being treated as "leave unchanged".
fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Body accepted by `POST /api/issues/{id}/comments`.
///
/// Both fields are optional so validation errors become `422` field errors
/// instead of serde `400`s.
#[derive(Debug, Default, Deserialize)]
pub struct CreateComment {
    /// Comment text; trimmed, required, at most 20,000 characters.
    #[serde(default)]
    pub body: Option<String>,
    /// Top-level comment this one replies to; replies cannot nest further.
    #[serde(default)]
    pub parent_id: Option<String>,
}

/// Body accepted by `PATCH /api/comments/{id}`.
///
/// Only the body is editable. Absent fields are left unchanged; an explicit
/// `null` is rejected.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateComment {
    /// New comment text; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub body: Option<Option<String>>,
}

/// Full comment representation returned by the API.
#[derive(Clone, Debug, Serialize)]
pub struct Comment {
    /// UUID of the comment.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Issue the comment belongs to.
    pub issue_id: String,
    /// Parent comment when this is a one-level reply.
    pub parent_id: Option<String>,
    /// `user`, `agent`, or `system`.
    pub author_type: String,
    /// Display name for non-user authors; users render as "我".
    pub author_name: Option<String>,
    /// Plain-text comment body.
    pub body: String,
    /// Creation timestamp (RFC 3339 UTC).
    pub created_at: String,
    /// Last edit timestamp (RFC 3339 UTC).
    pub updated_at: String,
}

/// Comment list response.
#[derive(Debug, Serialize)]
pub struct CommentList {
    /// Comments for the issue, oldest first.
    pub items: Vec<Comment>,
    /// Number of comments in `items`.
    pub total: i64,
}
