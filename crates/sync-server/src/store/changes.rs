//! Append-only change log pulled by devices by cursor.

use std::collections::BTreeMap;

use lighthouse_task_board_sync_core::{hlc::Hlc, protocol::Change};
use sqlx::{query::query, row::Row};
use sqlx_sqlite::{SqliteConnection, SqliteRow};
use uuid::Uuid;

use super::{change_op_from_str, decode_error, entity_type_from_str};

/// Appends a change and returns its server sequence number.
///
/// `received_at` is supplied by the caller so a whole push batch shares one
/// timestamp and the write can live inside a caller-owned transaction.
///
/// # Errors
///
/// Returns an error when a value cannot be serialized or the insert fails
/// (including a duplicate `op_id`).
pub async fn append(
    connection: &mut SqliteConnection,
    device_id: Uuid,
    change: &Change,
    received_at: &str,
) -> Result<u64, sqlx::Error> {
    let payload = change
        .payload
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(decode_error)?;
    let field_hlcs = serde_json::to_string(&change.field_hlcs).map_err(decode_error)?;

    let seq: i64 = sqlx::query_scalar::query_scalar(
        "INSERT INTO change
             (op_id, device_id, entity_type, entity_id, op, hlc, payload, field_hlcs, received_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
         RETURNING seq",
    )
    .bind(change.op_id.to_string())
    .bind(device_id.to_string())
    .bind(change.entity_type.as_str())
    .bind(&change.entity_id)
    .bind(change.op.as_str())
    .bind(change.hlc.to_string())
    .bind(payload)
    .bind(field_hlcs)
    .bind(received_at)
    .fetch_one(&mut *connection)
    .await?;
    Ok(u64::try_from(seq).unwrap_or(0))
}

/// True when a change with this client idempotency key is already stored.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn exists_op_id(
    connection: &mut SqliteConnection,
    op_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let found: Option<i64> =
        sqlx::query_scalar::query_scalar("SELECT 1 FROM change WHERE op_id = ?")
            .bind(op_id.to_string())
            .fetch_optional(&mut *connection)
            .await?;
    Ok(found.is_some())
}

/// Deletes changes at or below `through_seq` older than `cutoff` and returns
/// the highest deleted sequence number plus the number of rows removed (both
/// zero when nothing matched).
///
/// `cutoff` is an RFC 3339 timestamp; SQLite's `julianday` parses both sides so
/// mixed fractional-second formats compare correctly.
///
/// # Errors
///
/// Returns an error when the database cannot be read or written.
pub async fn prune_before(
    connection: &mut SqliteConnection,
    through_seq: u64,
    cutoff: &str,
) -> Result<(u64, u64), sqlx::Error> {
    let through = i64::try_from(through_seq).unwrap_or(i64::MAX);
    let highest: Option<i64> = sqlx::query_scalar::query_scalar(
        "SELECT MAX(seq) FROM change
         WHERE seq <= ? AND julianday(received_at) < julianday(?)",
    )
    .bind(through)
    .bind(cutoff)
    .fetch_one(&mut *connection)
    .await?;

    let Some(highest) = highest else {
        return Ok((0, 0));
    };

    let result = query(
        "DELETE FROM change
         WHERE seq <= ? AND julianday(received_at) < julianday(?)",
    )
    .bind(through)
    .bind(cutoff)
    .execute(&mut *connection)
    .await?;

    Ok((u64::try_from(highest).unwrap_or(0), result.rows_affected()))
}

/// Reads changes with `seq > since`, oldest first.
///
/// # Errors
///
/// Returns an error when the database cannot be queried or a stored value is
/// malformed.
pub async fn page(
    connection: &mut SqliteConnection,
    since: u64,
    limit: u32,
) -> Result<Vec<Change>, sqlx::Error> {
    let rows = sqlx::query::query(
        "SELECT seq, op_id, device_id, entity_type, entity_id, op, hlc, payload,
                field_hlcs, received_at
         FROM change WHERE seq > ? ORDER BY seq LIMIT ?",
    )
    .bind(i64::try_from(since).unwrap_or(i64::MAX))
    .bind(i64::from(limit.max(1)))
    .fetch_all(&mut *connection)
    .await?;
    rows.iter().map(row_to_change).collect()
}

