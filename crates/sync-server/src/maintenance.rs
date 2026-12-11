//! Retention pruning, tombstone cleanup, and periodic VACUUM.
//!
//! Runs hourly from [`spawn_background`] and is also callable directly by tests.
//! See `docs/sync.md` §7.6 for the retention rules.

use std::time::Duration as StdDuration;

use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{
    db::DatabasePool,
    store::{changes, devices, entities, meta, now_rfc3339},
};

/// How often the background task prunes.
pub const PRUNE_INTERVAL: StdDuration = StdDuration::from_secs(60 * 60);
/// Changes must also be at least this old to be pruned.
pub const CHANGE_PROTECTION_DAYS: i64 = 7;
/// Deleted entities (tombstones) are kept for this long.
pub const TOMBSTONE_RETENTION_DAYS: i64 = 180;
/// Minimum gap between VACUUM runs.
pub const VACUUM_INTERVAL_DAYS: i64 = 7;
/// Metadata key tracking the last VACUUM.
pub const LAST_VACUUM_AT: &str = "last_vacuum_at";

/// What one pruning pass changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PruneOutcome {
    pub changes_pruned: u64,
    pub pruned_through: u64,
    pub tombstones_pruned: u64,
}

/// Deletes change history no active device still needs.
///
/// Active devices are those seen within `meta.retention_days`; the watermark is
/// the smallest `last_ack_seq` among them. With no active devices, only changes
/// older than [`CHANGE_PROTECTION_DAYS`] are removed. Revoked devices are
/// ignored because they can never acknowledge again.
///
/// # Errors
///
/// Returns an error when the database cannot be read or written.
pub async fn prune(pool: &DatabasePool) -> anyhow::Result<PruneOutcome> {
    let now = OffsetDateTime::now_utc();
    let mut transaction = pool.begin_with("BEGIN IMMEDIATE").await?;
    let connection = &mut *transaction;

    let retention_days = meta::retention_days(connection).await?;
    let active_since = now - Duration::days(retention_days);
    let registered = devices::list(connection).await?;

    let active_acks: Vec<u64> = registered
        .iter()
        .filter(|device| !device.is_revoked())
        .filter(|device| {
            device
                .last_seen_at
                .as_deref()
                .and_then(parse_timestamp)
                .is_some_and(|seen| seen >= active_since)
        })
        .map(|device| device.last_ack_seq)
        .collect();

    let prune_before = match active_acks.iter().min() {
        Some(minimum) => *minimum,
        None => changes::max_seq(connection).await?,
    };

    let change_cutoff = format_timestamp(now - Duration::days(CHANGE_PROTECTION_DAYS))?;
    let (deleted_through, changes_pruned) =
        changes::prune_before(connection, prune_before, &change_cutoff).await?;

    let previous_through = meta::pruned_through(connection).await?;
    let pruned_through = previous_through.max(deleted_through);
    if pruned_through > previous_through {
        meta::set_pruned_through(connection, pruned_through).await?;
    }

    let tombstone_cutoff = format_timestamp(now - Duration::days(TOMBSTONE_RETENTION_DAYS))?;
    let tombstones_pruned = entities::prune_tombstones(connection, &tombstone_cutoff).await?;

    transaction.commit().await?;

    let outcome = PruneOutcome {
        changes_pruned,
        pruned_through,
        tombstones_pruned,
    };
    Ok(outcome)
}

/// Runs `VACUUM` when the last one is at least [`VACUUM_INTERVAL_DAYS`] old.
///
/// Returns whether a VACUUM ran.
///
/// # Errors
///
/// Returns an error when the metadata cannot be read/written or VACUUM fails.
pub async fn vacuum_if_due(pool: &DatabasePool) -> anyhow::Result<bool> {
    let now = OffsetDateTime::now_utc();
    let last = {
        let mut connection = pool.acquire().await?;
        meta::get(&mut connection, LAST_VACUUM_AT).await?
    };
    let due = last
        .as_deref()
        .and_then(parse_timestamp)
        .is_none_or(|last| now - last >= Duration::days(VACUUM_INTERVAL_DAYS));
    if !due {
        return Ok(false);
    }

    sqlx::query::query("VACUUM").execute(pool).await?;

    let mut connection = pool.acquire().await?;
    meta::set(&mut connection, LAST_VACUUM_AT, &now_rfc3339()).await?;
    tracing::info!("sync database vacuumed");
    Ok(true)
}

/// Spawns the hourly maintenance loop; the first pass runs immediately.
pub fn spawn_background(pool: DatabasePool) {
    tokio::spawn(async move {
        loop {
            match prune(&pool).await {
                Ok(outcome) => tracing::info!(
                    changes = outcome.changes_pruned,
                    through = outcome.pruned_through,
                    tombstones = outcome.tombstones_pruned,
                    "retention pruning finished"
                ),
                Err(error) => tracing::warn!(%error, "retention pruning failed"),
            }
            match vacuum_if_due(&pool).await {
                Ok(true) => {}
                Ok(false) => {}
                Err(error) => tracing::warn!(%error, "database VACUUM failed"),
            }
            tokio::time::sleep(PRUNE_INTERVAL).await;
        }
    });
}

fn parse_timestamp(text: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(text, &Rfc3339).ok()
}

