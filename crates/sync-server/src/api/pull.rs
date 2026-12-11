//! `GET /api/sync/pull`: cursor-paged changes with a byte cap.

use axum::{
    Extension, Json,
    extract::{Query, State, rejection::QueryRejection},
};
use lighthouse_task_board_sync_core::protocol::{MAX_PULL_BYTES, MAX_PULL_CHANGES, PullResponse};
use serde::Deserialize;

use crate::{
    auth::AuthenticatedDevice,
    error::ApiError,
    state::AppState,
    store::{changes, meta},
};

use super::shared::high_water;

/// Room kept for the JSON envelope and cursor fields.
const ENVELOPE_BUDGET: usize = 1024;

#[derive(Debug, Deserialize)]
pub struct PullQuery {
    #[serde(default)]
    since: Option<u64>,
    #[serde(default)]
    limit: Option<u32>,
}

/// Returns changes after `since`, oldest first.
///
/// # Errors
///
/// Returns 409 `reset_required` when `since` precedes the pruned history, and
/// 500 for database failures.
pub async fn pull(
    State(state): State<AppState>,
    Extension(_device): Extension<AuthenticatedDevice>,
    query: Result<Query<PullQuery>, QueryRejection>,
) -> Result<Json<PullResponse>, ApiError> {
    let Query(query) =
        query.map_err(|_| ApiError::BadRequest("invalid query parameters".to_owned()))?;
    let since = query.since.unwrap_or(0);
    let limit = query
        .limit
        .unwrap_or(MAX_PULL_CHANGES as u32)
        .clamp(1, MAX_PULL_CHANGES as u32);

    let mut connection = state.pool.acquire().await.map_err(ApiError::Database)?;
    let connection = &mut *connection;

    let pruned_through = meta::pruned_through(connection).await?;
    if since < pruned_through {
        let latest = high_water(connection).await?;
        return Err(ApiError::ResetRequired {
            pruned_through,
            latest,
        });
    }

    let rows = changes::page(connection, since, limit).await?;
    let mut selected = Vec::with_capacity(rows.len());
    let mut bytes = ENVELOPE_BUDGET;

    for change in rows {
        let size = serde_json::to_vec(&change)
            .map_err(|error| ApiError::Internal(anyhow::Error::new(error)))?
            .len()
            + 1;
        // Always return at least one change so a client can make progress even
        // when a single stored document is larger than the page byte budget.
        if !selected.is_empty() && bytes + size > MAX_PULL_BYTES {
            break;
        }
        bytes += size;
        selected.push(change);
    }

    let next_cursor = selected
        .last()
        .and_then(|change| change.seq)
        .unwrap_or(since);
    let latest_cursor = high_water(connection).await?;

    Ok(Json(PullResponse {
        changes: selected,
        next_cursor,
        latest_cursor,
        has_more: next_cursor < latest_cursor,
        pruned_through,
    }))
}
