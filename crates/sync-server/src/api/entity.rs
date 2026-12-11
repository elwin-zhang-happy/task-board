//! `GET /api/sync/entity`: current state of one entity, tombstones included.

use axum::{
    Extension, Json,
    extract::{Query, State, rejection::QueryRejection},
};
use lighthouse_task_board_sync_core::{entity::validate_entity_id, protocol::EntityResponse};
use serde::Deserialize;

use crate::{
    api::shared::entity_response,
    auth::AuthenticatedDevice,
    error::ApiError,
    state::AppState,
    store::{self, entities},
};

#[derive(Debug, Deserialize)]
pub struct EntityQuery {
    entity_type: String,
    entity_id: String,
}

/// Returns the entity document, `deleted = true` for a tombstone, or 404.
///
/// # Errors
///
/// Returns 400 for an unknown type or malformed id, 404 when no row exists, and
/// 500 for database failures.
pub async fn entity(
    State(state): State<AppState>,
    Extension(_device): Extension<AuthenticatedDevice>,
    query: Result<Query<EntityQuery>, QueryRejection>,
) -> Result<Json<EntityResponse>, ApiError> {
    let Query(query) =
        query.map_err(|_| ApiError::BadRequest("invalid query parameters".to_owned()))?;
    let entity_type = store::entity_type_from_str(&query.entity_type).ok_or_else(|| {
        ApiError::BadRequest(
            "entity_type must be one of project, label, issue, comment, activity".to_owned(),
        )
    })?;
    validate_entity_id(&query.entity_id)
        .map_err(|_| ApiError::BadRequest("entity_id must be 1-128 characters".to_owned()))?;

    let mut connection = state.pool.acquire().await.map_err(ApiError::Database)?;
    let found = entities::get(&mut connection, entity_type, &query.entity_id).await?;

    found
        .map(|entity| Json(entity_response(&entity)))
        .ok_or(ApiError::NotFound)
}
