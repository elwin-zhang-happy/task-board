//! Issue-number counter, reserved blocks, and number occupancy.

use lighthouse_task_board_sync_core::protocol::MAX_NUMBER_RESERVATION;
use sqlx::{query::query, row::Row};
use sqlx_sqlite::SqliteConnection;
use thiserror::Error;
use uuid::Uuid;

/// One issued number block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reservation {
    pub reservation_id: Uuid,
    pub start: u64,
    pub end: u64,
    /// Counter value after this block, i.e. the first number of the next block.
    pub next: u64,
}

/// Number-allocation failures.
#[derive(Debug, Error)]
pub enum NumberError {
    #[error("reservation count must be 1-{MAX_NUMBER_RESERVATION}")]
    InvalidCount,
    #[error("reservation {0} belongs to another device")]
    ReservationConflict(Uuid),
    #[error("the issue-number counter overflowed")]
    CounterOverflow,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Ensures the singleton counter row exists.
///
/// # Errors
///
/// Returns an error when the row cannot be written.
pub async fn ensure_counter(connection: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    query("INSERT INTO number_counter (id, next_number) VALUES (1, 1) ON CONFLICT (id) DO NOTHING")
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// Reads the next number that would be issued, defaulting to 1.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn next_number(connection: &mut SqliteConnection) -> Result<u64, sqlx::Error> {
    let next: Option<i64> =
        sqlx::query_scalar::query_scalar("SELECT next_number FROM number_counter WHERE id = 1")
            .fetch_optional(&mut *connection)
            .await?;
    Ok(next
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or(1))
}

/// Overrides the counter; used by bootstrap to continue after the highest
/// imported number.
///
/// # Errors
///
/// Returns an error when the row cannot be written.
pub async fn set_next_number(
    connection: &mut SqliteConnection,
    next_number: u64,
) -> Result<(), sqlx::Error> {
    let next_number = i64::try_from(next_number.max(1)).unwrap_or(i64::MAX);
    query(
        "INSERT INTO number_counter (id, next_number) VALUES (1, ?)
         ON CONFLICT (id) DO UPDATE SET next_number = excluded.next_number",
    )
    .bind(next_number)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Reserves a contiguous block for a device.
///
/// The caller owns the transaction, so the read-modify-write sequence is
/// atomic with the surrounding push. Repeating the same `reservation_id` is
/// idempotent and returns the original block.
///
/// # Errors
///
/// Returns an error for an invalid count, a reused reservation id from another
/// device, counter overflow, or a database failure.
pub async fn reserve(
    connection: &mut SqliteConnection,
    device_id: Uuid,
    reservation_id: Uuid,
    count: u32,
) -> Result<Reservation, NumberError> {
    if count == 0 || count > MAX_NUMBER_RESERVATION {
        return Err(NumberError::InvalidCount);
    }

    if let Some(existing) = find_reservation(&mut *connection, reservation_id).await? {
        if existing.0 != device_id {
            return Err(NumberError::ReservationConflict(reservation_id));
        }
        return Ok(Reservation {
            reservation_id,
            start: existing.1,
            end: existing.2,
            next: next_number(&mut *connection).await?,
        });
    }

    let start = next_number(&mut *connection).await?;
    let end = start
        .checked_add(u64::from(count) - 1)
        .ok_or(NumberError::CounterOverflow)?;
    let next = end.checked_add(1).ok_or(NumberError::CounterOverflow)?;

    query(
        "INSERT INTO number_block (id, device_id, start_number, end_number, created_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(reservation_id.to_string())
    .bind(device_id.to_string())
    .bind(i64::try_from(start).unwrap_or(i64::MAX))
    .bind(i64::try_from(end).unwrap_or(i64::MAX))
    .bind(super::now_rfc3339())
    .execute(&mut *connection)
    .await?;

    query("UPDATE number_counter SET next_number = ? WHERE id = 1")
        .bind(i64::try_from(next).unwrap_or(i64::MAX))
        .execute(&mut *connection)
        .await?;

    Ok(Reservation {
        reservation_id,
        start,
        end,
        next,
    })
}

/// True when `number` falls inside a block reserved by `device_id`.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn number_in_device_block(
    connection: &mut SqliteConnection,
    device_id: Uuid,
    number: u64,
) -> Result<bool, sqlx::Error> {
    let number = i64::try_from(number).unwrap_or(i64::MAX);
    let found: Option<i64> = sqlx::query_scalar::query_scalar(
        "SELECT 1 FROM number_block
         WHERE device_id = ? AND start_number <= ? AND end_number >= ?",
    )
    .bind(device_id.to_string())
    .bind(number)
    .bind(number)
    .fetch_optional(&mut *connection)
    .await?;
    Ok(found.is_some())
}

/// Allocates the next free server-owned number and advances the counter.
///
/// The push path holds `BEGIN IMMEDIATE` around this call, so the number cannot
/// race another push or reservation. Starting above the highest occupied number
/// guarantees the returned value is free even if the counter fell behind.
///
/// # Errors
///
/// Returns an error when the database cannot be read or written.
pub async fn allocate(connection: &mut SqliteConnection) -> Result<u64, sqlx::Error> {
    let next = next_number(&mut *connection)
        .await?
        .max(max_number(&mut *connection).await?.saturating_add(1))
        .max(1);
    set_next_number(&mut *connection, next.saturating_add(1)).await?;
    Ok(next)
}

/// Claims an issue number for an entity. Returns `false` when either the
/// number or the entity already has a row.
///
/// # Errors
///
/// Returns an error when the database cannot be written.
pub async fn occupy_number(
    connection: &mut SqliteConnection,
    number: u64,
    entity_id: &str,
) -> Result<bool, sqlx::Error> {
    let result = query(
        "INSERT INTO issue_number (number, entity_id) VALUES (?, ?)
         ON CONFLICT DO NOTHING",
    )
    .bind(i64::try_from(number).unwrap_or(i64::MAX))
    .bind(entity_id)
    .execute(&mut *connection)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Looks up the number assigned to an entity.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn number_for_entity(
    connection: &mut SqliteConnection,
    entity_id: &str,
) -> Result<Option<u64>, sqlx::Error> {
    let number: Option<i64> =
        sqlx::query_scalar::query_scalar("SELECT number FROM issue_number WHERE entity_id = ?")
            .bind(entity_id)
            .fetch_optional(&mut *connection)
            .await?;
    Ok(number.and_then(|value| u64::try_from(value).ok()))
}

/// Looks up the entity that owns a number.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn entity_for_number(
    connection: &mut SqliteConnection,
    number: u64,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::query_scalar("SELECT entity_id FROM issue_number WHERE number = ?")
        .bind(i64::try_from(number).unwrap_or(i64::MAX))
        .fetch_optional(&mut *connection)
        .await
}

/// Highest number ever assigned, or 0.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn max_number(connection: &mut SqliteConnection) -> Result<u64, sqlx::Error> {
    let number: Option<i64> =
        sqlx::query_scalar::query_scalar("SELECT MAX(number) FROM issue_number")
            .fetch_one(&mut *connection)
            .await?;
    Ok(number
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or(0))
}

async fn find_reservation(
    connection: &mut SqliteConnection,
    reservation_id: Uuid,
) -> Result<Option<(Uuid, u64, u64)>, sqlx::Error> {
    let row = sqlx::query::query(
        "SELECT device_id, start_number, end_number FROM number_block WHERE id = ?",
    )
    .bind(reservation_id.to_string())
    .fetch_optional(&mut *connection)
    .await?;

    row.as_ref()
        .map(|row| {
            let device_id: String = row.try_get("device_id")?;
            let start: i64 = row.try_get("start_number")?;
            let end: i64 = row.try_get("end_number")?;
            Ok((
                Uuid::parse_str(&device_id).map_err(super::decode_error)?,
                u64::try_from(start).unwrap_or(0),
                u64::try_from(end).unwrap_or(0),
            ))
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::devices;
    use crate::test_support::test_pool;

    async fn device(connection: &mut SqliteConnection) -> Uuid {
        devices::create(connection, "numbers").await.unwrap().0.id
    }

    #[tokio::test]
    async fn reserve_issues_contiguous_blocks() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let device_id = device(&mut connection).await;

        let first = reserve(&mut connection, device_id, Uuid::now_v7(), 100)
            .await
            .unwrap();
        assert_eq!((first.start, first.end, first.next), (1, 100, 101));

        let second = reserve(&mut connection, device_id, Uuid::now_v7(), 10)
            .await
            .unwrap();
        assert_eq!((second.start, second.end, second.next), (101, 110, 111));
        assert_eq!(next_number(&mut connection).await.unwrap(), 111);
    }

    #[tokio::test]
    async fn repeated_reservation_is_idempotent() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let device_id = device(&mut connection).await;
        let reservation_id = Uuid::now_v7();

        let first = reserve(&mut connection, device_id, reservation_id, 5)
            .await
            .unwrap();
        let again = reserve(&mut connection, device_id, reservation_id, 5)
            .await
            .unwrap();
        assert_eq!(first, again);
        assert_eq!(next_number(&mut connection).await.unwrap(), 6);
    }

    #[tokio::test]
    async fn reservation_ids_are_bound_to_their_device() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let first_device = device(&mut connection).await;
        let second_device = device(&mut connection).await;
        let reservation_id = Uuid::now_v7();

        reserve(&mut connection, first_device, reservation_id, 5)
            .await
            .unwrap();
        assert!(matches!(
            reserve(&mut connection, second_device, reservation_id, 5).await,
            Err(NumberError::ReservationConflict(_))
        ));
    }

