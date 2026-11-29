//! Business rules for agents: validation, path checks, and probe/test calls.

use std::collections::BTreeMap;

use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::{
    AppState,
    modules::agents::{
        cli,
        dto::{Agent, AgentList, CreateAgent, ProbeResult, TestResult, UpdateAgent},
        repo,
    },
    platform::{error::AppError, tenant::TenantId},
};

const MAX_NAME_CHARS: usize = 80;
const MAX_MODEL_CHARS: usize = 100;
const MAX_PATH_CHARS: usize = 4096;
const MAX_TURNS_LIMIT: i64 = 1000;
const MAX_TIMEOUT_SECS: i64 = 86_400;
const MAX_BUDGET_USD: f64 = 10_000.0;
const DEFAULT_TIMEOUT_SECS: i64 = 1800;
const DEFAULT_CONCURRENCY: i64 = 1;
const DEFAULT_PERMISSION_MODE: &str = "acceptEdits";
const RUNTIME_CLAUDE_CODE: &str = "claude-code";
const PERMISSION_MODES: [&str; 3] = ["plan", "acceptEdits", "dontAsk"];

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

fn validate_runtime(raw: Option<&str>, errors: &mut FieldErrors) -> Option<String> {
    match raw {
        None => Some(RUNTIME_CLAUDE_CODE.to_owned()),
        Some(raw) if raw.trim() == RUNTIME_CLAUDE_CODE => Some(RUNTIME_CLAUDE_CODE.to_owned()),
        Some(_) => {
            errors.add("runtime", "unsupported");
            None
        }
    }
}

fn validate_model(raw: Option<&str>, errors: &mut FieldErrors) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() > MAX_MODEL_CHARS {
        errors.add("model", "too_long");
        return None;
    }
    Some(trimmed.to_owned())
}

fn validate_permission_mode(raw: Option<&str>, errors: &mut FieldErrors) -> Option<String> {
    match raw {
        None => Some(DEFAULT_PERMISSION_MODE.to_owned()),
        Some(raw) if PERMISSION_MODES.contains(&raw.trim()) => Some(raw.trim().to_owned()),
        Some(_) => {
            errors.add("permission_mode", "invalid");
            None
        }
    }
}

fn valid_max_turns(value: i64) -> bool {
    (1..=MAX_TURNS_LIMIT).contains(&value)
}

fn valid_timeout(value: i64) -> bool {
    (1..=MAX_TIMEOUT_SECS).contains(&value)
}

fn valid_concurrency(value: i64) -> bool {
    (1..=4).contains(&value)
}

fn valid_budget(value: f64) -> bool {
    value.is_finite() && value > 0.0 && value <= MAX_BUDGET_USD
}

/// Canonicalizes `repo_path` after checking that it is a git working tree.
async fn validate_repo_path(raw: Option<&str>) -> Result<String, &'static str> {
    let Some(raw) = raw else {
        return Err("required");
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("required");
    }
    if trimmed.chars().count() > MAX_PATH_CHARS {
        return Err("too_long");
    }

    let canonical = tokio::fs::canonicalize(trimmed)
        .await
        .map_err(|_| "not_found")?;
    let metadata = tokio::fs::metadata(&canonical)
        .await
        .map_err(|_| "not_found")?;
    if !metadata.is_dir() {
        return Err("not_a_directory");
    }
    if !tokio::fs::try_exists(canonical.join(".git"))
        .await
        .unwrap_or(false)
    {
        return Err("not_a_git_repo");
    }

    cli::path_to_string(&canonical).ok_or("invalid")
}

/// Canonicalizes an explicitly configured CLI path.
async fn validate_cli_path(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > MAX_PATH_CHARS {
        return Err("too_long");
    }

    let expanded = cli::expand_path(trimmed);
    let canonical = tokio::fs::canonicalize(&expanded)
        .await
        .map_err(|_| "not_found")?;
    let metadata = tokio::fs::metadata(&canonical)
        .await
        .map_err(|_| "not_found")?;
    if !metadata.is_file() {
        return Err("not_a_file");
    }

    cli::path_to_string(&canonical).ok_or("invalid")
}

/// Resolves the CLI path that is stored when the request does not name one.
async fn default_cli_path() -> Option<String> {
    cli::resolve_binary()
        .await
        .and_then(|path| cli::path_to_string(&path))
}

