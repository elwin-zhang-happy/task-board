//! Business rules for issues: validation, numbering, transactions, revisions.

use std::collections::BTreeMap;

use time::{Date, Month, OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    AppState,
    modules::{
        issues::{
            dto::{CreateIssue, Issue, IssueList, ListIssuesQuery, UpdateIssue},
            repo::{self, IssueChanges, IssueFilters, NewIssue},
        },
        meta::PRIORITIES,
    },
    platform::{error::AppError, tenant::TenantId},
};

const DEFAULT_STATUS: &str = "backlog";
const DEFAULT_PRIORITY: &str = "none";
const MAX_TITLE_CHARS: usize = 200;
const MAX_DESCRIPTION_CHARS: usize = 20_000;
const MAX_QUERY_CHARS: usize = 200;
const DEFAULT_LIMIT: u32 = 2000;
const MAX_LIMIT: u32 = 2000;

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

fn now_rfc3339() -> Result<String, AppError> {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))
}

fn validate_title(raw: Option<&str>, errors: &mut FieldErrors) -> Option<String> {
    match raw {
        None => {
            errors.add("title", "required");
            None
        }
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                errors.add("title", "required");
                None
            } else if trimmed.chars().count() > MAX_TITLE_CHARS {
                errors.add("title", "too_long");
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    }
}

fn validate_description(raw: &str, errors: &mut FieldErrors) -> Option<String> {
    if raw.chars().count() > MAX_DESCRIPTION_CHARS {
        errors.add("description", "too_long");
        None
    } else {
        Some(raw.to_owned())
    }
}

fn validate_priority(raw: &str, errors: &mut FieldErrors) -> Option<String> {
    if PRIORITIES.contains(&raw) {
        Some(raw.to_owned())
    } else {
        errors.add("priority", "invalid");
        None
    }
}

fn validate_due_date(raw: &str, errors: &mut FieldErrors) -> Option<String> {
    if is_valid_due_date(raw) {
        Some(raw.to_owned())
    } else {
        errors.add("due_date", "invalid");
        None
    }
}

/// Returns whether `value` is a real `YYYY-MM-DD` calendar date.
fn is_valid_due_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let digit_positions = [0, 1, 2, 3, 5, 6, 8, 9];
    if !digit_positions
        .iter()
        .all(|&index| bytes[index].is_ascii_digit())
    {
        return false;
    }

    let (Ok(year), Ok(month), Ok(day)) = (
        value[0..4].parse::<i32>(),
        value[5..7].parse::<u8>(),
        value[8..10].parse::<u8>(),
    ) else {
        return false;
    };
    let Ok(month) = Month::try_from(month) else {
        return false;
    };

    Date::from_calendar_date(year, month, day).is_ok()
}

/// Creates an issue, allocating its number and position in one write transaction.
pub async fn create(
    state: &AppState,
    tenant: TenantId,
    input: CreateIssue,
) -> Result<Issue, AppError> {
    let mut errors = FieldErrors::default();

    let title = validate_title(input.title.as_deref(), &mut errors);
    let description = match input.description.as_deref() {
        Some(value) => validate_description(value, &mut errors),
        None => Some(String::new()),
    };
    let priority = match input.priority.as_deref() {
        Some(value) => validate_priority(value, &mut errors),
        None => Some(DEFAULT_PRIORITY.to_owned()),
    };
    let due_date = match input.due_date.as_deref() {
        Some(value) => validate_due_date(value, &mut errors),
        None => None,
    };

    let status = input.status.as_deref().unwrap_or(DEFAULT_STATUS).to_owned();
    if !repo::status_exists(&state.pool, tenant, &status).await? {
        errors.add("status", "unknown");
    }

    errors.finish()?;

    let title = title.ok_or_else(|| missing_field("title"))?;
    let description = description.ok_or_else(|| missing_field("description"))?;
    let priority = priority.ok_or_else(|| missing_field("priority"))?;

    state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let number = repo::next_number(conn, tenant).await?;
                let position = repo::next_position(conn, tenant, &status).await?;
                let now = now_rfc3339()?;
                let id = Uuid::now_v7().to_string();

                {
                    let new = NewIssue {
                        id: &id,
                        number,
                        title: &title,
                        description: &description,
                        status: &status,
                        priority: &priority,
                        due_date: due_date.as_deref(),
                        position,
                        now: &now,
                    };
                    repo::insert(conn, tenant, &new).await?;
                }

                Ok(Issue {
                    id,
                    tenant_id: tenant.to_string(),
                    number,
                    title,
                    description,
                    status,
                    priority,
                    due_date,
                    position,
                    revision: 0,
                    labels: Vec::new(),
                    archived_at: None,
                    created_at: now.clone(),
                    updated_at: now,
                })
            })
        })
        .await
}

