//! Request and response shapes for the Issue API.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Deserializer that distinguishes an absent field from an explicit `null`.
///
/// The outer `Option` reports absence (via `#[serde(default)]`), while the
/// inner `Option` reports whether an explicit `null` was sent. A plain
/// `Option<Option<T>>` cannot tell them apart because serde_json maps `null`
/// to `None` for every `Option`.
fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Deserializer that keeps an explicit `null` as `Some(Value::Null)`.
fn deserialize_present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Deserializer for a repeatable filter parameter.
///
/// `serde_urlencoded` gives each struct field one string per key, so lists are
/// sent comma-separated (`status=backlog,todo`). Empty segments are dropped, so
/// `status=` means "no status filter".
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

/// Body accepted by `POST /api/issues`.
///
/// Every field is optional so a missing `title` reaches service validation and
/// becomes a `422` field error instead of a serde `400`.
#[derive(Debug, Default, Deserialize)]
pub struct CreateIssue {
    /// Issue title; trimmed and required.
    #[serde(default)]
    pub title: Option<String>,
    /// Optional description.
    #[serde(default)]
    pub description: Option<String>,
    /// Initial workflow status; defaults to `backlog`.
    #[serde(default)]
    pub status: Option<String>,
    /// Priority name; defaults to `none`.
    #[serde(default)]
    pub priority: Option<String>,
    /// Due date in `YYYY-MM-DD` form.
    #[serde(default)]
    pub due_date: Option<String>,
    /// Labels to attach; duplicates are collapsed.
    #[serde(default)]
    pub label_ids: Option<Vec<String>>,
    /// Parent issue to nest this issue under.
    #[serde(default)]
    pub parent_id: Option<String>,
    /// Project the issue belongs to; defaults to the tenant's default project.
    #[serde(default)]
    pub project_id: Option<String>,
}

/// Body accepted by `POST /api/issues/{id}/move`.
///
/// The client reports the drop neighbours rather than a position: `before_id`
/// is the card immediately above the moved card and `after_id` the card
/// immediately below, matching the board order. Both `null` means the target
/// column is empty.
#[derive(Debug, Deserialize)]
pub struct MoveIssue {
    /// Target workflow status; required.
    pub status: Option<String>,
    /// Identifier of the card that will precede the moved card; `null` at the top.
    #[serde(default)]
    pub before_id: Option<String>,
    /// Identifier of the card that will follow the moved card; `null` at the bottom.
    #[serde(default)]
    pub after_id: Option<String>,
    /// Optimistic concurrency guard against a stale read of the issue.
    #[serde(default)]
    pub expected_revision: Option<i64>,
    /// Optimistic concurrency guard against a stale read of the column.
    #[serde(default)]
    pub expected_status: Option<String>,
}

/// One sibling whose stored position changed during a column rebalance.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SiblingUpdate {
    /// Issue identifier.
    pub id: String,
    /// New board position.
    pub position: f64,
}

/// Response body for `POST /api/issues/{id}/move`.
#[derive(Debug, Serialize)]
pub struct MoveResult {
    /// The moved issue in its new state.
    pub issue: Issue,
    /// Cards renumbered by a rebalance, in board order; empty when none.
    pub sibling_updates: Vec<SiblingUpdate>,
}

/// Body accepted by `PATCH /api/issues/{id}`.
///
/// Absent fields are left unchanged. An explicit `null` clears nullable fields
/// (only `due_date`) and is rejected for the others. Any `status` value,
/// including `null`, is rejected because status changes go through move.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateIssue {
    /// New title; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub title: Option<Option<String>>,
    /// New description; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub description: Option<Option<String>>,
    /// New priority; `null` is rejected.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub priority: Option<Option<String>>,
    /// New due date; `null` clears it.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub due_date: Option<Option<String>>,
    /// Replacement label set; `null` or `[]` clears every label.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub label_ids: Option<Option<Vec<String>>>,
    /// New parent; `null` detaches the issue and makes it top-level.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub parent_id: Option<Option<String>>,
    /// New project; `null` is rejected because every card belongs to a project.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub project_id: Option<Option<String>>,
    /// Rejected whenever present (including `null`).
    #[serde(default, deserialize_with = "deserialize_present")]
    pub status: Option<Value>,
    /// Optimistic concurrency guard.
    #[serde(default)]
    pub expected_revision: Option<i64>,
}

/// Label summary embedded in an issue.
#[derive(Clone, Debug, Serialize)]
pub struct LabelRef {
    /// Label identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Hex color.
    pub color: String,
}

/// Parent summary embedded in an issue.
#[derive(Clone, Debug, Serialize)]
pub struct ParentRef {
    /// Parent issue identifier.
    pub id: String,
    /// Tenant-local issue number.
    pub number: i64,
    /// Title, so the panel can show the parent without a second request.
    pub title: String,
    /// Archival timestamp when the parent is archived.
    pub archived_at: Option<String>,
}

/// Project summary embedded in an issue.
#[derive(Clone, Debug, Serialize)]
pub struct ProjectRef {
    /// Project identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Hex color.
    pub color: String,
}