/// The changes a successful `PATCH` applies; `None` leaves a field unchanged.
struct AgentChanges {
    name: Option<String>,
    runtime: Option<String>,
    model: Option<Option<String>>,
    repo_path: Option<String>,
    permission_mode: Option<String>,
    max_turns: Option<Option<i64>>,
    timeout_secs: Option<i64>,
    concurrency: Option<i64>,
    max_budget_usd: Option<Option<f64>>,
    cli_path: Option<Option<String>>,
    enabled: Option<bool>,
}

/// Lists every agent of the tenant.
pub async fn list(state: &AppState, tenant: TenantId) -> Result<AgentList, AppError> {
    let rows = repo::list(&state.pool, tenant).await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(mark_cli_available(repo::row_to_agent(row)).await);
    }
    let total = i64::try_from(items.len())
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    Ok(AgentList { items, total })
}

/// Creates an agent in the tenant.
pub async fn create(
    state: &AppState,
    tenant: TenantId,
    input: CreateAgent,
) -> Result<Agent, AppError> {
    let mut errors = FieldErrors::default();

    let name = validate_name(input.name.as_deref(), &mut errors);
    let runtime = validate_runtime(input.runtime.as_deref(), &mut errors);
    let model = validate_model(input.model.as_deref(), &mut errors);
    let permission_mode = validate_permission_mode(input.permission_mode.as_deref(), &mut errors);
    let max_turns = match input.max_turns {
        None => None,
        Some(value) if valid_max_turns(value) => Some(value),
        Some(_) => {
            errors.add("max_turns", "invalid");
            None
        }
    };
    let timeout_secs = match input.timeout_secs {
        None => DEFAULT_TIMEOUT_SECS,
        Some(value) if valid_timeout(value) => value,
        Some(_) => {
            errors.add("timeout_secs", "invalid");
            DEFAULT_TIMEOUT_SECS
        }
    };
    let concurrency = match input.concurrency {
        None => DEFAULT_CONCURRENCY,
        Some(value) if valid_concurrency(value) => value,
        Some(_) => {
            errors.add("concurrency", "invalid");
            DEFAULT_CONCURRENCY
        }
    };
    let max_budget_usd = match input.max_budget_usd {
        None => None,
        Some(value) if valid_budget(value) => Some(value),
        Some(_) => {
            errors.add("max_budget_usd", "invalid");
            None
        }
    };

    let repo_path = match validate_repo_path(input.repo_path.as_deref()).await {
        Ok(path) => Some(path),
        Err(code) => {
            errors.add("repo_path", code);
            None
        }
    };

    let configured_cli = input
        .cli_path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let cli_path = match configured_cli {
        Some(raw) => match validate_cli_path(raw).await {
            Ok(path) => Some(path),
            Err(code) => {
                errors.add("cli_path", code);
                None
            }
        },
        None => default_cli_path().await,
    };

    errors.finish()?;

    let now = now_rfc3339()?;
    let agent = Agent {
        id: Uuid::now_v7().to_string(),
        tenant_id: tenant.to_string(),
        name: name.ok_or_else(|| missing_field("name"))?,
        runtime: runtime.ok_or_else(|| missing_field("runtime"))?,
        model,
        repo_path: repo_path.ok_or_else(|| missing_field("repo_path"))?,
        permission_mode: permission_mode.ok_or_else(|| missing_field("permission_mode"))?,
        max_turns,
        timeout_secs,
        concurrency,
        max_budget_usd,
        cli_path,
        cli_available: false,
        enabled: input.enabled.unwrap_or(true),
        created_at: now.clone(),
        updated_at: now,
    };

    let agent = state
        .with_write_tx(|tx| {
            Box::pin(async move {
                repo::insert(tx, tenant, &agent).await?;
                Ok(agent)
            })
        })
        .await?;
    Ok(mark_cli_available(agent).await)
}

