//! Business rules for labels: validation, uniqueness, and deletion cleanup.

use std::collections::BTreeMap;

use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    AppState,
    modules::labels::{
        dto::{CreateLabel, Label, LabelList, UpdateLabel},
        repo,
    },
    platform::{error::AppError, tenant::TenantId},
};

const MAX_NAME_CHARS: usize = 40;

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

fn duplicate_name() -> AppError {
    let mut fields = BTreeMap::new();
    fields.insert("name".to_owned(), "duplicate".to_owned());
    AppError::Validation { fields }
}

fn now_rfc3339() -> Result<String, AppError> {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))
}

fn validate_name(raw: Option<&str>, errors: &mut FieldErrors) -> Option<String> {
    match raw {
        None => {
            errors.add("name", "required");
            None
        }
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                errors.add("name", "required");
                None
            } else if trimmed.chars().count() > MAX_NAME_CHARS {
                errors.add("name", "too_long");
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    }
}

fn validate_color(raw: Option<&str>, errors: &mut FieldErrors) -> Option<String> {
    match raw {
        None => {
            errors.add("color", "required");
            None
        }
        Some(raw) if is_valid_color(raw) => Some(raw.to_owned()),
        Some(_) => {
            errors.add("color", "invalid");
            None
        }
    }
}

/// Returns whether `value` is exactly `#RRGGBB`.
///
/// Only this shape is accepted so a stored color can be handed to the frontend
/// as a CSS value without allowing arbitrary property injection.
fn is_valid_color(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

/// Lists every label of the tenant.
pub async fn list(state: &AppState, tenant: TenantId) -> Result<LabelList, AppError> {
    let rows = repo::list(&state.pool, tenant).await?;
    let items = rows.into_iter().map(repo::row_to_label).collect::<Vec<_>>();
    let total = i64::try_from(items.len())
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    Ok(LabelList { items, total })
}

/// Loads one label, scoped to the tenant.
pub async fn get(state: &AppState, tenant: TenantId, id: &str) -> Result<Label, AppError> {
    repo::get(&state.pool, tenant, id)
        .await?
        .map(repo::row_to_label)
        .ok_or(AppError::NotFound { resource: "label" })
}

/// Creates a label. The name must be unused inside the tenant.
pub async fn create(
    state: &AppState,
    tenant: TenantId,
    input: CreateLabel,
) -> Result<Label, AppError> {
    let mut errors = FieldErrors::default();
    let name = validate_name(input.name.as_deref(), &mut errors);
    let color = validate_color(input.color.as_deref(), &mut errors);
    errors.finish()?;

    let name = name.ok_or_else(|| missing_field("name"))?;
    let color = color.ok_or_else(|| missing_field("color"))?;

    state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                if repo::name_taken(conn, tenant, &name, None).await? {
                    return Err(duplicate_name());
                }

                let now = now_rfc3339()?;
                let id = Uuid::now_v7().to_string();
                repo::insert(conn, tenant, &id, &name, &color, &now).await?;

                Ok(Label {
                    id,
                    tenant_id: tenant.to_string(),
                    name,
                    color,
                    created_at: now,
                })
            })
        })
        .await
}

/// Applies a partial update. Absent fields stay unchanged.
pub async fn update(
    state: &AppState,
    tenant: TenantId,
    id: &str,
    input: UpdateLabel,
) -> Result<Label, AppError> {
    let mut errors = FieldErrors::default();

    let name_change = match input.name {
        None => None,
        Some(None) => {
            errors.add("name", "not_nullable");
            None
        }
        Some(Some(raw)) => validate_name(Some(raw.as_str()), &mut errors),
    };
    let color_change = match input.color {
        None => None,
        Some(None) => {
            errors.add("color", "not_nullable");
            None
        }
        Some(Some(raw)) => validate_color(Some(raw.as_str()), &mut errors),
    };

    errors.finish()?;

    let id = id.to_owned();
    state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let current = repo::get_in(conn, tenant, &id)
                    .await?
                    .ok_or(AppError::NotFound { resource: "label" })?;
                let current = repo::row_to_label(current);

                let name = name_change.unwrap_or_else(|| current.name.clone());
                let color = color_change.unwrap_or_else(|| current.color.clone());

                if name == current.name && color == current.color {
                    return Ok(current);
                }

                if name != current.name && repo::name_taken(conn, tenant, &name, Some(&id)).await? {
                    return Err(duplicate_name());
                }

                match repo::update(conn, tenant, &id, &name, &color).await? {
                    Some(row) => Ok(repo::row_to_label(row)),
                    None => Err(AppError::NotFound { resource: "label" }),
                }
            })
        })
        .await
}

/// Deletes a label and every task association pointing at it, in one transaction.
pub async fn delete(state: &AppState, tenant: TenantId, id: &str) -> Result<Label, AppError> {
    let id = id.to_owned();
    state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let current = repo::get_in(conn, tenant, &id)
                    .await?
                    .ok_or(AppError::NotFound { resource: "label" })?;

                repo::delete_issue_links(conn, tenant, &id).await?;
                repo::delete(conn, tenant, &id).await?;

                Ok(repo::row_to_label(current))
            })
        })
        .await
}
