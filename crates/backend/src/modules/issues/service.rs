//! Business rules for issues: validation, numbering, transactions, revisions.

use std::collections::{BTreeMap, HashSet};

use sqlx::executor::Executor;
use sqlx_sqlite::{Sqlite, SqliteConnection};
use time::{Date, Month, OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    AppState,
    modules::{
        issues::{
            dto::{
                CreateIssue, Issue, IssueList, LabelRef, ListIssuesQuery, MoveIssue, MoveResult,
                SiblingUpdate, UpdateIssue,
            },
            repo::{self, ColumnCard, IssueChanges, IssueFilters, NewIssue},
        },
        meta::PRIORITIES,
    },
    platform::{
        error::AppError,
        position::{position_between, rebalanced_position},
        tenant::TenantId,
    },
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

/// Parses label ids into canonical UUIDs, collapsing duplicates.
fn normalize_label_ids(raw: &[String], errors: &mut FieldErrors) -> Option<Vec<String>> {
    let mut seen = HashSet::new();
    let mut ids = Vec::with_capacity(raw.len());

    for value in raw {
        match Uuid::parse_str(value) {
            Ok(uuid) => {
                let id = uuid.to_string();
                if seen.insert(id.clone()) {
                    ids.push(id);
                }
            }
            Err(_) => {
                errors.add("label_ids", "invalid");
                return None;
            }
        }
    }

    Some(ids)
}

/// Rejects label ids that do not exist for the tenant.
///
/// Cross-tenant ids land here as "unknown", so a caller cannot learn whether
/// another tenant owns them.
async fn ensure_labels_exist(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    label_ids: &[String],
) -> Result<(), AppError> {
    if label_ids.is_empty() {
        return Ok(());
    }

    let existing = repo::existing_label_ids(conn, tenant, label_ids).await?;
    if existing.len() != label_ids.len() {
        let mut fields = BTreeMap::new();
        fields.insert("label_ids".to_owned(), "unknown".to_owned());
        return Err(AppError::Validation { fields });
    }

    Ok(())
}

/// Loads the labels of one issue through any SQLx executor.
async fn fetch_labels<'e, E>(
    executor: E,
    tenant: TenantId,
    issue_id: &str,
) -> Result<Vec<LabelRef>, AppError>
where
    E: Executor<'e, Database = Sqlite>,
{
    let ids = [issue_id.to_owned()];
    let mut labels = repo::labels_for_issues(executor, tenant, &ids).await?;
    Ok(labels.remove(issue_id).unwrap_or_default())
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
    let label_ids = match input.label_ids.as_deref() {
        Some(raw) => normalize_label_ids(raw, &mut errors),
        None => Some(Vec::new()),
    };

    let status = input.status.as_deref().unwrap_or(DEFAULT_STATUS).to_owned();
    if !repo::status_exists(&state.pool, tenant, &status).await? {
        errors.add("status", "unknown");
    }

    errors.finish()?;

    let title = title.ok_or_else(|| missing_field("title"))?;
    let description = description.ok_or_else(|| missing_field("description"))?;
    let priority = priority.ok_or_else(|| missing_field("priority"))?;
    let label_ids = label_ids.ok_or_else(|| missing_field("label_ids"))?;

    state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                ensure_labels_exist(conn, tenant, &label_ids).await?;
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
                repo::replace_labels(conn, tenant, &id, &label_ids).await?;
                let labels = fetch_labels(&mut *conn, tenant, &id).await?;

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
                    labels,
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
    let issue_ids = rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
    let mut labels = repo::labels_for_issues(&state.pool, tenant, &issue_ids).await?;

    Ok(IssueList {
        items: rows
            .into_iter()
            .map(|row| {
                let issue_labels = labels.remove(&row.id).unwrap_or_default();
                repo::row_to_issue(row, issue_labels)
            })
            .collect(),
        total,
    })
}

