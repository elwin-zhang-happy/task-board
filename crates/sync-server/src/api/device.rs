//! `PATCH /api/sync/device`: rename the authenticated device.

use axum::{
    Extension, Json,
    extract::{State, rejection::JsonRejection},
};
use lighthouse_task_board_sync_core::protocol::DeviceInfo;
use serde::{Deserialize, Serialize};

use crate::{
    auth::AuthenticatedDevice,
    error::ApiError,
    state::AppState,
    store::devices::{self, DeviceError},
};

#[derive(Debug, Deserialize)]
pub struct UpdateDeviceRequest {
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct UpdateDeviceResponse {
    pub device: DeviceInfo,
}

/// Changes only the display name; id, key prefix, ack cursor, and number
/// blocks are untouched.
///
/// # Errors
///
/// Returns 400 for an unreadable body, 422 for an invalid name, and 401 if the
/// device disappeared between authentication and this write.
pub async fn update_device(
    State(state): State<AppState>,
    Extension(AuthenticatedDevice(device)): Extension<AuthenticatedDevice>,
    payload: Result<Json<UpdateDeviceRequest>, JsonRejection>,
) -> Result<Json<UpdateDeviceResponse>, ApiError> {
    let Json(request) = payload.map_err(ApiError::from_json_rejection)?;

    let mut connection = state.pool.acquire().await.map_err(ApiError::Database)?;
    let updated = devices::update_name(&mut connection, device.id, &request.name)
        .await
        .map_err(map_device_error)?;

    Ok(Json(UpdateDeviceResponse {
        device: DeviceInfo {
            id: updated.id,
            name: updated.name,
            key_prefix: updated.key_prefix,
        },
    }))
}

fn map_device_error(error: DeviceError) -> ApiError {
    match error {
        DeviceError::InvalidName => ApiError::invalid_field("name", "must be 1-80 characters"),
        DeviceError::NotFound(_) => ApiError::Unauthorized,
        DeviceError::Revoked(_) => ApiError::DeviceRevoked,
        DeviceError::AmbiguousName(_) | DeviceError::Random(_) => {
            ApiError::Internal(anyhow::Error::new(error))
        }
        DeviceError::Database(error) => ApiError::Database(error),
    }
}
