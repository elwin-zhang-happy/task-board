//! Public liveness endpoint.

use axum::{Json, extract::State};
use serde::Serialize;

use crate::{SERVICE_NAME, maintenance, state::AppState};

#[derive(Debug, Serialize)]
pub struct HealthResponse {
    /// `ok`, or `degraded` when the data volume is low on free space.
    pub status: &'static str,
    pub service: &'static str,
    /// `ok`, `low`, or `unknown` when the platform cannot report free space.
    pub storage: &'static str,
}

/// Returns 200 without touching the database or requiring a key.
///
/// Docker and systemd probes use the status code; `storage` is advisory and
/// never turns the response into an error.
pub async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    let disk = maintenance::disk_status(&state.config.data_dir);
    let storage = if disk.low {
        "low"
    } else if disk.free_bytes.is_some() {
        "ok"
    } else {
        "unknown"
    };
    Json(HealthResponse {
        status: if disk.low { "degraded" } else { "ok" },
        service: SERVICE_NAME,
        storage,
    })
}
