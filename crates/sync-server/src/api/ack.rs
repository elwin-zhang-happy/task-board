//! `POST /api/sync/ack`: monotonically records the applied pull cursor.

use axum::{
    Extension, Json,
    extract::{State, rejection::JsonRejection},
};
use lighthouse_task_board_sync_core::protocol::{AckRequest, AckResponse};

use crate::{
    auth::AuthenticatedDevice,
    error::ApiError,
    state::AppState,
    store::{devices, meta},
};

use super::shared::high_water;

/// Advances `last_ack_seq` so pruning can tell which history is still needed.
///
/// # Errors
///
/// Returns 400 for an unreadable body and 500 for database failures.
pub async fn ack(
    State(state): State<AppState>,
    Extension(AuthenticatedDevice(device)): Extension<AuthenticatedDevice>,
    payload: Result<Json<AckRequest>, JsonRejection>,
) -> Result<Json<AckResponse>, ApiError> {
    let Json(request) = payload.map_err(ApiError::from_json_rejection)?;

    let mut connection = state.pool.acquire().await.map_err(ApiError::Database)?;
    let connection = &mut *connection;
    let latest = high_water(connection).await?;

    // Clamp to the current tail: an ack can only reflect changes the client
    // actually pulled, and an inflated value would weaken pruning for others.
    let cursor = request.cursor.min(latest);
    devices::update_ack(connection, device.id, cursor).await?;

    let pruned_through = meta::pruned_through(connection).await?;
    Ok(Json(AckResponse {
        pruned_through,
        latest,
    }))
}