/// Applies a partial update. Absent fields stay unchanged.
pub async fn update(
    state: &AppState,
    tenant: TenantId,
    id: &str,
    input: UpdateAgent,
) -> Result<Agent, AppError> {
    let mut errors = FieldErrors::default();
    let changes = AgentChanges {
        name: match input.name {
            None => None,
            Some(None) => {
                errors.add("name", "not_nullable");
                None
            }
            Some(Some(raw)) => validate_name(Some(raw.as_str()), &mut errors),
        },
        runtime: match input.runtime {
            None => None,
            Some(None) => {
                errors.add("runtime", "not_nullable");
                None
            }
            Some(Some(raw)) => validate_runtime(Some(raw.as_str()), &mut errors),
        },
        model: match input.model {
            None => None,
            Some(None) => Some(None),
            Some(Some(raw)) => validate_model(Some(raw.as_str()), &mut errors).map(Some),
        },
        permission_mode: match input.permission_mode {
            None => None,
            Some(None) => {
                errors.add("permission_mode", "not_nullable");
                None
            }
            Some(Some(raw)) => validate_permission_mode(Some(raw.as_str()), &mut errors),
        },
        max_turns: match input.max_turns {
            None => None,
            Some(None) => Some(None),
            Some(Some(value)) if valid_max_turns(value) => Some(Some(value)),
            Some(Some(_)) => {
                errors.add("max_turns", "invalid");
                None
            }
        },
        timeout_secs: match input.timeout_secs {
            None => None,
            Some(None) => {
                errors.add("timeout_secs", "not_nullable");
                None
            }
            Some(Some(value)) if valid_timeout(value) => Some(value),
            Some(Some(_)) => {
                errors.add("timeout_secs", "invalid");
                None
            }
        },
        concurrency: match input.concurrency {
            None => None,
            Some(None) => {
                errors.add("concurrency", "not_nullable");
                None
            }
            Some(Some(value)) if valid_concurrency(value) => Some(value),
            Some(Some(_)) => {
                errors.add("concurrency", "invalid");
                None
            }
        },
        max_budget_usd: match input.max_budget_usd {
            None => None,
            Some(None) => Some(None),
            Some(Some(value)) if valid_budget(value) => Some(Some(value)),
            Some(Some(_)) => {
                errors.add("max_budget_usd", "invalid");
                None
            }
        },
        enabled: match input.enabled {
            None => None,
            Some(None) => {
                errors.add("enabled", "not_nullable");
                None
            }
            Some(Some(value)) => Some(value),
        },
        repo_path: match input.repo_path {
            None => None,
            Some(None) => {
                errors.add("repo_path", "not_nullable");
                None
            }
            Some(Some(raw)) => match validate_repo_path(Some(raw.as_str())).await {
                Ok(path) => Some(path),
                Err(code) => {
                    errors.add("repo_path", code);
                    None
                }
            },
        },
        cli_path: match input.cli_path {
            None => None,
            // Clearing the path stores NULL; the next probe resolves it again
            // from PATH and the common install locations.
            Some(None) => Some(None),
            Some(Some(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    Some(None)
                } else {
                    match validate_cli_path(trimmed).await {
                        Ok(path) => Some(Some(path)),
                        Err(code) => {
                            errors.add("cli_path", code);
                            None
                        }
                    }
                }
            }
        },
    };

    errors.finish()?;

    let id = id.to_owned();
    let agent = state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let current = repo::get_in(conn, tenant, &id)
                    .await?
                    .map(repo::row_to_agent)
                    .ok_or(AppError::NotFound { resource: "agent" })?;

                let updated = Agent {
                    id: current.id,
                    tenant_id: current.tenant_id,
                    name: changes.name.unwrap_or(current.name),
                    runtime: changes.runtime.unwrap_or(current.runtime),
                    model: changes.model.unwrap_or(current.model),
                    repo_path: changes.repo_path.unwrap_or(current.repo_path),
                    permission_mode: changes.permission_mode.unwrap_or(current.permission_mode),
                    max_turns: changes.max_turns.unwrap_or(current.max_turns),
                    timeout_secs: changes.timeout_secs.unwrap_or(current.timeout_secs),
                    concurrency: changes.concurrency.unwrap_or(current.concurrency),
                    max_budget_usd: changes.max_budget_usd.unwrap_or(current.max_budget_usd),
                    cli_path: changes.cli_path.unwrap_or(current.cli_path),
                    cli_available: false,
                    enabled: changes.enabled.unwrap_or(current.enabled),
                    created_at: current.created_at,
                    updated_at: now_rfc3339()?,
                };

                match repo::update(conn, tenant, &updated).await? {
                    Some(row) => Ok(repo::row_to_agent(row)),
                    None => Err(AppError::NotFound { resource: "agent" }),
                }
            })
        })
        .await?;
    Ok(mark_cli_available(agent).await)
}

/// Deletes an agent; an agent with queued or running runs returns `409`.
pub async fn delete(state: &AppState, tenant: TenantId, id: &str) -> Result<Agent, AppError> {
    let id = id.to_owned();
    state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let current = repo::get_in(conn, tenant, &id)
                    .await?
                    .map(repo::row_to_agent)
                    .ok_or(AppError::NotFound { resource: "agent" })?;

                if repo::has_active_runs(conn, tenant, &id).await? {
                    return Err(AppError::Conflict {
                        code: "agent_has_active_runs",
                        message: "Agent still has queued or running runs",
                    });
                }

                // A run's `agent_id` is a foreign key, so history keeps the
                // agent alive; deletion would otherwise surface as a 500.
                if repo::has_runs(conn, tenant, &id).await? {
                    return Err(AppError::Conflict {
                        code: "agent_has_runs",
                        message: "Agent has run history; disable it instead of deleting",
                    });
                }

                repo::delete(conn, tenant, &id).await?;
                Ok(current)
            })
        })
        .await
}

