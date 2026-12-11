//! Small key/value metadata table and its documented keys.

use sqlx::query::query;

use sqlx_sqlite::SqliteConnection;

/// Highest sequence number already pruned from the change log.
pub const PRUNED_THROUGH: &str = "pruned_through";
/// Set when a workspace received its first bootstrap or push.
pub const INITIALIZED_AT: &str = "initialized_at";
/// Change-log retention in days.
pub const RETENTION_DAYS: &str = "retention_days";
/// Retention default from docs/sync.md §7.6.
pub const DEFAULT_RETENTION_DAYS: i64 = 30;

/// Reads one metadata value.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn get(
    connection: &mut SqliteConnection,
    key: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::query_scalar("SELECT value FROM meta WHERE key = ?")
        .bind(key)
        .fetch_optional(&mut *connection)
        .await
}

/// Inserts or replaces one metadata value.
///
/// # Errors
///
/// Returns an error when the database cannot be written.
pub async fn set(
    connection: &mut SqliteConnection,
    key: &str,
    value: &str,
) -> Result<(), sqlx::Error> {
    query(
        "INSERT INTO meta (key, value) VALUES (?, ?)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
    )
    .bind(key)
    .bind(value)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

/// Reads a metadata value as an unsigned integer.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn get_u64(
    connection: &mut SqliteConnection,
    key: &str,
) -> Result<Option<u64>, sqlx::Error> {
    Ok(get(connection, key)
        .await?
        .and_then(|value| value.parse().ok()))
}

/// Reads `pruned_through`, defaulting to 0.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn pruned_through(connection: &mut SqliteConnection) -> Result<u64, sqlx::Error> {
    get_u64(connection, PRUNED_THROUGH)
        .await
        .map(Option::unwrap_or_default)
}

/// Writes `pruned_through` as a decimal string.
///
/// # Errors
///
/// Returns an error when the database cannot be written.
pub async fn set_pruned_through(
    connection: &mut SqliteConnection,
    through: u64,
) -> Result<(), sqlx::Error> {
    set(connection, PRUNED_THROUGH, &through.to_string()).await
}

/// Reads the configured retention window, falling back to 30 days.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn retention_days(connection: &mut SqliteConnection) -> Result<i64, sqlx::Error> {
    let stored = get(connection, RETENTION_DAYS)
        .await?
        .and_then(|value| value.parse::<i64>().ok());
    Ok(stored
        .filter(|days| *days > 0)
        .unwrap_or(DEFAULT_RETENTION_DAYS))
}

/// True when the workspace has at least one change or an `initialized_at` mark.
///
/// The change count is passed in so `/info` does not query it twice.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn is_initialized(
    connection: &mut SqliteConnection,
    change_count: u64,
) -> Result<bool, sqlx::Error> {
    if change_count > 0 {
        return Ok(true);
    }
    Ok(get(connection, INITIALIZED_AT)
        .await?
        .is_some_and(|value| !value.trim().is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_pool;

    #[tokio::test]
    async fn values_roundtrip_and_defaults_apply() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();

        assert_eq!(get(&mut connection, "missing").await.unwrap(), None);
        assert_eq!(pruned_through(&mut connection).await.unwrap(), 0);
        assert_eq!(
            retention_days(&mut connection).await.unwrap(),
            DEFAULT_RETENTION_DAYS
        );
        assert!(!is_initialized(&mut connection, 0).await.unwrap());

        set(&mut connection, PRUNED_THROUGH, "12").await.unwrap();
        set(&mut connection, RETENTION_DAYS, "7").await.unwrap();
        set(&mut connection, INITIALIZED_AT, "2026-12-11T00:00:00Z")
            .await
            .unwrap();

        assert_eq!(pruned_through(&mut connection).await.unwrap(), 12);
        assert_eq!(retention_days(&mut connection).await.unwrap(), 7);
        assert!(is_initialized(&mut connection, 0).await.unwrap());
        assert!(is_initialized(&mut connection, 3).await.unwrap());

        set(&mut connection, RETENTION_DAYS, "not-a-number")
            .await
            .unwrap();
        assert_eq!(
            retention_days(&mut connection).await.unwrap(),
            DEFAULT_RETENTION_DAYS
        );
    }
}
