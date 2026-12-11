//! Retention pruning, tombstone cleanup, periodic VACUUM, and disk monitoring.
//!
//! Runs hourly from [`spawn_background`] and is also callable directly by tests
//! and the `sync-server backup` / `sync-server maintain` commands. See
//! `docs/sync.md` §7.6 and §7.7 for the retention and operations rules.

use std::{path::Path, time::Duration as StdDuration};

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
/// Free-space watermark for the health endpoint; override with
/// `SYNC_MIN_FREE_BYTES`.
pub const DEFAULT_MIN_FREE_BYTES: u64 = 1024 * 1024 * 1024;
/// Environment variable overriding [`DEFAULT_MIN_FREE_BYTES`].
pub const MIN_FREE_BYTES_ENV: &str = "SYNC_MIN_FREE_BYTES";

/// Storage watermark reported by `GET /api/health`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskStatus {
    /// Free bytes on the data directory, when the platform reports them.
    pub free_bytes: Option<u64>,
    /// Whether free space is below the configured watermark.
    pub low: bool,
}

/// Reads the free-space watermark, falling back to the default.
pub fn min_free_bytes() -> u64 {
    std::env::var(MIN_FREE_BYTES_ENV)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(DEFAULT_MIN_FREE_BYTES)
}

/// Whether `free` bytes are below `threshold`.
pub fn is_low_disk(free: u64, threshold: u64) -> bool {
    free < threshold
}

/// Reads free space for the data directory. Unknown space never fails health.
pub fn disk_status(data_dir: &Path) -> DiskStatus {
    let free_bytes = fs4::available_space(data_dir).ok();
    DiskStatus {
        free_bytes,
        low: free_bytes.is_some_and(|free| is_low_disk(free, min_free_bytes())),
    }
}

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

/// Runs one retention pass and a due VACUUM; used by `sync-server maintain`.
pub async fn run_once(pool: &DatabasePool) -> anyhow::Result<(PruneOutcome, bool)> {
    let outcome = prune(pool).await?;
    let vacuumed = vacuum_if_due(pool).await?;
    Ok((outcome, vacuumed))
}

/// Spawns the hourly maintenance loop; the first pass runs immediately.
pub fn spawn_background(pool: DatabasePool, data_dir: std::path::PathBuf) {
    tokio::spawn(async move {
        loop {
            match run_once(&pool).await {
                Ok((outcome, vacuumed)) => tracing::info!(
                    changes = outcome.changes_pruned,
                    through = outcome.pruned_through,
                    tombstones = outcome.tombstones_pruned,
                    vacuumed,
                    "retention maintenance finished"
                ),
                Err(error) => tracing::warn!(%error, "retention maintenance failed"),
            }
            let disk = disk_status(&data_dir);
            if disk.low {
                tracing::warn!(
                    free_bytes = disk.free_bytes.unwrap_or(0),
                    threshold = min_free_bytes(),
                    data_dir = %data_dir.display(),
                    "sync data directory is low on free space"
                );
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

    #[test]
    fn disk_watermark_compares_free_space_to_the_threshold() {
        assert!(is_low_disk(0, 100));
        assert!(is_low_disk(99, 100));
        assert!(!is_low_disk(100, 100));
        assert!(!is_low_disk(101, 100));
    }

    #[test]
    fn disk_status_reports_space_for_a_real_directory() {
        let temp_dir = tempfile::tempdir().unwrap();
        let status = disk_status(temp_dir.path());
        assert!(
            status.free_bytes.is_some_and(|free| free > 0),
            "the temporary directory should report free space"
        );
    }

    #[tokio::test]
    async fn maintenance_pass_prunes_and_vacuums() {
        let (_temp_dir, pool) = test_pool().await;
        let (outcome, vacuumed) = run_once(&pool).await.unwrap();
        assert_eq!(outcome, PruneOutcome::default());
        assert!(vacuumed);
    }
}
