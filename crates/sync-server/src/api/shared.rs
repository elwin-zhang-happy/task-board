//! Shared helpers for the sync data-plane handlers.

use lighthouse_task_board_sync_core::protocol::EntityResponse;

use crate::store::entities::Entity;

/// Builds the wire representation of the server's current entity state.
pub(crate) fn entity_response(entity: &Entity) -> EntityResponse {
    EntityResponse {
        entity_type: entity.entity_type,
        entity_id: entity.entity_id.clone(),
        deleted: entity.deleted,
        payload: entity.payload.clone(),
        field_hlcs: entity.field_hlcs.clone(),
        updated_hlc: entity.updated_hlc,
    }
}
