//! Issue number blocks issued by the sync hub (docs/sync.md §6).
//!
//! The hub owns the global number space but hands it out in blocks, so a device
//! can keep creating cards while offline. Only the lease owner reserves new
//! blocks; every process sharing the database consumes the same table.

use sqlx::{query::query, query_scalar::query_scalar};
use sqlx_sqlite::SqliteConnection;

use crate::{platform::error::AppError, platform::tenant::TenantId};

/// Numbers requested per reservation (docs/sync.md §6.2).
pub const BLOCK_SIZE: u32 = 100;
/// Reserve another block when fewer than this many numbers remain (20%).
pub const LOW_WATERMARK: i64 = 20;

/// Numbers still available across every reserved block.
pub async fn balance(conn: &mut SqliteConnection) -> Result<i64, AppError> {
    let balance = query_scalar::<_, i64>(
        "SELECT COALESCE(SUM(end_number - next_number + 1), 0) \
         FROM sync_number_block WHERE next_number <= end_number",
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(balance)
}

/// Whether a new block should be requested.
pub fn needs_reservation(balance: i64) -> bool {
    balance <= LOW_WATERMARK
}

/// Drops all reserved blocks. Called when disabling sync, switching hubs, or
/// finishing bootstrap/restore so numbers from an old identity are never
/// reissued.
pub async fn clear_blocks(conn: &mut SqliteConnection) -> Result<(), AppError> {
    query("DELETE FROM sync_number_block")
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Takes the next number from the lowest available block.
///
/// Returns `None` when every block is exhausted; callers must surface
/// `number_block_exhausted` instead of silently falling back to the local
/// counter.
pub async fn next_number(conn: &mut SqliteConnection) -> Result<Option<i64>, AppError> {
    let number = query_scalar::<_, i64>(
        "UPDATE sync_number_block SET next_number = next_number + 1 \
         WHERE reservation_id = ( \
             SELECT reservation_id FROM sync_number_block \
             WHERE next_number <= end_number \
             ORDER BY start_number ASC, reservation_id ASC LIMIT 1 \
         ) \
         RETURNING next_number - 1",
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(number)
}

/// Stores a block returned by `POST /api/sync/numbers/reserve`.
///
/// Repeating a reservation id keeps the original row, matching the server's
/// idempotent response.
pub async fn insert_block(
    conn: &mut SqliteConnection,
    reservation_id: &str,
    start: i64,
    end: i64,
    created_at: &str,
) -> Result<(), AppError> {
    query(
        "INSERT INTO sync_number_block \
         (reservation_id, start_number, end_number, next_number, created_at) \
         VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT(reservation_id) DO NOTHING",
    )
    .bind(reservation_id)
    .bind(start)
    .bind(end)
    .bind(start)
    .bind(created_at)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Moves the local counter past every existing card.
///
/// Called when sync is disabled and after bootstrap/restore, so switching back
/// to the local counter never reissues a number that was already handed out.
pub async fn reset_counter_to_max_plus_one(
    conn: &mut SqliteConnection,
    tenant: TenantId,
) -> Result<(), AppError> {
    let tenant_id = tenant.to_string();
    query(
        "INSERT INTO issue_number_counter (tenant_id, next_number) \
         SELECT ?, COALESCE(MAX(number), 0) + 1 FROM issue WHERE tenant_id = ? \
         ON CONFLICT(tenant_id) DO UPDATE SET \
             next_number = MAX(issue_number_counter.next_number, excluded.next_number)",
    )
    .bind(&tenant_id)
    .bind(&tenant_id)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Raises the local counter to at least `minimum`.
pub async fn raise_counter(
    conn: &mut SqliteConnection,
    tenant: TenantId,
    minimum: i64,
) -> Result<(), AppError> {
    let tenant_id = tenant.to_string();
    query(
        "INSERT INTO issue_number_counter (tenant_id, next_number) VALUES (?, ?) \
         ON CONFLICT(tenant_id) DO UPDATE SET \
             next_number = MAX(issue_number_counter.next_number, excluded.next_number)",
    )
    .bind(&tenant_id)
    .bind(minimum)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Error returned when the device has no numbers left and cannot reach the hub.
pub fn exhausted() -> AppError {
    AppError::Conflict {
        code: "number_block_exhausted",
        message: "Sync number block is exhausted; reconnect the device and retry",
    }
}

#[cfg(test)]
mod tests {
    use sqlx::query_scalar::query_scalar;

    use super::*;
    use crate::{
        platform::{db::initialize_database, tenant::LOCAL_TENANT_ID},
        test_support,
    };

    async fn connection() -> (tempfile::TempDir, sqlx_sqlite::SqlitePool) {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let url = test_support::database_url(&temp_dir);
        let pool = initialize_database(&url)
            .await
            .expect("database should initialize");
        (temp_dir, pool)
    }

    #[tokio::test]
    async fn consumes_blocks_in_order_and_reports_exhaustion() {
        let (_temp_dir, pool) = connection().await;
        let mut conn = pool.acquire().await.expect("connection");
        insert_block(&mut conn, "block-1", 10, 11, "2026-12-11T00:00:00Z")
            .await
            .expect("block");
        insert_block(&mut conn, "block-2", 20, 20, "2026-12-11T00:00:00Z")
            .await
            .expect("block");
        assert_eq!(balance(&mut conn).await.expect("balance"), 3);

        for expected in [10, 11, 20] {
            assert_eq!(
                next_number(&mut conn).await.expect("number"),
                Some(expected)
            );
        }
        assert_eq!(next_number(&mut conn).await.expect("exhausted"), None);
        assert_eq!(balance(&mut conn).await.expect("balance"), 0);
    }

    #[tokio::test]
    async fn duplicate_reservations_do_not_extend_the_block() {
        let (_temp_dir, pool) = connection().await;
        let mut conn = pool.acquire().await.expect("connection");
        insert_block(&mut conn, "block-1", 1, 100, "2026-12-11T00:00:00Z")
            .await
            .expect("block");
        insert_block(&mut conn, "block-1", 1, 100, "2026-12-11T00:00:00Z")
            .await
            .expect("duplicate");
        assert_eq!(balance(&mut conn).await.expect("balance"), 100);
    }

    #[tokio::test]
    async fn clearing_blocks_removes_reserved_numbers() {
        let (_temp_dir, pool) = connection().await;
        let mut conn = pool.acquire().await.expect("connection");
        insert_block(&mut conn, "block-1", 1, 100, "2026-12-11T00:00:00Z")
            .await
            .expect("block");
        clear_blocks(&mut conn).await.expect("clear");
        assert_eq!(balance(&mut conn).await.expect("balance"), 0);
    }

    #[tokio::test]
    async fn counter_moves_past_the_highest_existing_number() {
        let (_temp_dir, pool) = connection().await;
        let mut conn = pool.acquire().await.expect("connection");
        query(
            "INSERT INTO issue (id, tenant_id, number, title, status, position, project_id, created_at, updated_at) \
             VALUES ('issue-1', ?, 9, 'Card', 'backlog', 1024, ?, '2026-12-11T00:00:00Z', '2026-12-11T00:00:00Z')",
        )
        .bind(LOCAL_TENANT_ID.to_string())
        .bind(format!("default-{LOCAL_TENANT_ID}"))
        .execute(&mut *conn)
        .await
        .expect("issue");

        reset_counter_to_max_plus_one(&mut conn, LOCAL_TENANT_ID)
            .await
            .expect("reset");
        let next: i64 =
            query_scalar("SELECT next_number FROM issue_number_counter WHERE tenant_id = ?")
                .bind(LOCAL_TENANT_ID.to_string())
                .fetch_one(&mut *conn)
                .await
                .expect("counter");
        assert_eq!(next, 10);

        // A later reset never moves the counter backwards.
        reset_counter_to_max_plus_one(&mut conn, LOCAL_TENANT_ID)
            .await
            .expect("reset again");
        let next: i64 =
            query_scalar("SELECT next_number FROM issue_number_counter WHERE tenant_id = ?")
                .bind(LOCAL_TENANT_ID.to_string())
                .fetch_one(&mut *conn)
                .await
                .expect("counter");
        assert_eq!(next, 10);
    }

    #[test]
    fn low_watermark_is_twenty_numbers() {
        assert!(!needs_reservation(21));
        assert!(needs_reservation(20));
        assert!(needs_reservation(0));
    }
}