/// Lists issues for the tenant, validating filters first.
pub async fn list(
    state: &AppState,
    tenant: TenantId,
    query: ListIssuesQuery,
) -> Result<IssueList, AppError> {
    let ListIssuesQuery {
        include_archived,
        status,
        priority,
        label_id,
        q,
        limit,
        offset,
    } = query;
    let mut errors = FieldErrors::default();

    if let Some(priority_value) = priority.as_deref()
        && !PRIORITIES.contains(&priority_value)
    {
        errors.add("priority", "invalid");
    }
    if let Some(status_value) = status.as_deref()
        && !repo::status_exists(&state.pool, tenant, status_value).await?
    {
        errors.add("status", "unknown");
    }

    let label_id = match label_id {
        None => None,
        Some(raw) => match Uuid::parse_str(&raw) {
            Ok(uuid) => Some(uuid.to_string()),
            Err(_) => {
                errors.add("label_id", "invalid");
                None
            }
        },
    };

    let q = match q {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.chars().count() > MAX_QUERY_CHARS {
                errors.add("q", "too_long");
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    };

    errors.finish()?;

    let filters = IssueFilters {
        include_archived: include_archived.unwrap_or(false),
        status,
        priority,
        label_id,
        q,
        limit: i64::from(limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT)),
        offset: i64::from(offset.unwrap_or(0)),
    };

    let (rows, total) = repo::list(&state.pool, tenant, &filters).await?;
    Ok(IssueList {
        items: rows.into_iter().map(repo::row_to_issue).collect(),
        total,
    })
}

/// Loads a single issue, including archived issues.
pub async fn get(state: &AppState, tenant: TenantId, id: &str) -> Result<Issue, AppError> {
    repo::get(&state.pool, tenant, id)
        .await?
        .map(repo::row_to_issue)
        .ok_or(AppError::NotFound { resource: "issue" })
}

/// Applies a partial update to a non-archived issue.
pub async fn update(
    state: &AppState,
    tenant: TenantId,
    id: &str,
    input: UpdateIssue,
) -> Result<Issue, AppError> {
    let expected_revision = input.expected_revision;
    let mut errors = FieldErrors::default();

    let mut title_change: Option<String> = None;
    if let Some(value) = input.title {
        match value {
            None => errors.add("title", "required"),
            Some(raw) => {
                if let Some(valid) = validate_title(Some(raw.as_str()), &mut errors) {
                    title_change = Some(valid);
                }
            }
        }
    }

    let mut description_change: Option<String> = None;
    if let Some(value) = input.description {
        match value {
            None => errors.add("description", "not_nullable"),
            Some(raw) => {
                if let Some(valid) = validate_description(raw.as_str(), &mut errors) {
                    description_change = Some(valid);
                }
            }
        }
    }

    let mut priority_change: Option<String> = None;
    if let Some(value) = input.priority {
        match value {
            None => errors.add("priority", "not_nullable"),
            Some(raw) => {
                if let Some(valid) = validate_priority(raw.as_str(), &mut errors) {
                    priority_change = Some(valid);
                }
            }
        }
    }

    let mut due_date_change: Option<Option<String>> = None;
    if let Some(value) = input.due_date {
        match value {
            None => due_date_change = Some(None),
            Some(raw) => {
                if let Some(valid) = validate_due_date(raw.as_str(), &mut errors) {
                    due_date_change = Some(Some(valid));
                }
            }
        }
    }

    if input.status.is_some() {
        errors.add("status", "not_allowed");
    }

    errors.finish()?;

    let id = id.to_owned();
    state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let current = repo::get_active(conn, tenant, &id)
                    .await?
                    .ok_or(AppError::NotFound { resource: "issue" })?;
                let current = repo::row_to_issue(current);

                if let Some(expected) = expected_revision
                    && expected != current.revision
                {
                    return Err(AppError::RevisionConflict);
                }

                let title = title_change.unwrap_or_else(|| current.title.clone());
                let description = description_change.unwrap_or_else(|| current.description.clone());
                let priority = priority_change.unwrap_or_else(|| current.priority.clone());
                let due_date = due_date_change.unwrap_or_else(|| current.due_date.clone());

                if title == current.title
                    && description == current.description
                    && priority == current.priority
                    && due_date == current.due_date
                {
                    return Ok(current);
                }

                let now = now_rfc3339()?;

                let changes = IssueChanges {
                    title: &title,
                    description: &description,
                    priority: &priority,
                    due_date: due_date.as_deref(),
                };

                match repo::update(conn, tenant, &id, current.revision, &changes, &now).await? {
                    Some(row) => Ok(repo::row_to_issue(row)),
                    None => Err(AppError::RevisionConflict),
                }
            })
        })
        .await
}

/// Archives an issue. Re-archiving an archived issue returns it unchanged.
pub async fn archive(state: &AppState, tenant: TenantId, id: &str) -> Result<Issue, AppError> {
    let id = id.to_owned();
    state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let current = repo::get_any(conn, tenant, &id)
                    .await?
                    .ok_or(AppError::NotFound { resource: "issue" })?;
                let current = repo::row_to_issue(current);

                if current.archived_at.is_some() {
                    return Ok(current);
                }

                let now = now_rfc3339()?;
                match repo::archive(conn, tenant, &id, &now).await? {
                    Some(row) => Ok(repo::row_to_issue(row)),
                    None => Ok(current),
                }
            })
        })
        .await
}
