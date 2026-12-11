//! Current entity state used by snapshots and single-entity lookups.
//!
//! Payloads are stored as JSON documents; the server never interprets them.

use std::collections::BTreeMap;

use lighthouse_task_board_sync_core::{hlc::Hlc, protocol::EntityType};
use serde_json::Value;
use sqlx::{query::query, row::Row};
use sqlx_sqlite::{SqliteConnection, SqliteRow};

use super::{decode_error, entity_type_from_str};

/// One row of the `entity` table.
#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    pub entity_type: EntityType,
    pub entity_id: String,
    pub deleted: bool,
    pub payload: Value,
    pub field_hlcs: BTreeMap<String, Hlc>,
    pub updated_hlc: Hlc,
    pub updated_at: String,
}

/// Reads the current state of one entity.
///
/// # Errors
///
/// Returns an error when the database cannot be queried or a stored value is
/// not valid JSON/HLC.
pub async fn get(
    connection: &mut SqliteConnection,
    entity_type: EntityType,
    entity_id: &str,
) -> Result<Option<Entity>, sqlx::Error> {
    let row = sqlx::query::query(
        "SELECT entity_type, entity_id, deleted, payload, field_hlcs, updated_hlc, updated_at
         FROM entity WHERE entity_type = ? AND entity_id = ?",
    )
    .bind(entity_type.as_str())
    .bind(entity_id)
    .fetch_optional(&mut *connection)
    .await?;
    row.as_ref().map(row_to_entity).transpose()
}