    #[tokio::test]
    async fn rejects_out_of_range_counts() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let device_id = device(&mut connection).await;
        assert!(matches!(
            reserve(&mut connection, device_id, Uuid::now_v7(), 0).await,
            Err(NumberError::InvalidCount)
        ));
        assert!(matches!(
            reserve(
                &mut connection,
                device_id,
                Uuid::now_v7(),
                MAX_NUMBER_RESERVATION + 1
            )
            .await,
            Err(NumberError::InvalidCount)
        ));
    }

    #[tokio::test]
    async fn numbers_are_unique_per_entity() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();

        assert!(occupy_number(&mut connection, 7, "issue-7").await.unwrap());
        assert!(
            !occupy_number(&mut connection, 7, "issue-other")
                .await
                .unwrap()
        );
        assert!(!occupy_number(&mut connection, 8, "issue-7").await.unwrap());
        assert_eq!(
            number_for_entity(&mut connection, "issue-7").await.unwrap(),
            Some(7)
        );
        assert_eq!(
            entity_for_number(&mut connection, 7).await.unwrap(),
            Some("issue-7".to_owned())
        );
        assert_eq!(max_number(&mut connection).await.unwrap(), 7);
    }

    #[tokio::test]
    async fn counter_can_be_repositioned() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        set_next_number(&mut connection, 42).await.unwrap();
        assert_eq!(next_number(&mut connection).await.unwrap(), 42);
    }
}