/// Probes every enabled agent once after startup.
///
/// The probe resolves and persists each CLI path and records the version, so
/// the settings page and the board have a current answer without waiting for
/// the user to open settings. It runs in the background and never blocks
/// serving requests.
pub async fn probe_enabled(state: &AppState) -> Result<(), AppError> {
    let targets = repo::list_enabled(&state.pool).await?;
    for target in targets {
        let Ok(tenant) = target.tenant_id.parse::<TenantId>() else {
            tracing::warn!(
                tenant_id = %target.tenant_id,
                agent_id = %target.id,
                "startup probe skipped an invalid tenant id"
            );
            continue;
        };

        match probe(state, tenant, &target.id).await {
            Ok(result) => {
                tracing::info!(
                    tenant_id = %tenant,
                    agent_id = %target.id,
                    installed = result.installed,
                    version = result.version.as_deref().unwrap_or(""),
                    error = result.error.as_deref().unwrap_or(""),
                    "startup CLI probe finished"
                );
            }
            Err(error) => tracing::warn!(
                tenant_id = %tenant,
                agent_id = %target.id,
                %error,
                "startup CLI probe failed"
            ),
        }
    }
    Ok(())
}

/// Probes the configured CLI and stores the resolved absolute path.
pub async fn probe(state: &AppState, tenant: TenantId, id: &str) -> Result<ProbeResult, AppError> {
    let agent = load(state, tenant, id).await?;

    let (path, display) = match agent.cli_path.as_deref() {
        Some(configured) => (
            cli::existing_binary(&cli::expand_path(configured)).await,
            Some(configured.to_owned()),
        ),
        None => {
            let path = cli::resolve_binary().await;
            let display = path.as_deref().and_then(cli::path_to_string);
            (path, display)
        }
    };

    let Some(path) = path else {
        return Ok(ProbeResult {
            installed: false,
            path: display,
            version: None,
            error: Some("not_found".to_owned()),
        });
    };

    persist_resolved_path(state, tenant, &agent, &path).await?;
    Ok(cli::probe_version(&path).await)
}

/// Runs a minimal, budget-capped call and returns the model output.
pub async fn test(state: &AppState, tenant: TenantId, id: &str) -> Result<TestResult, AppError> {
    let agent = load(state, tenant, id).await?;

    let path = match agent.cli_path.as_deref() {
        Some(configured) => cli::existing_binary(&cli::expand_path(configured)).await,
        None => cli::resolve_binary().await,
    };

    let Some(path) = path else {
        return Ok(TestResult {
            ok: false,
            output: None,
            cost_usd: None,
            duration_ms: None,
            error: Some("cli_not_found".to_owned()),
        });
    };

    persist_resolved_path(state, tenant, &agent, &path).await?;
    Ok(cli::run_test(&path, agent.model.as_deref(), &agent.repo_path).await)
}

async fn load(state: &AppState, tenant: TenantId, id: &str) -> Result<Agent, AppError> {
    let agent = repo::get(&state.pool, tenant, id)
        .await?
        .map(repo::row_to_agent)
        .ok_or(AppError::NotFound { resource: "agent" })?;
    Ok(mark_cli_available(agent).await)
}

/// Fills `cli_available` from the resolved path without spawning the CLI.
async fn mark_cli_available(mut agent: Agent) -> Agent {
    agent.cli_available = match agent.cli_path.as_deref() {
        Some(path) => cli::existing_binary(&cli::expand_path(path))
            .await
            .is_some(),
        None => false,
    };
    agent
}

/// Stores the path the CLI was found at, so later runs skip `PATH` lookups.
async fn persist_resolved_path(
    state: &AppState,
    tenant: TenantId,
    agent: &Agent,
    path: &std::path::Path,
) -> Result<(), AppError> {
    let Some(resolved) = cli::path_to_string(path) else {
        return Ok(());
    };
    if agent.cli_path.as_deref() == Some(resolved.as_str()) {
        return Ok(());
    }

    let agent_id = agent.id.clone();
    state
        .with_write_tx(|tx| {
            Box::pin(async move {
                let now = now_rfc3339()?;
                repo::update_cli_path(tx, tenant, &agent_id, Some(&resolved), &now).await?;
                Ok(())
            })
        })
        .await
}