/// Inserts or replaces the full current state of an entity.
///
/// # Errors
///
/// Returns an error when values cannot be serialized or written.
pub async fn upsert(connection: &mut SqliteConnection, entity: &Entity) -> Result<(), sqlx::Error> {
    let payload = serde_json::to_string(&entity.payload).map_err(decode_error)?;
    let field_hlcs = serde_json::to_string(&entity.field_hlcs).map_err(decode_error)?;

    query(
        "INSERT INTO entity
             (entity_type, entity_id, deleted, payload, field_hlcs, updated_hlc, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (entity_type, entity_id) DO UPDATE SET
             deleted = excluded.deleted,
             payload = excluded.payload,
             field_hlcs = excluded.field_hlcs,
             updated_hlc = excluded.updated_hlc,
             updated_at = excluded.updated_at",
    )
    .bind(entity.entity_type.as_str())
    .bind(&entity.entity_id)
    .bind(i64::from(entity.deleted))
    .bind(&payload)
    .bind(&field_hlcs)
    .bind(entity.updated_hlc.to_string())
    .bind(&entity.updated_at)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Marks an existing entity as deleted, keeping its payload for audit.
///
/// The tombstone has no field HLCs, per the frozen merge rules. Returns
/// `false` when the entity does not exist; callers create the `{}` tombstone
/// for unknown entities themselves.
///
/// # Errors
///
/// Returns an error when the database cannot be written.
pub async fn mark_deleted(
    connection: &mut SqliteConnection,
    entity_type: EntityType,
    entity_id: &str,
    updated_hlc: Hlc,
    updated_at: &str,
) -> Result<bool, sqlx::Error> {
    let result = query(
        "UPDATE entity
         SET deleted = 1, field_hlcs = '{}', updated_hlc = ?, updated_at = ?
         WHERE entity_type = ? AND entity_id = ?",
    )
    .bind(updated_hlc.to_string())
    .bind(updated_at)
    .bind(entity_type.as_str())
    .bind(entity_id)
    .execute(&mut *connection)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Iterates entities in `(entity_type, entity_id)` order for snapshots.
///
/// `after` is the exclusive key of the last row from the previous page, so a
/// stable ordering yields pages without duplicates or gaps.
///
/// # Errors
///
/// Returns an error when the database cannot be queried or a stored value is
/// invalid.
pub async fn list_page(
    connection: &mut SqliteConnection,
    after: Option<(&str, &str)>,
    limit: u32,
) -> Result<Vec<Entity>, sqlx::Error> {
    let limit = i64::from(limit.max(1));
    let rows = match after {
        Some((entity_type, entity_id)) => sqlx::query::query(
            "SELECT entity_type, entity_id, deleted, payload, field_hlcs, updated_hlc, updated_at
                 FROM entity
                 WHERE (entity_type, entity_id) > (?, ?)
                 ORDER BY entity_type, entity_id
                 LIMIT ?",
        )
        .bind(entity_type)
        .bind(entity_id)
        .bind(limit)
        .fetch_all(&mut *connection)
        .await?,
        None => sqlx::query::query(
            "SELECT entity_type, entity_id, deleted, payload, field_hlcs, updated_hlc, updated_at
                 FROM entity
                 ORDER BY entity_type, entity_id
                 LIMIT ?",
        )
        .bind(limit)
        .fetch_all(&mut *connection)
        .await?,
    };

    rows.iter().map(row_to_entity).collect()
}

/// Iterates live entities of one type in `entity_id` order for snapshots.
///
/// Snapshot output must group types in dependency order (project, label,
/// issue, comment, activity), so callers page each type separately.
///
/// # Errors
///
/// Returns an error when the database cannot be queried or a stored value is
/// invalid.
pub async fn list_live_by_type_page(
    connection: &mut SqliteConnection,
    entity_type: EntityType,
    after_id: Option<&str>,
    limit: u32,
) -> Result<Vec<Entity>, sqlx::Error> {
    let limit = i64::from(limit.max(1));
    let rows = match after_id {
        Some(after_id) => sqlx::query::query(
            "SELECT entity_type, entity_id, deleted, payload, field_hlcs, updated_hlc, updated_at
             FROM entity
             WHERE entity_type = ? AND deleted = 0 AND entity_id > ?
             ORDER BY entity_id
             LIMIT ?",
        )
        .bind(entity_type.as_str())
        .bind(after_id)
        .bind(limit)
        .fetch_all(&mut *connection)
        .await?,
        None => sqlx::query::query(
            "SELECT entity_type, entity_id, deleted, payload, field_hlcs, updated_hlc, updated_at
             FROM entity
             WHERE entity_type = ? AND deleted = 0
             ORDER BY entity_id
             LIMIT ?",
        )
        .bind(entity_type.as_str())
        .bind(limit)
        .fetch_all(&mut *connection)
        .await?,
    };

    rows.iter().map(row_to_entity).collect()
}

/// Deletes tombstones last updated before `cutoff` and returns how many were
/// removed.
///
/// # Errors
///
/// Returns an error when the database cannot be written.
pub async fn prune_tombstones(
    connection: &mut SqliteConnection,
    cutoff: &str,
) -> Result<u64, sqlx::Error> {
    let result = query(
        "DELETE FROM entity
         WHERE deleted = 1 AND julianday(updated_at) < julianday(?)",
    )
    .bind(cutoff)
    .execute(&mut *connection)
    .await?;
    Ok(result.rows_affected())
}

/// Number of stored entities, tombstones included.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn count(connection: &mut SqliteConnection) -> Result<u64, sqlx::Error> {
    let count: i64 = sqlx::query_scalar::query_scalar("SELECT COUNT(*) FROM entity")
        .fetch_one(&mut *connection)
        .await?;
    Ok(u64::try_from(count).unwrap_or(0))
}

fn row_to_entity(row: &SqliteRow) -> Result<Entity, sqlx::Error> {
    let entity_type: String = row.try_get("entity_type")?;
    let entity_type = entity_type_from_str(&entity_type)
        .ok_or_else(|| decode_error(std::io::Error::other("unknown entity type")))?;
    let payload: String = row.try_get("payload")?;
    let field_hlcs: String = row.try_get("field_hlcs")?;
    let updated_hlc: String = row.try_get("updated_hlc")?;
    let deleted: i64 = row.try_get("deleted")?;

    Ok(Entity {
        entity_type,
        entity_id: row.try_get("entity_id")?,
        deleted: deleted != 0,
        payload: serde_json::from_str(&payload).map_err(decode_error)?,
        field_hlcs: serde_json::from_str(&field_hlcs).map_err(decode_error)?,
        updated_hlc: updated_hlc.parse().map_err(decode_error)?,
        updated_at: row.try_get("updated_at")?,
    })
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::test_support::test_pool;

    fn hlc(physical_ms: u64) -> Hlc {
        Hlc::new(physical_ms, 0, Uuid::now_v7())
    }

    fn entity(entity_type: EntityType, entity_id: &str, title: &str) -> Entity {
        Entity {
            entity_type,
            entity_id: entity_id.to_owned(),
            deleted: false,
            payload: serde_json::json!({ "id": entity_id, "title": title }),
            field_hlcs: BTreeMap::from([("title".to_owned(), hlc(1))]),
            updated_hlc: hlc(1),
            updated_at: "2026-12-11T00:00:00Z".to_owned(),
        }
    }

    #[tokio::test]
    async fn upsert_roundtrips_payload_and_field_hlcs() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();

        let original = entity(EntityType::Issue, "issue-1", "First");
        upsert(&mut connection, &original).await.unwrap();
        let loaded = get(&mut connection, EntityType::Issue, "issue-1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded, original);

        let mut updated = original.clone();
        updated.payload = serde_json::json!({ "id": "issue-1", "title": "Second" });
        updated.updated_hlc = hlc(2);
        upsert(&mut connection, &updated).await.unwrap();
        let loaded = get(&mut connection, EntityType::Issue, "issue-1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded, updated);
    }

    #[tokio::test]
    async fn mark_deleted_keeps_payload_and_clears_field_hlcs() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let original = entity(EntityType::Label, "label-1", "Bug");
        upsert(&mut connection, &original).await.unwrap();

        let tombstone_hlc = hlc(3);
        let deleted = mark_deleted(
            &mut connection,
            EntityType::Label,
            "label-1",
            tombstone_hlc,
            "2026-12-11T00:00:01Z",
        )
        .await
        .unwrap();
        assert!(deleted);

        let loaded = get(&mut connection, EntityType::Label, "label-1")
            .await
            .unwrap()
            .unwrap();
        assert!(loaded.deleted);
        assert_eq!(loaded.payload, original.payload);
        assert!(loaded.field_hlcs.is_empty());
        assert_eq!(loaded.updated_hlc, tombstone_hlc);

        assert!(
            !mark_deleted(
                &mut connection,
                EntityType::Label,
                "missing",
                tombstone_hlc,
                "2026-12-11T00:00:01Z"
            )
            .await
            .unwrap()
        );
    }

    #[tokio::test]
    async fn snapshot_pagination_has_no_duplicates_or_gaps() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();

        let mut written = Vec::new();
        for (entity_type, id) in [
            (EntityType::Project, "project-a"),
            (EntityType::Label, "label-z"),
            (EntityType::Issue, "issue-3"),
            (EntityType::Issue, "issue-1"),
            (EntityType::Comment, "comment-x"),
        ] {
            let entity = entity(entity_type, id, id);
            upsert(&mut connection, &entity).await.unwrap();
            written.push(entity);
        }
        written.sort_by(|left, right| {
            (left.entity_type.as_str(), left.entity_id.as_str())
                .cmp(&(right.entity_type.as_str(), right.entity_id.as_str()))
        });

        let mut paged = Vec::new();
        let mut after: Option<(String, String)> = None;
        loop {
            let page = list_page(
                &mut connection,
                after.as_ref().map(|(t, id)| (t.as_str(), id.as_str())),
                2,
            )
            .await
            .unwrap();
            if page.is_empty() {
                break;
            }
            after = page
                .last()
                .map(|entity| (entity.entity_type.to_string(), entity.entity_id.clone()));
            paged.extend(page);
        }

        assert_eq!(paged, written);
        assert_eq!(count(&mut connection).await.unwrap(), 5);
    }
}
