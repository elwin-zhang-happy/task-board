//! `POST /api/sync/numbers/reserve`: idempotent issue-number blocks.

use axum::{
    Extension, Json,
    extract::{State, rejection::JsonRejection},
};
use lighthouse_task_board_sync_core::protocol::{ReserveRequest, ReserveResponse};

use crate::{
    auth::AuthenticatedDevice,
    error::ApiError,
    state::AppState,
    store::numbers::{self, NumberError},
};

/// Reserves up to 1000 numbers in one transaction.
///
/// Repeating a `reservation_id` returns the original block, so a retried
/// request after a lost response cannot consume a second block.
///
/// # Errors
///
/// Returns 400 for an unreadable body, 422 for an invalid count, 409 when the
/// reservation id belongs to another device, and 500 for database failures.
pub async fn reserve(
    State(state): State<AppState>,
    Extension(AuthenticatedDevice(device)): Extension<AuthenticatedDevice>,
    payload: Result<Json<ReserveRequest>, JsonRejection>,
) -> Result<Json<ReserveResponse>, ApiError> {
    let Json(request) = payload.map_err(ApiError::from_json_rejection)?;

    let mut transaction = state
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(ApiError::Database)?;
    let reservation = numbers::reserve(
        &mut transaction,
        device.id,
        request.reservation_id,
        request.count,
    )
    .await
    .map_err(map_number_error)?;
    transaction.commit().await.map_err(ApiError::Database)?;

    tracing::info!(
        device_id = %device.id,
        reservation_id = %reservation.reservation_id,
        start = reservation.start,
        end = reservation.end,
        "number block reserved"
    );

    Ok(Json(ReserveResponse {
        reservation_id: reservation.reservation_id,
        start: reservation.start,
        end: reservation.end,
        next: reservation.next,
    }))
}

fn map_number_error(error: NumberError) -> ApiError {
    match error {
        NumberError::InvalidCount => ApiError::invalid_field("count", "must be between 1 and 1000"),
        NumberError::ReservationConflict(reservation_id) => ApiError::Conflict {
            code: "reservation_conflict",
            message: format!("reservation {reservation_id} belongs to another device"),
        },
        NumberError::CounterOverflow => ApiError::Internal(anyhow::Error::new(error)),
        NumberError::Database(error) => ApiError::Database(error),
    }
}
