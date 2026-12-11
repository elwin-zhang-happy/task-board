//! Single-writer lease over the shared local database.
//!
//! The owner is a process-instance UUID. A holder renews every 20 seconds; a
//! lease that has not been renewed for 60 seconds can be taken over. Only the
//! owner captures changes, installs triggers, or (from M5) talks to the hub.

use std::time::{SystemTime, UNIX_EPOCH};

use sqlx::{query::query, query_scalar::query_scalar};
use sqlx_sqlite::SqliteConnection;

/// A lease older than this may be taken over.
pub const LEASE_TTL_MS: u64 = 60_000;
/// How often the owner is expected to renew.
pub const RENEW_INTERVAL_MS: u64 = 20_000;

/// Current epoch time in milliseconds.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Acquires or renews the lease for `owner`.
///
/// Returns `true` when `owner` holds the lease afterwards. An unexpired lease
/// held by another process is left untouched.
pub async fn acquire(
    conn: &mut SqliteConnection,
    owner: &str,
    now_ms: u64,
) -> Result<bool, sqlx::Error> {
    query(
        "INSERT INTO sync_lease (id, owner, renewed_at) VALUES (1, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET owner = excluded.owner, renewed_at = excluded.renewed_at \
         WHERE sync_lease.owner = excluded.owner \
            OR sync_lease.renewed_at <= excluded.renewed_at - ?",
    )
    .bind(owner)
    .bind(as_i64(now_ms))
    .bind(as_i64(LEASE_TTL_MS))
    .execute(&mut *conn)
    .await?;

    Ok(current_owner(conn).await?.as_deref() == Some(owner))
}

/// Extends the lease if `owner` still holds it.
pub async fn renew(
    conn: &mut SqliteConnection,
    owner: &str,
    now_ms: u64,
) -> Result<bool, sqlx::Error> {
    let result = query("UPDATE sync_lease SET renewed_at = ? WHERE id = 1 AND owner = ?")
        .bind(as_i64(now_ms))
        .bind(owner)
        .execute(&mut *conn)
        .await?;
    Ok(result.rows_affected() == 1)
}

/// Releases the lease when `owner` holds it. Another owner is untouched.
pub async fn release(conn: &mut SqliteConnection, owner: &str) -> Result<(), sqlx::Error> {
    query("DELETE FROM sync_lease WHERE id = 1 AND owner = ?")
        .bind(owner)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Returns the current owner, if any.
pub async fn current_owner(conn: &mut SqliteConnection) -> Result<Option<String>, sqlx::Error> {
    query_scalar::<_, String>("SELECT owner FROM sync_lease WHERE id = 1")
        .fetch_optional(&mut *conn)
        .await
}

fn as_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::db::initialize_database;

    async fn test_connection() -> (tempfile::TempDir, sqlx_sqlite::SqlitePool) {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let database_url = format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let pool = initialize_database(&database_url)
            .await
            .expect("database should initialize");
        (temp_dir, pool)
    }

    #[tokio::test]
    async fn first_owner_acquires_and_a_second_process_waits() {
        let (_temp_dir, pool) = test_connection().await;
        let mut conn = pool.acquire().await.expect("connection");

        assert!(acquire(&mut conn, "owner-a", 1_000).await.expect("acquire"));
        assert!(
            !acquire(&mut conn, "owner-b", 1_001)
                .await
                .expect("second acquire")
        );
        assert_eq!(
            current_owner(&mut conn).await.expect("owner"),
            Some("owner-a".to_owned())
        );
        assert!(renew(&mut conn, "owner-a", 2_000).await.expect("renew"));
        assert!(!renew(&mut conn, "owner-b", 2_000).await.expect("renew"));
    }

    #[tokio::test]
    async fn expired_lease_can_be_taken_over() {
        let (_temp_dir, pool) = test_connection().await;
        let mut conn = pool.acquire().await.expect("connection");

        assert!(
            acquire(&mut conn, "owner-a", 10_000)
                .await
                .expect("acquire")
        );
        assert!(
            !acquire(&mut conn, "owner-b", 10_000 + LEASE_TTL_MS - 1)
                .await
                .expect("still fresh")
        );
        assert!(
            acquire(&mut conn, "owner-b", 10_000 + LEASE_TTL_MS)
                .await
                .expect("takeover")
        );
        assert_eq!(
            current_owner(&mut conn).await.expect("owner"),
            Some("owner-b".to_owned())
        );
    }

    #[tokio::test]
    async fn owner_can_reacquire_and_release() {
        let (_temp_dir, pool) = test_connection().await;
        let mut conn = pool.acquire().await.expect("connection");

        assert!(acquire(&mut conn, "owner-a", 5_000).await.expect("acquire"));
        assert!(
            acquire(&mut conn, "owner-a", 5_100)
                .await
                .expect("own reacquire")
        );

        release(&mut conn, "owner-b")
            .await
            .expect("foreign release");
        assert_eq!(
            current_owner(&mut conn).await.expect("owner"),
            Some("owner-a".to_owned())
        );

        release(&mut conn, "owner-a").await.expect("release");
        assert_eq!(current_owner(&mut conn).await.expect("owner"), None);
        assert!(acquire(&mut conn, "owner-b", 5_200).await.expect("acquire"));
    }

    #[tokio::test]
    async fn now_ms_is_a_current_epoch_value() {
        assert!(now_ms() > 1_700_000_000_000);
    }
}