/// Loads a single issue, including archived issues.
pub async fn get(state: &AppState, tenant: TenantId, id: &str) -> Result<Issue, AppError> {
    let row = repo::get(&state.pool, tenant, id)
        .await?
        .ok_or(AppError::NotFound { resource: "issue" })?;
    let labels = fetch_labels(&state.pool, tenant, id).await?;
    Ok(repo::row_to_issue(row, labels))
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

    let mut label_change: Option<Option<Vec<String>>> = None;
    if let Some(value) = input.label_ids {
        match value {
            None => label_change = Some(None),
            Some(raw) => {
                if let Some(valid) = normalize_label_ids(&raw, &mut errors) {
                    label_change = Some(Some(valid));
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
                let current_row = repo::get_active(conn, tenant, &id)
                    .await?
                    .ok_or(AppError::NotFound { resource: "issue" })?;
                let current_labels = fetch_labels(&mut *conn, tenant, &id).await?;
                let current = repo::row_to_issue(current_row, current_labels);

                if let Some(expected) = expected_revision
                    && expected != current.revision
                {
                    return Err(AppError::RevisionConflict);
                }

                let title = title_change.unwrap_or_else(|| current.title.clone());
                let description = description_change.unwrap_or_else(|| current.description.clone());
                let priority = priority_change.unwrap_or_else(|| current.priority.clone());
                let due_date = due_date_change.unwrap_or_else(|| current.due_date.clone());

                // The label request is a full replacement, so compare it as a
                // set: reordering the ids is not an edit and must not bump the
                // revision.
                let labels_changed = match &label_change {
                    None => false,
                    Some(None) => !current.labels.is_empty(),
                    Some(Some(ids)) => {
                        let mut before = current
                            .labels
                            .iter()
                            .map(|label| label.id.as_str())
                            .collect::<Vec<_>>();
                        before.sort_unstable();
                        let mut after = ids.iter().map(String::as_str).collect::<Vec<_>>();
                        after.sort_unstable();
                        before != after
                    }
                };

                if title == current.title
                    && description == current.description
                    && priority == current.priority
                    && due_date == current.due_date
                    && !labels_changed
                {
                    return Ok(current);
                }

                if let Some(Some(ids)) = &label_change
                    && labels_changed
                {
                    ensure_labels_exist(conn, tenant, ids).await?;
                }

                let now = now_rfc3339()?;

                let changes = IssueChanges {
                    title: &title,
                    description: &description,
                    priority: &priority,
                    due_date: due_date.as_deref(),
                };

                let row = match repo::update(conn, tenant, &id, current.revision, &changes, &now)
                    .await?
                {
                    Some(row) => row,
                    None => return Err(AppError::RevisionConflict),
                };

                if labels_changed {
                    let ids = match &label_change {
                        Some(Some(ids)) => ids.as_slice(),
                        _ => &[],
                    };
                    repo::replace_labels(conn, tenant, &id, ids).await?;
                }

                let labels = fetch_labels(&mut *conn, tenant, &id).await?;
                Ok(repo::row_to_issue(row, labels))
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
                let current_row = repo::get_any(conn, tenant, &id)
                    .await?
                    .ok_or(AppError::NotFound { resource: "issue" })?;
                let current_labels = fetch_labels(&mut *conn, tenant, &id).await?;
                let current = repo::row_to_issue(current_row, current_labels);

                if current.archived_at.is_some() {
                    return Ok(current);
                }

                let now = now_rfc3339()?;
                match repo::archive(conn, tenant, &id, &now).await? {
                    Some(row) => {
                        let labels = fetch_labels(&mut *conn, tenant, &id).await?;
                        Ok(repo::row_to_issue(row, labels))
                    }
                    None => Ok(current),
                }
            })
        })
        .await
}

