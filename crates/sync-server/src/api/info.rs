//! `GET /api/sync/info`: workspace, device, protocol, cursor, counts, limits.

use axum::{Extension, Json, extract::State};
use lighthouse_task_board_sync_core::protocol::{
    CountsInfo, CursorInfo, DeviceInfo, InfoResponse, LimitsInfo, MAX_PULL_BYTES, MAX_PULL_CHANGES,
    MAX_PUSH_BYTES, MAX_PUSH_CHANGES, PROTOCOL_VERSION, WorkspaceInfo,
};

use crate::{
    auth::AuthenticatedDevice,
    db::now_rfc3339,
    error::ApiError,
    state::AppState,
    store::{changes, devices, entities, meta},
};

use super::shared::high_water;

/// Reports everything a client needs before synchronizing.
///
/// # Errors
///
/// Returns an error when the workspace or counters cannot be read.
pub async fn info(
    State(state): State<AppState>,
    Extension(AuthenticatedDevice(device)): Extension<AuthenticatedDevice>,
) -> Result<Json<InfoResponse>, ApiError> {
    let workspace = crate::db::load_workspace(&state.pool)
        .await
        .map_err(ApiError::Internal)?
        .ok_or_else(|| ApiError::Internal(anyhow::anyhow!("workspace row is missing")))?;

    let mut connection = state.pool.acquire().await.map_err(ApiError::Database)?;
    let connection = &mut *connection;
    let latest = high_water(connection).await?;
    let entity_count = entities::count(connection).await?;
    let change_count = changes::count(connection).await?;
    let device_count = devices::count(connection).await?;
    let pruned_through = meta::pruned_through(connection).await?;
    let initialized = meta::is_initialized(connection, change_count).await?;

    Ok(Json(InfoResponse {
        workspace: WorkspaceInfo {
            id: workspace.id,
            name: workspace.name,
            initialized,
        },
        device: DeviceInfo {
            id: device.id,
            name: device.name,
            key_prefix: device.key_prefix,
        },
        protocol: PROTOCOL_VERSION,
        server_time: now_rfc3339(),
        cursor: CursorInfo {
            latest,
            pruned_through,
        },
        counts: CountsInfo {
            entities: entity_count,
            changes: change_count,
            devices: device_count,
        },
        limits: LimitsInfo {
            push_changes: u64::try_from(MAX_PUSH_CHANGES).unwrap_or(0),
            pull_changes: u64::try_from(MAX_PULL_CHANGES).unwrap_or(0),
            push_bytes: u64::try_from(MAX_PUSH_BYTES).unwrap_or(0),
            pull_bytes: u64::try_from(MAX_PULL_BYTES).unwrap_or(0),
        },
    }))
}
