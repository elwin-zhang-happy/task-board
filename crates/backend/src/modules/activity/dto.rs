//! Response shapes and payload helpers for the Activity API.

use serde::Serialize;
use serde_json::Value;

/// One changed field inside an `updated` activity payload.
///
/// `from` / `to` are omitted for fields whose values would be noisy or large
/// (description, label set); the frontend still renders the field name.
#[derive(Clone, Debug, Serialize)]
pub struct ActivityChange {
    /// Stable machine-readable field name (`title`, `priority`, ...).
    pub field: &'static str,
    /// Value before the change, when it is worth recording.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<Value>,
    /// Value after the change, when it is worth recording.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<Value>,
}

/// One activity entry returned by the API.
#[derive(Clone, Debug, Serialize)]
pub struct Activity {
    /// UUID of the activity entry.
    pub id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Issue the activity belongs to.
    pub issue_id: String,
    /// Kind: `created`, `updated`, `moved`, or `archived`.
    pub kind: String,
    /// Structured detail; shape depends on `kind`.
    pub payload: Value,
    /// Creation timestamp (RFC 3339 UTC).
    pub created_at: String,
}

/// Activity list response.
#[derive(Debug, Serialize)]
pub struct ActivityList {
    /// Entries for the issue, oldest first.
    pub items: Vec<Activity>,
    /// Number of entries in `items`.
    pub total: i64,
}
