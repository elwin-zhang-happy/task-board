//! Business rules for comments: validation, one-level replies, and cleanup.

use std::collections::BTreeMap;

use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    AppState,
    modules::comments::{
        dto::{Comment, CommentList, CreateComment, UpdateComment},
        repo::{self, NewComment},
    },
    platform::{error::AppError, tenant::TenantId},
};

const MAX_BODY_CHARS: usize = 20_000;

/// Accumulates field-level validation errors into a single 422 response.
#[derive(Default)]
struct FieldErrors(BTreeMap<String, String>);

impl FieldErrors {
    fn add(&mut self, field: &str, code: &str) {
        self.0
            .entry(field.to_owned())
            .or_insert_with(|| code.to_owned());
    }

    fn finish(self) -> Result<(), AppError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(AppError::Validation { fields: self.0 })
        }
    }
}

fn missing_field(field: &str) -> AppError {
    AppError::Unexpected(anyhow::anyhow!(
        "validated field `{field}` was unexpectedly missing"
    ))
}

fn field_error(field: &str, code: &str) -> AppError {
    let mut fields = BTreeMap::new();
    fields.insert(field.to_owned(), code.to_owned());
    AppError::Validation { fields }
}

/// Publishes a comment change so open timelines reload.
///
/// The payload names the issue too, so a client can skip the event when that
/// panel is closed.
fn publish_comment(state: &AppState, tenant: TenantId, comment: &Comment) {
    state.events().publish(
        tenant,
        "comment.updated",
        serde_json::json!({ "issue_id": comment.issue_id, "comment": comment }),
    );
}

fn now_rfc3339() -> Result<String, AppError> {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))
}

/// Trims and validates a comment body.
fn validate_body(raw: Option<&str>, errors: &mut FieldErrors) -> Option<String> {
    match raw {
        None => {
            errors.add("body", "required");
            None
        }
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                errors.add("body", "required");
                None
            } else if trimmed.chars().count() > MAX_BODY_CHARS {
                errors.add("body", "too_long");
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    }
}

/// Parses a parent comment id into a canonical UUID.
fn normalize_parent_id(value: &str, errors: &mut FieldErrors) -> Option<String> {
    match Uuid::parse_str(value) {
        Ok(uuid) => Some(uuid.to_string()),
        Err(_) => {
            errors.add("parent_id", "invalid");
            None
        }
    }
}

/// Lists every comment of one issue, oldest first.
///
/// The issue must belong to the tenant; a cross-tenant id is indistinguishable
/// from a missing one and returns `404`.
pub async fn list(
    state: &AppState,
    tenant: TenantId,
    issue_id: &str,
) -> Result<CommentList, AppError> {
    let mut conn = state.pool.acquire().await?;
    if !repo::issue_exists(&mut conn, tenant, issue_id).await? {
        return Err(AppError::NotFound { resource: "issue" });
    }

    let rows = repo::list(&mut conn, tenant, issue_id).await?;
    let items = rows
        .into_iter()
        .map(repo::row_to_comment)
        .collect::<Vec<_>>();
    let total = items.len() as i64;

    Ok(CommentList { items, total })
}

/// Creates a user comment or a one-level reply.
pub async fn create(
    state: &AppState,
    tenant: TenantId,
    issue_id: &str,
    input: CreateComment,
) -> Result<Comment, AppError> {
    let mut errors = FieldErrors::default();
    let body = validate_body(input.body.as_deref(), &mut errors);
    let parent_id = match input.parent_id.as_deref() {
        Some(raw) => normalize_parent_id(raw, &mut errors),
        None => None,
    };
    errors.finish()?;

    let body = body.ok_or_else(|| missing_field("body"))?;
    let issue_id = issue_id.to_owned();

    let comment = state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                if !repo::issue_exists(conn, tenant, &issue_id).await? {
                    return Err(AppError::NotFound { resource: "issue" });
                }

                if let Some(parent_id) = parent_id.as_deref() {
                    match repo::get(conn, tenant, parent_id).await? {
                        None => return Err(field_error("parent_id", "unknown")),
                        Some(parent) => {
                            // A reply must belong to the same issue; saying
                            // "unknown" keeps another issue's comment private.
                            if parent.issue_id != issue_id {
                                return Err(field_error("parent_id", "unknown"));
                            }
                            if parent.parent_id.is_some() {
                                return Err(field_error("parent_id", "nested"));
                            }
                        }
                    }
                }

                let now = now_rfc3339()?;
                let id = Uuid::now_v7().to_string();
                let new = NewComment {
                    id: &id,
                    issue_id: &issue_id,
                    parent_id: parent_id.as_deref(),
                    body: &body,
                    now: &now,
                };
                repo::insert(conn, tenant, &new).await?;

                let row = repo::get(conn, tenant, &id).await?.ok_or_else(|| {
                    AppError::Unexpected(anyhow::anyhow!("created comment missing"))
                })?;
                Ok(repo::row_to_comment(row))
            })
        })
        .await?;
    publish_comment(state, tenant, &comment);
    Ok(comment)
}

/// Replaces a comment body. Re-submitting the same body is a no-op.
pub async fn update(
    state: &AppState,
    tenant: TenantId,
    id: &str,
    input: UpdateComment,
) -> Result<Comment, AppError> {
    let mut errors = FieldErrors::default();
    let body_change = match input.body {
        None => None,
        Some(None) => {
            errors.add("body", "not_nullable");
            None
        }
        Some(Some(raw)) => validate_body(Some(raw.as_str()), &mut errors),
    };
    errors.finish()?;

    let id = id.to_owned();
    let comment = state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let current = repo::get(conn, tenant, &id)
                    .await?
                    .ok_or(AppError::NotFound {
                        resource: "comment",
                    })?;
                let current = repo::row_to_comment(current);

                let Some(body) = body_change else {
                    return Ok(current);
                };
                if body == current.body {
                    return Ok(current);
                }

                let now = now_rfc3339()?;
                match repo::update_body(conn, tenant, &id, &body, &now).await? {
                    Some(row) => Ok(repo::row_to_comment(row)),
                    None => Err(AppError::NotFound {
                        resource: "comment",
                    }),
                }
            })
        })
        .await?;
    publish_comment(state, tenant, &comment);
    Ok(comment)
}

/// Deletes a comment and its direct replies.
pub async fn delete(state: &AppState, tenant: TenantId, id: &str) -> Result<Comment, AppError> {
    let id = id.to_owned();
    let comment = state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let current = repo::get(conn, tenant, &id)
                    .await?
                    .ok_or(AppError::NotFound {
                        resource: "comment",
                    })?;
                let current = repo::row_to_comment(current);

                repo::delete_replies(conn, tenant, &id).await?;
                repo::delete(conn, tenant, &id).await?;

                Ok(current)
            })
        })
        .await?;
    publish_comment(state, tenant, &comment);
    Ok(comment)
}