/// Moves an issue to `status` and to the slot described by its neighbours.
///
/// Positions are computed server-side: the client only reports the cards that
/// will sit above (`after_id`) and below (`before_id`) the moved card. A stale
/// or inconsistent request returns `409 position_conflict`, a stale optimistic
/// guard returns `409 revision_conflict`, and a request whose outcome already
/// holds is a no-op so clients can retry safely.
pub async fn move_issue(
    state: &AppState,
    tenant: TenantId,
    id: &str,
    input: MoveIssue,
) -> Result<MoveResult, AppError> {
    let MoveIssue {
        status,
        after_id,
        before_id,
        expected_revision,
        expected_status,
    } = input;

    let mut errors = FieldErrors::default();

    let status = match status.as_deref().map(str::trim) {
        Some(value) if !value.is_empty() => Some(value.to_owned()),
        _ => {
            errors.add("status", "required");
            None
        }
    };
    if let Some(value) = status.as_deref()
        && !repo::status_exists(&state.pool, tenant, value).await?
    {
        errors.add("status", "unknown");
    }

    for (field, anchor) in [
        ("after_id", after_id.as_deref()),
        ("before_id", before_id.as_deref()),
    ] {
        if let Some(anchor) = anchor {
            if anchor.trim().is_empty() {
                errors.add(field, "invalid");
            } else if anchor.eq_ignore_ascii_case(id) {
                errors.add(field, "self");
            }
        }
    }
    if let (Some(after), Some(before)) = (after_id.as_deref(), before_id.as_deref())
        && after.eq_ignore_ascii_case(before)
    {
        errors.add("after_id", "duplicate");
        errors.add("before_id", "duplicate");
    }

    errors.finish()?;

    let status = status.ok_or_else(|| missing_field("status"))?;
    let id = id.to_owned();

    state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let current = repo::get_active(conn, tenant, &id)
                    .await?
                    .ok_or(AppError::NotFound { resource: "issue" })?;
                let current_labels = fetch_labels(&mut *conn, tenant, &id).await?;
                let current = repo::row_to_issue(current, current_labels);

                let column = repo::list_column(conn, tenant, &status, &id).await?;

                // `before_id` names the card above the slot and `after_id` the
                // card below it, matching the design's position arithmetic.
                let before_index = match before_id.as_deref() {
                    None => -1,
                    Some(anchor) => match index_of(&column, anchor) {
                        Some(index) => index as isize,
                        None => return Err(anchor_error(conn, tenant, anchor).await?),
                    },
                };
                let after_index = match after_id.as_deref() {
                    None => column.len() as isize,
                    Some(anchor) => match index_of(&column, anchor) {
                        Some(index) => index as isize,
                        None => return Err(anchor_error(conn, tenant, anchor).await?),
                    },
                };

                // The two anchors must be adjacent: the moved card lands in the
                // only slot between them.
                if after_index != before_index + 1 {
                    return Err(AppError::PositionConflict);
                }

                // A replay that finds the card already in the requested slot
                // changes nothing, so it also ignores stale optimistic guards.
                if current.status == status {
                    let current_index = insertion_index(&column, current.position, &id);
                    let card_above = current_index
                        .checked_sub(1)
                        .map(|index| column[index].id.as_str());
                    let card_below = column.get(current_index).map(|card| card.id.as_str());
                    let replay =
                        card_above == before_id.as_deref() && card_below == after_id.as_deref();
                    if replay {
                        return Ok(MoveResult {
                            issue: current,
                            sibling_updates: Vec::new(),
                        });
                    }
                }

                if let Some(expected) = expected_revision
                    && expected != current.revision
                {
                    return Err(AppError::RevisionConflict);
                }
                if let Some(expected) = expected_status.as_deref()
                    && expected != current.status
                {
                    return Err(AppError::RevisionConflict);
                }

                let previous_position =
                    (before_index >= 0).then(|| column[before_index as usize].position);
                let next_position = (after_index < column.len() as isize)
                    .then(|| column[after_index as usize].position);

                let now = now_rfc3339()?;
                let mut sibling_updates = Vec::new();

                let new_position = match position_between(previous_position, next_position) {
                    Some(position) => {
                        if current.status == status && position == current.position {
                            return Ok(MoveResult {
                                issue: current,
                                sibling_updates: Vec::new(),
                            });
                        }
                        position
                    }
                    None => {
                        // The neighbours are too close: renumber the whole column.
                        let slot = (before_index + 1) as usize;
                        let plan = rebalanced_column(&column, &id, slot);
                        let moved_position = plan
                            .iter()
                            .find(|entry| entry.id == id)
                            .map(|entry| entry.position)
                            .ok_or_else(|| {
                                AppError::Unexpected(anyhow::anyhow!(
                                    "moved issue missing from its rebalanced column"
                                ))
                            })?;

                        for entry in plan {
                            if entry.id == id {
                                continue;
                            }
                            if entry.previous != Some(entry.position) {
                                repo::update_position(
                                    conn,
                                    tenant,
                                    &status,
                                    &entry.id,
                                    entry.position,
                                )
                                .await?;
                                sibling_updates.push(SiblingUpdate {
                                    id: entry.id,
                                    position: entry.position,
                                });
                            }
                        }

                        // The moved card can already sit on its rebalanced value;
                        // then only its siblings moved and its revision stays put.
                        if current.status == status && moved_position == current.position {
                            return Ok(MoveResult {
                                issue: current,
                                sibling_updates,
                            });
                        }

                        moved_position
                    }
                };

                let updated = repo::apply_move(
                    conn,
                    tenant,
                    &id,
                    current.revision,
                    &status,
                    new_position,
                    &now,
                )
                .await?
                .ok_or(AppError::RevisionConflict)?;

                let labels = fetch_labels(&mut *conn, tenant, &id).await?;

                Ok(MoveResult {
                    issue: repo::row_to_issue(updated, labels),
                    sibling_updates,
                })
            })
        })
        .await
}

