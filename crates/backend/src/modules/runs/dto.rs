//! Request and response shapes for the Run API.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Deserializer for a repeatable filter parameter.
///
/// The issue list uses the same convention: lists travel comma-separated
/// (`status=queued,running`), and empty segments are dropped.
fn deserialize_list<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(raw.map(|value| {
        value
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect()
    }))
}

/// Body accepted by `POST /api/issues/{id}/run`.
///
/// `agent_id` is optional so a missing value becomes a `422` field error
/// instead of a serde `400`.
#[derive(Debug, Default, Deserialize)]
pub struct TriggerRun {
    /// Agent that should execute the run.
    #[serde(default)]
    pub agent_id: Option<String>,
}

/// Body accepted by `POST /api/runs/{id}/follow-up`.
///
/// `message` is optional so a missing value becomes a `422` field error
/// instead of a serde `400`.
#[derive(Debug, Default, Deserialize)]
pub struct FollowUpRun {
    /// Message sent into the parent run's existing session.
    #[serde(default)]
    pub message: Option<String>,
}

/// Query string accepted by `GET /api/runs`.
#[derive(Debug, Default, Deserialize)]
pub struct ListRunsQuery {
    /// Restrict the history to one issue.
    pub issue_id: Option<String>,
    /// Restrict the history to one or more statuses.
    #[serde(default, deserialize_with = "deserialize_list")]
    pub status: Option<Vec<String>>,
}

/// Query string accepted by `GET /api/runs/{id}/events`.
#[derive(Debug, Default, Deserialize)]
pub struct ListRunEventsQuery {
    /// Return only events with a sequence number greater than this value.
    #[serde(default)]
    pub after_seq: Option<i64>,
}

/// One persisted run event.
#[derive(Clone, Debug, Serialize)]
pub struct RunEventRecord {
    /// Run the event belongs to.
    pub run_id: String,
    /// Dense per-run sequence number, starting at 1.
    pub seq: i64,
    /// Event kind (`init`, `assistant`, `tool_result`, `delta`, `result`,
    /// `stderr`, `raw`, `warning`).
    pub kind: String,
    /// Redacted JSON payload.
    pub payload: Value,
    /// Creation timestamp (RFC 3339 UTC).
    pub created_at: String,
}

/// Event replay response.
#[derive(Debug, Serialize)]
pub struct RunEventList {
    /// Matching events, oldest first.
    pub items: Vec<RunEventRecord>,
    /// Number of events in `items`.
    pub total: i64,
}

/// Full run representation returned by the API.
#[derive(Clone, Debug, Serialize)]
pub struct Run {
    /// UUID of the run.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Issue the run belongs to.
    pub issue_id: String,
    /// Run whose session this run resumes; `null` for a fresh run.
    pub parent_run_id: Option<String>,
    /// Agent configured for the run.
    pub agent_id: String,
    /// `queued`, `running`, `succeeded`, `failed`, or `cancelled`.
    pub status: String,
    /// 1-based position among the agent's queued runs; `null` unless queued.
    pub queue_position: Option<i64>,
    /// Immutable issue snapshot used as the run prompt.
    pub prompt: String,
    /// Issue status captured when the run was triggered; restored on cancel.
    pub previous_status: Option<String>,
    /// Issue revision snapshot: trigger value, then the value after entering
    /// `in_progress`.
    pub issue_revision: i64,
    /// CLI session identifier, once known.
    pub session_id: Option<String>,
    /// Worktree used by the run, once created.
    pub worktree_path: Option<String>,
    /// Git branch used by the run, once created.
    pub branch: Option<String>,
    /// Process exit code, when the runtime reports one.
    pub exit_code: Option<i64>,
    /// Machine-readable failure code.
    pub error_code: Option<String>,
    /// Human-readable failure message.
    pub error_message: Option<String>,
    /// Cost reported by the runtime, when available.
    pub cost_usd: Option<f64>,
    /// When cancellation was requested for a running run.
    pub cancel_requested_at: Option<String>,
    /// When the run left the queue.
    pub started_at: Option<String>,
    /// When the run reached a terminal status.
    pub ended_at: Option<String>,
    /// Creation timestamp (RFC 3339 UTC).
    pub created_at: String,
    /// Last update timestamp (RFC 3339 UTC).
    pub updated_at: String,
}

/// Run list response.
#[derive(Debug, Serialize)]
pub struct RunList {
    /// Matching runs, newest first.
    pub items: Vec<Run>,
    /// Number of runs in `items`.
    pub total: i64,
}

/// Every status a run may hold.
pub const RUN_STATUSES: [&str; 5] = ["queued", "running", "succeeded", "failed", "cancelled"];

/// Returns whether `status` names a run status.
pub fn is_run_status(status: &str) -> bool {
    RUN_STATUSES.contains(&status)
}
