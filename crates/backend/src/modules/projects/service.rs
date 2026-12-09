//! Business rules for projects: validation, uniqueness, and deletion safety.

use sqlx_sqlite::SqliteConnection;
use uuid::Uuid;

use crate::{
    AppState,
    modules::projects::{
        dto::{CreateProject, Project, ProjectList, UpdateProject},
        repo,
    },
    platform::{
        clock::now_rfc3339,
        error::AppError,
        tenant::TenantId,
        validation::{FieldErrors, field_error, missing_field},
    },
};

const MAX_NAME_CHARS: usize = 60;

/// Name and color used when a tenant needs its default project created lazily.
const DEFAULT_NAME: &str = "默认项目";
const DEFAULT_COLOR: &str = "#64748b";

/// Colors assigned to projects created without one.
const PALETTE: [&str; 9] = [
    "#64748b", "#ef4444", "#f97316", "#eab308", "#22c55e", "#06b6d4", "#3b82f6", "#8b5cf6",
    "#ec4899",
];

fn duplicate_name() -> AppError {
    field_error("name", "duplicate")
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
fn is_valid_color(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

fn palette_color(index: i64) -> &'static str {
    let index = usize::try_from(index).unwrap_or(0);
    PALETTE[index % PALETTE.len()]
}

/// Lists every project of the tenant.
pub async fn list(state: &AppState, tenant: TenantId) -> Result<ProjectList, AppError> {
    let rows = repo::list(&state.pool, tenant).await?;
    let items = rows
        .into_iter()
        .map(repo::row_to_project)
        .collect::<Vec<_>>();
    let total = i64::try_from(items.len())
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    Ok(ProjectList { items, total })
}

/// Loads one project, scoped to the tenant.
pub async fn get(state: &AppState, tenant: TenantId, id: &str) -> Result<Project, AppError> {
    repo::get(&state.pool, tenant, id)
        .await?
        .map(repo::row_to_project)
        .ok_or(AppError::NotFound {
            resource: "project",
        })
}

/// Creates a project. The name must be unused inside the tenant.
///
/// A tenant's first project becomes its default, so a fresh board without the
/// seeded default still has a destination for cards created without one.
pub async fn create(
    state: &AppState,
    tenant: TenantId,
    input: CreateProject,
) -> Result<Project, AppError> {
    let mut errors = FieldErrors::default();
    let name = validate_name(input.name.as_deref(), &mut errors);
    let color = match input.color.as_deref() {
        Some(raw) => validate_color(Some(raw), &mut errors),
        None => None,
    };
    errors.finish()?;

    let name = name.ok_or_else(|| missing_field("name"))?;

    state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                if repo::name_taken(conn, tenant, &name, None).await? {
                    return Err(duplicate_name());
                }

                let count = repo::count(conn, tenant).await?;
                let color = color.unwrap_or_else(|| palette_color(count).to_owned());
                let now = now_rfc3339()?;
                let id = Uuid::now_v7().to_string();
                let is_default = count == 0;
                repo::insert(conn, tenant, &id, &name, &color, is_default, &now).await?;

                Ok(Project {
                    id,
                    tenant_id: tenant.to_string(),
                    name,
                    color,
                    is_default,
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
    input: UpdateProject,
) -> Result<Project, AppError> {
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
                    .ok_or(AppError::NotFound {
                        resource: "project",
                    })?;
                let current = repo::row_to_project(current);

                let name = name_change.unwrap_or_else(|| current.name.clone());
                let color = color_change.unwrap_or_else(|| current.color.clone());

                if name == current.name && color == current.color {
                    return Ok(current);
                }

                if name != current.name && repo::name_taken(conn, tenant, &name, Some(&id)).await? {
                    return Err(duplicate_name());
                }

                match repo::update(conn, tenant, &id, &name, &color).await? {
                    Some(row) => Ok(repo::row_to_project(row)),
                    None => Err(AppError::NotFound {
                        resource: "project",
                    }),
                }
            })
        })
        .await
}

/// Deletes a project that has no cards.
///
/// The default project is the destination for cards created without one, so it
/// cannot be deleted. A project that still holds cards is rejected rather than
/// silently reassigning them.
pub async fn delete(state: &AppState, tenant: TenantId, id: &str) -> Result<Project, AppError> {
    let id = id.to_owned();
    state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let current = repo::get_in(conn, tenant, &id)
                    .await?
                    .ok_or(AppError::NotFound {
                        resource: "project",
                    })?;
                let current = repo::row_to_project(current);

                if current.is_default {
                    return Err(AppError::Conflict {
                        code: "project_default",
                        message: "The default project cannot be deleted",
                    });
                }
                if repo::count_issues(conn, tenant, &id).await? > 0 {
                    return Err(AppError::Conflict {
                        code: "project_in_use",
                        message: "The project still has cards",
                    });
                }

                repo::delete(conn, tenant, &id).await?;
                Ok(current)
            })
        })
        .await
}

/// Returns the tenant's default project, creating or marking one when needed.
///
/// Called inside an issue write transaction. An existing project is promoted
/// rather than a second default being created, which keeps the invariant of at
/// most one default regardless of how the tenant was provisioned.
pub(crate) async fn ensure_default_project(
    conn: &mut SqliteConnection,
    tenant: TenantId,
) -> Result<String, AppError> {
    if let Some(id) = repo::default_project_id(conn, tenant).await? {
        return Ok(id);
    }
    if let Some(id) = repo::first_project_id(conn, tenant).await? {
        repo::mark_default(conn, tenant, &id).await?;
        return Ok(id);
    }

    let now = now_rfc3339()?;
    let id = Uuid::now_v7().to_string();
    repo::insert(conn, tenant, &id, DEFAULT_NAME, DEFAULT_COLOR, true, &now).await?;
    Ok(id)
}