fn format_timestamp(value: OffsetDateTime) -> anyhow::Result<String> {
    Ok(value.format(&Rfc3339)?)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use lighthouse_task_board_sync_core::{
        hlc::Hlc,
        protocol::{Change, ChangeOp, EntityType},
    };
    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::{
        store::{changes, devices, entities, meta},
        test_support::test_pool,
    };

    fn old_timestamp(days: i64) -> String {
        format_timestamp(OffsetDateTime::now_utc() - Duration::days(days)).unwrap()
    }

    fn change(device_id: Uuid, entity_id: &str) -> Change {
        Change {
            seq: None,
            device_id: None,
            op_id: Uuid::now_v7(),
            entity_type: EntityType::Label,
            entity_id: entity_id.to_owned(),
            op: ChangeOp::Upsert,
            hlc: Hlc::new(1, 0, device_id),
            payload: Some(json!({"id": entity_id})),
            field_hlcs: BTreeMap::new(),
            received_at: None,
        }
    }

    async fn seed_change(pool: &DatabasePool, device_id: Uuid, id: &str, received_at: &str) {
        let mut connection = pool.acquire().await.unwrap();
        changes::append(
            &mut connection,
            device_id,
            &change(device_id, id),
            received_at,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn prunes_up_to_the_slowest_active_device() {
        let (_temp_dir, pool) = test_pool().await;
        let (first, _) = {
            let mut connection = pool.acquire().await.unwrap();
            devices::create(&mut connection, "first").await.unwrap()
        };
        let (second, _) = {
            let mut connection = pool.acquire().await.unwrap();
            devices::create(&mut connection, "second").await.unwrap()
        };

        let old = old_timestamp(30);
        for (index, id) in ["label-1", "label-2", "label-3"].iter().enumerate() {
            seed_change(&pool, first.id, id, &old).await;
            let mut connection = pool.acquire().await.unwrap();
            assert_eq!(
                changes::max_seq(&mut connection).await.unwrap(),
                index as u64 + 1
            );
        }

        {
            let mut connection = pool.acquire().await.unwrap();
            let now = now_rfc3339();
            devices::update_last_seen(&mut connection, first.id, &now)
                .await
                .unwrap();
            devices::update_last_seen(&mut connection, second.id, &now)
                .await
                .unwrap();
            devices::update_ack(&mut connection, first.id, 2)
                .await
                .unwrap();
            devices::update_ack(&mut connection, second.id, 1)
                .await
                .unwrap();
        }

        let outcome = prune(&pool).await.unwrap();
        assert_eq!(outcome.pruned_through, 1);
        assert_eq!(outcome.changes_pruned, 1);

        let mut connection = pool.acquire().await.unwrap();
        assert_eq!(meta::pruned_through(&mut connection).await.unwrap(), 1);
        let remaining = changes::page(&mut connection, 0, 10).await.unwrap();
        assert_eq!(
            remaining
                .iter()
                .map(|change| change.seq.unwrap())
                .collect::<Vec<_>>(),
            vec![2, 3]
        );
    }

    #[tokio::test]
    async fn inactive_devices_do_not_hold_history_back() {
        let (_temp_dir, pool) = test_pool().await;
        let (device, _) = {
            let mut connection = pool.acquire().await.unwrap();
            devices::create(&mut connection, "laptop").await.unwrap()
        };
        let old = old_timestamp(60);
        seed_change(&pool, device.id, "label-1", &old).await;
        seed_change(&pool, device.id, "label-2", &old).await;

        {
            let mut connection = pool.acquire().await.unwrap();
            devices::update_last_seen(&mut connection, device.id, &old)
                .await
                .unwrap();
            devices::update_ack(&mut connection, device.id, 0)
                .await
                .unwrap();
        }

        let outcome = prune(&pool).await.unwrap();
        assert_eq!(outcome.pruned_through, 2);
        assert_eq!(outcome.changes_pruned, 2);
    }

    #[tokio::test]
    async fn recent_changes_survive_even_when_acknowledged() {
        let (_temp_dir, pool) = test_pool().await;
        let (device, _) = {
            let mut connection = pool.acquire().await.unwrap();
            devices::create(&mut connection, "laptop").await.unwrap()
        };
        seed_change(&pool, device.id, "label-1", &now_rfc3339()).await;

        let mut connection = pool.acquire().await.unwrap();
        devices::update_last_seen(&mut connection, device.id, &now_rfc3339())
            .await
            .unwrap();
        devices::update_ack(&mut connection, device.id, 1)
            .await
            .unwrap();
        drop(connection);

        let outcome = prune(&pool).await.unwrap();
        assert_eq!(outcome.pruned_through, 0);
        assert_eq!(outcome.changes_pruned, 0);
    }

    #[tokio::test]
    async fn tombstones_are_retained_for_180_days() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        for (entity_id, updated_at, deleted) in [
            ("label-old", old_timestamp(200), true),
            ("label-new", now_rfc3339(), true),
        ] {
            entities::upsert(
                &mut connection,
                &entities::Entity {
                    entity_type: EntityType::Label,
                    entity_id: entity_id.to_owned(),
                    deleted,
                    payload: json!({}),
                    field_hlcs: BTreeMap::new(),
                    updated_hlc: Hlc::new(1, 0, Uuid::now_v7()),
                    updated_at,
                },
            )
            .await
            .unwrap();
        }
        drop(connection);

        let outcome = prune(&pool).await.unwrap();
        assert_eq!(outcome.tombstones_pruned, 1);

        let mut connection = pool.acquire().await.unwrap();
        assert!(
            entities::get(&mut connection, EntityType::Label, "label-old")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            entities::get(&mut connection, EntityType::Label, "label-new")
                .await
                .unwrap()
                .is_some()
        );
    }

    #[tokio::test]
    async fn vacuum_runs_once_per_interval() {
        let (_temp_dir, pool) = test_pool().await;
        assert!(vacuum_if_due(&pool).await.unwrap());
        assert!(!vacuum_if_due(&pool).await.unwrap());
    }
}