/// The highest stored sequence number, or 0 for an empty log.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn max_seq(connection: &mut SqliteConnection) -> Result<u64, sqlx::Error> {
    let seq: i64 = sqlx::query_scalar::query_scalar("SELECT COALESCE(MAX(seq), 0) FROM change")
        .fetch_one(&mut *connection)
        .await?;
    Ok(u64::try_from(seq).unwrap_or(0))
}

/// Number of stored changes.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn count(connection: &mut SqliteConnection) -> Result<u64, sqlx::Error> {
    let count: i64 = sqlx::query_scalar::query_scalar("SELECT COUNT(*) FROM change")
        .fetch_one(&mut *connection)
        .await?;
    Ok(u64::try_from(count).unwrap_or(0))
}

/// Deletes changes at or below `through_seq` and returns how many were removed.
///
/// # Errors
///
/// Returns an error when the database cannot be written.
pub async fn prune(
    connection: &mut SqliteConnection,
    through_seq: u64,
) -> Result<u64, sqlx::Error> {
    let result = query("DELETE FROM change WHERE seq <= ?")
        .bind(i64::try_from(through_seq).unwrap_or(i64::MAX))
        .execute(&mut *connection)
        .await?;
    Ok(result.rows_affected())
}

fn row_to_change(row: &SqliteRow) -> Result<Change, sqlx::Error> {
    let op_id: String = row.try_get("op_id")?;
    let device_id: String = row.try_get("device_id")?;
    let entity_type: String = row.try_get("entity_type")?;
    let op: String = row.try_get("op")?;
    let hlc: String = row.try_get("hlc")?;
    let payload: Option<String> = row.try_get("payload")?;
    let field_hlcs: Option<String> = row.try_get("field_hlcs")?;
    let seq: i64 = row.try_get("seq")?;

    Ok(Change {
        seq: Some(u64::try_from(seq).unwrap_or(0)),
        device_id: Some(Uuid::parse_str(&device_id).map_err(decode_error)?),
        op_id: Uuid::parse_str(&op_id).map_err(decode_error)?,
        entity_type: entity_type_from_str(&entity_type)
            .ok_or_else(|| decode_error(std::io::Error::other("unknown entity type")))?,
        entity_id: row.try_get("entity_id")?,
        op: change_op_from_str(&op)
            .ok_or_else(|| decode_error(std::io::Error::other("unknown change op")))?,
        hlc: hlc.parse().map_err(decode_error)?,
        payload: payload
            .map(|text| serde_json::from_str(&text).map_err(decode_error))
            .transpose()?,
        field_hlcs: field_hlcs
            .map(|text| serde_json::from_str::<BTreeMap<String, Hlc>>(&text))
            .transpose()
            .map_err(decode_error)?
            .unwrap_or_default(),
        received_at: Some(row.try_get("received_at")?),
    })
}

#[cfg(test)]
mod tests {
    use lighthouse_task_board_sync_core::protocol::{ChangeOp, EntityType};
    use serde_json::json;

    use super::*;
    use crate::{store::devices, test_support::test_pool};

    async fn create_device(connection: &mut SqliteConnection) -> Uuid {
        devices::create(connection, "change-log")
            .await
            .unwrap()
            .0
            .id
    }

    fn change(device_id: Uuid, title: &str) -> Change {
        Change {
            seq: None,
            device_id: None,
            op_id: Uuid::now_v7(),
            entity_type: EntityType::Issue,
            entity_id: "issue-1".to_owned(),
            op: ChangeOp::Upsert,
            hlc: Hlc::new(1, 0, device_id),
            payload: Some(json!({ "id": "issue-1", "title": title })),
            field_hlcs: BTreeMap::from([("title".to_owned(), Hlc::new(1, 0, device_id))]),
            received_at: None,
        }
    }

