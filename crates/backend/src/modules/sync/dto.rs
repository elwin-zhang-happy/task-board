//! Request and response shapes for the local sync API.
//!
//! The full device key is accepted on write but never returned; responses only
//! carry the masked `key_prefix` and the embedded `device_id`.

use serde::{Deserialize, Serialize};

/// Body accepted by `PUT /api/sync/settings`.
///
/// Absent fields stay unchanged. `key` is the complete device key; sending a
/// new `server_url` requires it (docs/sync.md §8.1).
#[derive(Debug, Default, Deserialize)]
pub struct UpdateSyncSettings {
    /// Whether synchronization is enabled.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// New server base URL.
    #[serde(default)]
    pub server_url: Option<String>,
    /// New user-visible device name.
    #[serde(default)]
    pub device_name: Option<String>,
    /// Complete device key, accepted only on write.
    #[serde(default)]
    pub key: Option<String>,
    /// Confirms switching the server URL or device identity while the outbox
    /// still holds captured changes (they are discarded by the switch).
    #[serde(default)]
    pub force: Option<bool>,
}

/// Query accepted by `DELETE /api/sync/settings`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ClearSettingsQuery {
    /// Confirms clearing while the outbox still holds captured changes.
    pub force: bool,
}

/// Response body of `GET/PUT /api/sync/settings`.
#[derive(Debug, Serialize)]
pub struct SyncSettings {
    /// Whether the user turned synchronization on.
    pub enabled: bool,
    /// Normalized server URL; empty when unset.
    pub server_url: String,
    /// User-visible device name.
    pub device_name: String,
    /// Masked prefix of the stored key.
    pub key_prefix: Option<String>,
    /// Device id embedded in the key.
    pub device_id: Option<String>,
    /// Whether the stored key and URL are complete enough to run.
    pub configured: bool,
}

/// Response body of `GET /api/sync/status`.
#[derive(Debug, Serialize)]
pub struct SyncStatus {
    /// `disabled`, `connecting`, `idle`, `syncing`, `offline`, `auth_failed`,
    /// `reset_required`, `needs_bootstrap`, `needs_restore`, or `config_error`.
    pub state: String,
    /// Whether the user turned synchronization on.
    pub enabled: bool,
    /// Whether this process holds the database sync lease.
    pub lease_owner: bool,
    /// Whether the `sync.available` event stream is currently connected.
    pub sse_connected: bool,
    /// Device id embedded in the configured key.
    pub device_id: Option<String>,
    /// Captured changes waiting for push.
    pub pending_outbox: i64,
    /// Business rows waiting for capture.
    pub pending_dirty: i64,
    /// Locally recorded conflicts.
    pub conflicts: i64,
    /// Last acknowledged pull cursor (0 before M5).
    pub cursor: i64,
    /// Numbers still available across reserved blocks.
    pub number_balance: i64,
    /// Last successful capture timestamp.
    pub last_capture_at: Option<String>,
    /// Last successful synchronization round.
    pub last_sync_at: Option<String>,
    /// Last capture/lease error, if any.
    pub last_error: Option<String>,
}

/// One locally recorded conflict.
#[derive(Debug, Serialize)]
pub struct SyncConflict {
    /// Conflict identifier.
    pub id: String,
    /// `project`, `label`, `issue`, `comment`, or `activity`.
    pub entity_type: String,
    /// Entity identifier.
    pub entity_id: String,
    /// Field whose local value was overwritten; `null` for record-level data.
    pub field: Option<String>,
    /// Local value, truncated by the writer.
    pub local_value: Option<String>,
    /// Incoming value that won.
    pub remote_value: Option<String>,
    /// Which side won; only `remote` is written locally.
    pub winner: String,
    /// Device that produced the winning value, when known.
    pub remote_device: Option<String>,
    /// Detection timestamp (RFC 3339 UTC).
    pub detected_at: String,
}

/// Response body of `GET /api/sync/conflicts`.
#[derive(Debug, Serialize)]
pub struct SyncConflictList {
    /// Most recent conflicts first.
    pub items: Vec<SyncConflict>,
    /// Number of items in `items`.
    pub total: i64,
}

/// Response body of `POST /api/sync/conflicts/{id}/dismiss`.
#[derive(Debug, Serialize)]
pub struct DismissConflictResponse {
    /// Always true on success; an unknown id returns 404.
    pub dismissed: bool,
}

/// Body accepted by `POST /api/sync/test` (used once M5 wires transport).
#[derive(Debug, Default, Deserialize)]
pub struct TestSyncRequest {
    /// Temporary server URL overriding the saved value.
    #[serde(default)]
    pub server_url: Option<String>,
    /// Temporary complete key overriding the saved value.
    #[serde(default)]
    pub key: Option<String>,
}

/// Response body of `POST /api/sync/{test,run,bootstrap,restore}`.
#[derive(Debug, Serialize)]
pub struct SyncRunResponse {
    /// Final state (`ok`, `idle`, `offline`, `disabled`, ...).
    pub status: String,
    /// Number of entities captured into the outbox.
    pub captured: i64,
    /// Outbox rows pushed during the round.
    pub pushed: i64,
    /// Changes pulled from the hub.
    pub pulled: i64,
    /// Entities whose business rows changed.
    pub applied: i64,
    /// Explanation of what the run did.
    pub message: Option<String>,
}
