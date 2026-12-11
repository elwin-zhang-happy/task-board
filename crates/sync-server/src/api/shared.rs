//! Shared helpers for the sync data-plane handlers.

use lighthouse_task_board_sync_core::protocol::EntityResponse;
use sqlx_sqlite::SqliteConnection;

use crate::store::{changes, entities::Entity, meta};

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

/// Highest cursor a client may hold, even after the change log was pruned.
///
/// `MAX(seq)` drops to zero when every change row is deleted; the high-water
/// mark must stay at `pruned_through` so snapshot/pull/ack do not send clients
/// backwards into a reset loop.
pub(crate) async fn high_water(connection: &mut SqliteConnection) -> Result<u64, sqlx::Error> {
    let latest = changes::max_seq(connection).await?;
    let pruned = meta::pruned_through(connection).await?;
    Ok(latest.max(pruned))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::initialize_data_dir;

    #[tokio::test]
    async fn high_water_never_moves_below_pruned_through() {
        let temp = tempfile::tempdir().expect("temporary directory");
        let pool = initialize_data_dir(temp.path()).await.expect("database");
        let mut conn = pool.acquire().await.expect("connection");
        meta::set_pruned_through(&mut conn, 42)
            .await
            .expect("pruned through");
        assert_eq!(high_water(&mut conn).await.expect("high water"), 42);
        pool.close().await;
    }
}