/// Completion of an issue's direct subtasks.
///
/// Only direct, non-archived children are counted; the status category `done`
/// or `closed` counts as completed. Grandchildren never contribute.
#[derive(Clone, Debug, Default, Serialize)]
pub struct SubtaskProgress {
    /// Number of direct, non-archived children.
    pub total: i64,
    /// How many of those are in a `done` or `closed` status.
    pub completed: i64,
}

/// Full issue representation returned by the API.
#[derive(Clone, Debug, Serialize)]
pub struct Issue {
    /// UUID of the issue.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Tenant-local issue number.
    pub number: i64,
    /// Title.
    pub title: String,
    /// Description.
    pub description: String,
    /// Workflow status key.
    pub status: String,
    /// Priority name.
    pub priority: String,
    /// Due date (`YYYY-MM-DD`) when set.
    pub due_date: Option<String>,
    /// Board ordering position within the status column.
    pub position: f64,
    /// Parent issue identifier when nested.
    pub parent_id: Option<String>,
    /// Project the issue belongs to.
    pub project_id: String,
    /// Project summary, so cards can show their project without a second request.
    pub project: ProjectRef,
    /// Parent summary when the issue is nested.
    pub parent: Option<ParentRef>,
    /// Direct-subtask completion.
    pub subtask_progress: SubtaskProgress,
    /// Optimistic concurrency revision.
    pub revision: i64,
    /// Labels; ordered by name.
    pub labels: Vec<LabelRef>,
    /// Archival timestamp when archived.
    pub archived_at: Option<String>,
    /// Creation timestamp (RFC 3339 UTC).
    pub created_at: String,
    /// Last update timestamp (RFC 3339 UTC).
    pub updated_at: String,
}

/// Paged issue list response.
#[derive(Debug, Serialize)]
pub struct IssueList {
    /// Issues matching the filters.
    pub items: Vec<Issue>,
    /// Total number of matching issues, ignoring pagination.
    pub total: i64,
}

/// Query string accepted by `GET /api/issues`.
///
/// List filters are comma-separated and combine with `AND`; values inside one
/// filter match any of the listed values (`status=backlog,todo`).
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListIssuesQuery {
    /// Include archived issues; defaults to `false`.
    pub include_archived: Option<bool>,
    /// Filter by status keys.
    #[serde(default, deserialize_with = "deserialize_list")]
    pub status: Option<Vec<String>>,
    /// Filter by priority names.
    #[serde(default, deserialize_with = "deserialize_list")]
    pub priority: Option<Vec<String>>,
    /// Filter by label UUIDs.
    #[serde(default, deserialize_with = "deserialize_list")]
    pub label_id: Option<Vec<String>>,
    /// Filter by project ids.
    #[serde(default, deserialize_with = "deserialize_list")]
    pub project_id: Option<Vec<String>>,
    /// Case-insensitive substring search over title and description.
    pub q: Option<String>,
    /// Sort column; one of `board` (default), `number`, `title`, `status`,
    /// `priority`, `due_date`, `created_at`, `updated_at`.
    pub sort: Option<String>,
    /// Sort direction; `asc` (default) or `desc`.
    pub order: Option<String>,
    /// Page size; defaults to 2000 and is capped at 2000.
    pub limit: Option<u32>,
    /// Page offset; defaults to 0.
    pub offset: Option<u32>,
}

/// Body accepted by `POST /api/issues/batch`.
///
/// Each issue is applied independently inside one transaction; a rejected item
/// does not roll back the others. Missing fields reach service validation and
/// become a `422` instead of a serde `400`.
#[derive(Debug, Default, Deserialize)]
pub struct BatchUpdateIssues {
    /// Issues to update; required, de-duplicated, at most 200.
    #[serde(default)]
    pub issue_ids: Option<Vec<String>>,
    /// Fields applied to every issue.
    #[serde(default)]
    pub patch: Option<BatchPatch>,
}

/// Fields a batch request may change.
///
/// Absent fields are left unchanged. `label_ids` is a full replacement set,
/// matching the single-issue PATCH. `archive` archives each issue and cannot be
/// combined with the other fields.
#[derive(Debug, Default, Deserialize)]
pub struct BatchPatch {
    /// Target workflow status; moves each issue to the top of its column.
    #[serde(default)]
    pub status: Option<String>,
    /// New priority name.
    #[serde(default)]
    pub priority: Option<String>,
    /// Replacement label set; `[]` clears every label.
    #[serde(default)]
    pub label_ids: Option<Vec<String>>,
    /// Archive every issue instead of editing fields.
    #[serde(default)]
    pub archive: Option<bool>,
}

/// One issue's outcome inside a batch response.
#[derive(Debug, Serialize)]
pub struct BatchItemResult {
    /// Issue identifier echoed from the request.
    pub issue_id: String,
    /// `updated`, `unchanged`, or `skipped`.
    pub outcome: &'static str,
    /// Machine-readable reason when `outcome` is `skipped`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// The updated issue, present for `updated` outcomes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<Issue>,
}

/// Response body of `POST /api/issues/batch`.
#[derive(Debug, Serialize)]
pub struct BatchResult {
    /// Number of issues that changed.
    pub updated: i64,
    /// Number of issues already in the requested state.
    pub unchanged: i64,
    /// Number of issues that could not be updated.
    pub skipped: i64,
    /// Per-issue outcomes, in request order.
    pub results: Vec<BatchItemResult>,
}