    #[tokio::test]
    async fn appends_and_pages_by_cursor() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let device = create_device(&mut connection).await;

        let first = append(&mut connection, device, &change(device, "one"), "t1")
            .await
            .unwrap();
        let second = append(&mut connection, device, &change(device, "two"), "t2")
            .await
            .unwrap();
        let third = append(&mut connection, device, &change(device, "three"), "t3")
            .await
            .unwrap();
        assert_eq!((first, second, third), (1, 2, 3));

        let first_page = page(&mut connection, 1, 1).await.unwrap();
        assert_eq!(first_page.len(), 1);
        assert_eq!(first_page[0].seq, Some(2));
        assert_eq!(first_page[0].device_id, Some(device));
        assert_eq!(first_page[0].received_at.as_deref(), Some("t2"));

        let rest = page(&mut connection, 1, 10).await.unwrap();
        assert_eq!(
            rest.iter()
                .map(|change| change.seq.unwrap())
                .collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(max_seq(&mut connection).await.unwrap(), 3);
        assert_eq!(count(&mut connection).await.unwrap(), 3);
    }

    #[tokio::test]
    async fn delete_changes_keep_a_null_payload() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let device = create_device(&mut connection).await;
        let mut deletion = change(device, "gone");
        deletion.op = ChangeOp::Delete;
        deletion.payload = None;
        deletion.field_hlcs.clear();

        append(&mut connection, device, &deletion, "t1")
            .await
            .unwrap();
        let stored = page(&mut connection, 0, 10).await.unwrap();
        assert_eq!(stored[0].op, ChangeOp::Delete);
        assert_eq!(stored[0].payload, None);
        assert!(stored[0].field_hlcs.is_empty());
    }

    #[tokio::test]
    async fn prune_removes_changes_up_to_the_cursor() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let device = create_device(&mut connection).await;
        for title in ["one", "two", "three"] {
            append(&mut connection, device, &change(device, title), "t")
                .await
                .unwrap();
        }

        assert_eq!(prune(&mut connection, 2).await.unwrap(), 2);
        assert_eq!(count(&mut connection).await.unwrap(), 1);
        assert_eq!(max_seq(&mut connection).await.unwrap(), 3);
        let remaining = page(&mut connection, 0, 10).await.unwrap();
        assert_eq!(remaining[0].seq, Some(3));
    }

    #[tokio::test]
    async fn duplicate_op_id_is_rejected() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let device = create_device(&mut connection).await;
        let change = change(device, "once");
        append(&mut connection, device, &change, "t1")
            .await
            .unwrap();
        assert!(
            append(&mut connection, device, &change, "t2")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn empty_log_reports_zero() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        assert_eq!(max_seq(&mut connection).await.unwrap(), 0);
        assert_eq!(count(&mut connection).await.unwrap(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_appends_are_serialized_without_gaps() {
        let (_temp_dir, pool) = test_pool().await;
        let device = {
            let mut connection = pool.acquire().await.unwrap();
            create_device(&mut connection).await
        };

        let mut tasks = Vec::new();
        for _ in 0..20 {
            let pool = pool.clone();
            tasks.push(tokio::spawn(async move {
                let mut connection = pool.acquire().await.unwrap();
                append(&mut connection, device, &change(device, "concurrent"), "t")
                    .await
                    .unwrap()
            }));
        }

        let mut seqs = Vec::new();
        for task in tasks {
            seqs.push(task.await.unwrap());
        }
        seqs.sort_unstable();
        assert_eq!(seqs, (1..=20).collect::<Vec<_>>());

        let mut connection = pool.acquire().await.unwrap();
        assert_eq!(max_seq(&mut connection).await.unwrap(), 20);
    }
}