/// Finds an anchor inside the target column listing.
fn index_of(column: &[ColumnCard], id: &str) -> Option<usize> {
    column.iter().position(|card| card.id == id)
}

/// Returns where the moved card would sit in the listing order.
///
/// The listing excludes the moved card, so this is the index it would have if
/// it were included: positions order first, then identifiers, matching the
/// board and list queries. It is therefore the *count* of cards that sort
/// before the moved card — not the position of the first one, which is what
/// `position()` would give.
fn insertion_index(column: &[ColumnCard], position: f64, id: &str) -> usize {
    // A card sorts before the moved card when its position is smaller, or when
    // it ties and its identifier is smaller. The moved card is not in the
    // listing, so it needs no special case.
    column
        .iter()
        .filter(|card| (card.position, card.id.as_str()) < (position, id))
        .count()
}

/// Explains why an anchor that is absent from the target column is unusable.
///
/// An anchor missing from the tenant is a `404`; one that exists in the tenant
/// but was archived or moved to another column is a stale request (`409`).
/// Both stay indistinguishable from "does not exist" for cross-tenant callers.
async fn anchor_error(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    anchor: &str,
) -> Result<AppError, AppError> {
    match repo::get_any(conn, tenant, anchor).await? {
        Some(_) => Ok(AppError::PositionConflict),
        None => Ok(AppError::NotFound { resource: "issue" }),
    }
}

/// One card of a rebalanced column together with its old and new position.
struct RebalancedCard {
    id: String,
    previous: Option<f64>,
    position: f64,
}

/// Renumbers one column with the moved card inserted at `slot`.
fn rebalanced_column(column: &[ColumnCard], moved_id: &str, slot: usize) -> Vec<RebalancedCard> {
    let mut order: Vec<(String, Option<f64>)> = column
        .iter()
        .map(|card| (card.id.clone(), Some(card.position)))
        .collect();
    order.insert(slot.min(column.len()), (moved_id.to_owned(), None));

    order
        .into_iter()
        .enumerate()
        .map(|(index, (id, previous))| RebalancedCard {
            id,
            previous,
            position: rebalanced_position(index),
        })
        .collect()
}
