//! Request and response shapes for the Agent API.

use serde::{Deserialize, Deserializer, Serialize};

/// Deserializer that distinguishes an absent field from an explicit `null`.
fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Body accepted by `POST /api/agents`.
///
/// Every field is optional so a missing value reaches service validation and
/// becomes a `422` field error instead of a serde `400`.
#[derive(Debug, Default, Deserialize)]
pub struct CreateAgent {
    /// Display name; trimmed, required.
    #[serde(default)]
    pub name: Option<String>,
    /// Runtime identifier; this release only accepts `claude-code`.
    #[serde(default)]
    pub runtime: Option<String>,
    /// Optional model passed to the CLI.
    #[serde(default)]
    pub model: Option<String>,
    /// Repository path; must exist and be a git working tree.
    #[serde(default)]
    pub repo_path: Option<String>,
    /// One of `plan`, `acceptEdits`, `dontAsk`.
    #[serde(default)]
    pub permission_mode: Option<String>,
    /// Maximum agent turns; `null` or absent means unlimited.
    #[serde(default)]
    pub max_turns: Option<i64>,
    /// Hard wall-clock limit per run, in seconds.
    #[serde(default)]
    pub timeout_secs: Option<i64>,
    /// Maximum concurrent runs for this agent, 1–4.
    #[serde(default)]
    pub concurrency: Option<i64>,
    /// Optional per-run budget cap in USD; `null` or absent means no cap.
    #[serde(default)]
    pub max_budget_usd: Option<f64>,
    /// Optional explicit CLI path; otherwise resolved from `PATH` and common
    /// install locations.
    #[serde(default)]
    pub cli_path: Option<String>,
    /// Whether the agent is enabled; defaults to `true`.
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// Body accepted by `PATCH /api/agents/{id}`.
///
/// Absent fields are left unchanged. Explicit `null` clears the nullable
/// fields (`model`, `max_turns`, `max_budget_usd`, `cli_path`) and is rejected
/// for the rest.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateAgent {
    /// New name; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub name: Option<Option<String>>,
    /// New runtime; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub runtime: Option<Option<String>>,
    /// New model; `null` clears it.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub model: Option<Option<String>>,
    /// New repository path; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub repo_path: Option<Option<String>>,
    /// New permission mode; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub permission_mode: Option<Option<String>>,
    /// New turn limit; `null` removes the limit.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub max_turns: Option<Option<i64>>,
    /// New timeout; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub timeout_secs: Option<Option<i64>>,
    /// New concurrency; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub concurrency: Option<Option<i64>>,
    /// New budget cap; `null` removes the cap.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub max_budget_usd: Option<Option<f64>>,
    /// New CLI path; `null` clears it and resolves again on the next probe.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub cli_path: Option<Option<String>>,
    /// New enabled flag; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub enabled: Option<Option<bool>>,
}

/// Full agent representation returned by the API.
#[derive(Clone, Debug, Serialize)]
pub struct Agent {
    /// UUID of the agent.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Display name.
    pub name: String,
    /// Runtime identifier.
    pub runtime: String,
    /// Optional model.
    pub model: Option<String>,
    /// Absolute repository path.
    pub repo_path: String,
    /// Permission mode passed to the CLI.
    pub permission_mode: String,
    /// Optional turn limit.
    pub max_turns: Option<i64>,
    /// Wall-clock limit per run.
    pub timeout_secs: i64,
    /// Concurrent-run limit.
    pub concurrency: i64,
    /// Optional per-run budget cap.
    pub max_budget_usd: Option<f64>,
    /// Resolved absolute CLI path, or `null` when none was found.
    pub cli_path: Option<String>,
    /// Whether `cli_path` currently points at an executable binary.
    ///
    /// This is a lightweight filesystem check, not a version probe; it lets the
    /// board disable runs for a missing CLI without spawning a process.
    pub cli_available: bool,
    /// Whether runs may be started with this agent.
    pub enabled: bool,
    /// Creation timestamp (RFC 3339 UTC).
    pub created_at: String,
    /// Last update timestamp (RFC 3339 UTC).
    pub updated_at: String,
}

/// Response body of `GET /api/agents`.
#[derive(Clone, Debug, Serialize)]
pub struct AgentList {
    /// Agents of the tenant, ordered by name.
    pub items: Vec<Agent>,
    /// Number of agents in `items`.
    pub total: i64,
}

/// Result of `POST /api/agents/{id}/probe`.
///
/// Login state is never inferred: `installed` only says the binary answered
/// `--version` in time.
#[derive(Clone, Debug, Serialize)]
pub struct ProbeResult {
    /// Whether the CLI answered within the probe timeout.
    pub installed: bool,
    /// Absolute path that was probed.
    pub path: Option<String>,
    /// Parsed version, when the probe succeeded.
    pub version: Option<String>,
    /// Machine-readable failure code: `not_found`, `spawn_failed`,
    /// `exit_status`, or `timeout`.
    pub error: Option<String>,
}

/// Result of `POST /api/agents/{id}/test`.
#[derive(Clone, Debug, Serialize)]
pub struct TestResult {
    /// Whether the CLI completed a minimal call successfully.
    pub ok: bool,
    /// Model output (or the CLI's raw output when it could not be parsed).
    pub output: Option<String>,
    /// Cost reported by the CLI, when available.
    pub cost_usd: Option<f64>,
    /// Wall-clock duration of the test call.
    pub duration_ms: Option<u64>,
    /// Machine-readable failure code: `cli_not_found`, `repo_unavailable`,
    /// `spawn_failed`, `timeout`, `exit_status`, or `invalid_output`.
    pub error: Option<String>,
}
