//! SQLite connection setup, migrations, backups, and write transactions.

use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    str::FromStr,
    time::Duration,
};

use anyhow::{Context, bail};
use sqlx::{query::query, query_scalar::query_scalar};
use sqlx_sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous,
    SqliteTransaction,
};
use time::OffsetDateTime;

use crate::platform::error::AppError;

/// SQLite connection pool used by backend services.
pub type DatabasePool = sqlx_sqlite::SqlitePool;

/// Future returned by an operation executed inside an immediate write transaction.
pub type WriteTransactionFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, AppError>> + Send + 'a>>;

const MAX_CONNECTIONS: u32 = 5;
const BACKUP_RETENTION: usize = 10;

static MIGRATOR: sqlx::migrate::Migrator = sqlx_macros::migrate!("./migrations");

const SEED_TENANT_SQL: &str = r#"
INSERT OR IGNORE INTO tenant (id, name, created_at)
VALUES ('00000000-0000-0000-0000-000000000001', 'Local', '2026-11-27T00:00:00Z')
"#;

const SEED_STATUSES_SQL: &str = r#"
INSERT OR IGNORE INTO status_def (key, name, color, category, position) VALUES
    ('backlog', '待办池', '#94a3b8', 'unstarted', 1),
    ('todo', '待开始', '#64748b', 'unstarted', 2),
    ('in_progress', '进行中', '#3b82f6', 'started', 3),
    ('in_review', '待验收', '#f59e0b', 'started', 4),
    ('done', '已完成', '#22c55e', 'done', 5),
    ('blocked', '阻塞', '#ef4444', 'started', 6),
    ('cancelled', '已取消', '#6b7280', 'closed', 7)
"#;

/// Opens the configured database, backs it up, applies migrations, and seeds
/// the local tenant and system statuses.
///
/// A backup is created before every migration run. If migration or seeding
/// fails, the pool is closed and the backup is restored before the error is
/// returned.
pub async fn initialize_database(database_url: &str) -> anyhow::Result<DatabasePool> {
    let options = SqliteConnectOptions::from_str(database_url)?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5));

    let database_path = options.get_filename().to_path_buf();
    let in_memory = is_in_memory_database(database_url, &database_path);

    if !in_memory && let Some(parent) = database_parent(&database_path) {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("failed to create database directory {}", parent.display()))?;
    }

    let max_connections = if in_memory { 1 } else { MAX_CONNECTIONS };
    let pool = SqlitePoolOptions::new()
        .max_connections(max_connections)
        .connect_with(options)
        .await
        .context("failed to open SQLite database")?;

    let backup_path = if in_memory {
        None
    } else {
        Some(backup_database(&pool, &database_path).await?)
    };

    let initialization_result: anyhow::Result<()> = async {
        MIGRATOR
            .run(&pool)
            .await
            .context("failed to apply database migrations")?;
        seed_database(&pool).await?;
        Ok(())
    }
    .await;

    if let Err(error) = initialization_result {
        pool.close().await;

        if let Some(backup_path) = &backup_path
            && let Err(restore_error) = restore_database(&database_path, backup_path).await
        {
            return Err(anyhow::anyhow!(
                "database initialization failed: {error:#}; backup restore also failed: {restore_error:#}"
            ));
        }

        return Err(error);
    }

    if let Some(backup_path) = &backup_path {
        prune_backups(backup_path).await;
    }

    Ok(pool)
}

/// Runs a write operation in an explicit `BEGIN IMMEDIATE` transaction.
///
/// The transaction is committed when the operation succeeds and rolled back
/// when it returns an error. Callers should keep the operation short because
/// SQLite permits only one writer at a time.
pub async fn with_write_tx<T, F>(pool: &DatabasePool, operation: F) -> Result<T, AppError>
where
    F: for<'a> FnOnce(&'a mut SqliteTransaction<'static>) -> WriteTransactionFuture<'a, T>,
{
    let mut transaction = pool.begin_with("BEGIN IMMEDIATE").await?;
    let result = operation(&mut transaction).await;

    match result {
        Ok(value) => {
            transaction.commit().await?;
            Ok(value)
        }
        Err(error) => {
            if let Err(rollback_error) = transaction.rollback().await {
                tracing::warn!(%rollback_error, "failed to roll back write transaction");
            }
            Err(error)
        }
    }
}

async fn seed_database(pool: &DatabasePool) -> anyhow::Result<()> {
    with_write_tx(pool, |transaction| {
        Box::pin(async move {
            query(SEED_TENANT_SQL).execute(&mut **transaction).await?;
            query(SEED_STATUSES_SQL).execute(&mut **transaction).await?;
            Ok(())
        })
    })
    .await?;

    Ok(())
}

async fn backup_database(pool: &DatabasePool, database_path: &Path) -> anyhow::Result<PathBuf> {
    let backup_dir = database_parent(database_path)
        .unwrap_or_else(|| Path::new("."))
        .join("backups");
    tokio::fs::create_dir_all(&backup_dir)
        .await
        .with_context(|| format!("failed to create backup directory {}", backup_dir.display()))?;

    let timestamp = OffsetDateTime::now_utc().unix_timestamp_nanos();
    let backup_path = backup_dir.join(format!("task-board-{timestamp}.db"));
    let quoted_path = quote_sqlite_string(&backup_path)?;

    query(&format!("VACUUM INTO {quoted_path}"))
        .execute(pool)
        .await
        .with_context(|| format!("failed to back up database to {}", backup_path.display()))?;

    verify_database_integrity(&backup_path)
        .await
        .with_context(|| {
            format!(
                "backup integrity check failed for {}",
                backup_path.display()
            )
        })?;

    tracing::info!(path = %backup_path.display(), "database backup created");
    Ok(backup_path)
}

async fn verify_database_integrity(database_path: &Path) -> anyhow::Result<()> {
    let options = SqliteConnectOptions::new()
        .filename(database_path)
        .create_if_missing(false)
        .read_only(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;

    let results = query_scalar::<_, String>("PRAGMA integrity_check")
        .fetch_all(&pool)
        .await?;
    pool.close().await;

    if results.len() != 1 || results[0] != "ok" {
        bail!("integrity check returned: {}", results.join("; "));
    }

    Ok(())
}

async fn restore_database(database_path: &Path, backup_path: &Path) -> anyhow::Result<()> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = sidecar_path(database_path, suffix);
        if tokio::fs::try_exists(&sidecar).await? {
            tokio::fs::remove_file(&sidecar)
                .await
                .with_context(|| format!("failed to remove {}", sidecar.display()))?;
        }
    }

    tokio::fs::copy(backup_path, database_path)
        .await
        .with_context(|| {
            format!(
                "failed to restore {} from {}",
                database_path.display(),
                backup_path.display()
            )
        })?;

    tracing::warn!(
        database = %database_path.display(),
        backup = %backup_path.display(),
        "database restored from pre-migration backup"
    );
    Ok(())
}

async fn prune_backups(new_backup_path: &Path) {
    let Some(backup_dir) = new_backup_path.parent() else {
        return;
    };

    let mut entries = match tokio::fs::read_dir(backup_dir).await {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(%error, "failed to inspect database backups");
            return;
        }
    };
    let mut backups = Vec::new();
    loop {
        match entries.next_entry().await {
            Ok(Some(entry)) => {
                let file_name = entry.file_name();
                let file_name = file_name.to_string_lossy();
                if file_name.starts_with("task-board-") && file_name.ends_with(".db") {
                    backups.push(entry.path());
                }
            }
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(%error, "failed to read a database backup entry");
            }
        }
    }

    backups.sort();
    let excess = backups.len().saturating_sub(BACKUP_RETENTION);
    for backup in backups.into_iter().take(excess) {
        if let Err(error) = tokio::fs::remove_file(&backup).await {
            tracing::warn!(path = %backup.display(), %error, "failed to prune database backup");
        }
    }
}

fn database_parent(database_path: &Path) -> Option<&Path> {
    database_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
}

fn is_in_memory_database(database_url: &str, database_path: &Path) -> bool {
    database_path == Path::new(":memory:")
        || database_url.contains(":memory:")
        || database_url.contains("mode=memory")
}

fn sidecar_path(database_path: &Path, suffix: &str) -> PathBuf {
    let mut sidecar = database_path.as_os_str().to_os_string();
    sidecar.push(suffix);
    PathBuf::from(sidecar)
}

fn quote_sqlite_string(path: &Path) -> anyhow::Result<String> {
    let path = path.to_str().with_context(|| {
        format!(
            "database backup path is not valid UTF-8: {}",
            path.display()
        )
    })?;
    Ok(format!("'{}'", path.replace('\'', "''")))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use sqlx_sqlite::SqlitePoolOptions;
    use tempfile::TempDir;

    use super::*;

    async fn create_database() -> (TempDir, PathBuf, DatabasePool) {
        let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
        let database_path = temp_dir.path().join("task-board.db");
        let database_url = format!("sqlite://{}", database_path.display());
        let pool = initialize_database(&database_url)
            .await
            .expect("empty database should initialize");

        (temp_dir, database_path, pool)
    }

    fn backups(database_path: &Path) -> Vec<PathBuf> {
        let mut backups = fs::read_dir(
            database_path
                .parent()
                .expect("database should have a parent")
                .join("backups"),
        )
        .expect("backup directory should exist")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("task-board-") && name.ends_with(".db"))
        })
        .collect::<Vec<_>>();
        backups.sort();
        backups
    }

    #[tokio::test]
    async fn initializes_empty_database_with_required_pragmas_and_schema() {
        let (_temp_dir, _database_path, pool) = create_database().await;

        let journal_mode = query_scalar::<_, String>("PRAGMA journal_mode")
            .fetch_one(&pool)
            .await
            .expect("journal mode should be readable");
        assert_eq!(journal_mode, "wal");

        let foreign_keys = query_scalar::<_, i64>("PRAGMA foreign_keys")
            .fetch_one(&pool)
            .await
            .expect("foreign key setting should be readable");
        assert_eq!(foreign_keys, 1);

        let busy_timeout = query_scalar::<_, i64>("PRAGMA busy_timeout")
            .fetch_one(&pool)
            .await
            .expect("busy timeout should be readable");
        assert_eq!(busy_timeout, 5_000);

        let tables = query_scalar::<_, String>(
            "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .fetch_all(&pool)
        .await
        .expect("schema should be readable");
        for table in [
            "issue",
            "issue_label",
            "issue_number_counter",
            "label",
            "status_def",
            "tenant",
        ] {
            assert!(tables.iter().any(|name| name == table), "missing {table}");
        }

        pool.close().await;
    }

    #[tokio::test]
    async fn repeated_startup_is_idempotent_and_preserves_data_and_backups() {
        let (temp_dir, database_path, pool) = create_database().await;

        query(
            "INSERT INTO tenant (id, name, created_at) VALUES (?1, 'Marker', '2026-11-27T00:00:00Z')",
        )
        .bind("00000000-0000-0000-0000-000000000002")
        .execute(&pool)
        .await
        .expect("marker tenant should be inserted");
        pool.close().await;

        let database_url = format!("sqlite://{}", database_path.display());
        let reopened = initialize_database(&database_url)
            .await
            .expect("existing database should reopen");

        let marker_count =
            query_scalar::<_, i64>("SELECT count(*) FROM tenant WHERE name = 'Marker'")
                .fetch_one(&reopened)
                .await
                .expect("marker tenant should be queryable");
        assert_eq!(marker_count, 1);

        let local_count = query_scalar::<_, i64>(
            "SELECT count(*) FROM tenant WHERE id = '00000000-0000-0000-0000-000000000001'",
        )
        .fetch_one(&reopened)
        .await
        .expect("local tenant should be queryable");
        assert_eq!(local_count, 1);

        let status_count = query_scalar::<_, i64>("SELECT count(*) FROM status_def")
            .fetch_one(&reopened)
            .await
            .expect("status seeds should be queryable");
        assert_eq!(status_count, 7);

        let all_backups = backups(&database_path);
        assert!(all_backups.len() >= 2);

        let latest_backup = all_backups.last().expect("latest backup should exist");
        verify_database_integrity(latest_backup)
            .await
            .expect("latest backup should be valid");

        let backup_options = SqliteConnectOptions::new()
            .filename(latest_backup)
            .read_only(true)
            .create_if_missing(false);
        let backup_pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(backup_options)
            .await
            .expect("latest backup should open");
        let marker_in_backup =
            query_scalar::<_, i64>("SELECT count(*) FROM tenant WHERE name = 'Marker'")
                .fetch_one(&backup_pool)
                .await
                .expect("latest backup should contain pre-migration data");
        assert_eq!(marker_in_backup, 1);
        backup_pool.close().await;
        reopened.close().await;

        drop(temp_dir);
    }

    #[tokio::test]
    async fn write_transaction_rolls_back_on_error() {
        let (_temp_dir, _database_path, pool) = create_database().await;

        let result: Result<(), AppError> = with_write_tx(&pool, |transaction| {
            Box::pin(async move {
                query(
                    "INSERT INTO tenant (id, name, created_at) VALUES (?1, 'Rolled back', '2026-11-27T00:00:00Z')",
                )
                .bind("00000000-0000-0000-0000-000000000099")
                .execute(&mut **transaction)
                .await?;
                Err(AppError::TenantRequired)
            })
        })
        .await;

        assert!(matches!(result, Err(AppError::TenantRequired)));
        let count = query_scalar::<_, i64>(
            "SELECT count(*) FROM tenant WHERE id = '00000000-0000-0000-0000-000000000099'",
        )
        .fetch_one(&pool)
        .await
        .expect("rolled back tenant should be queryable");
        assert_eq!(count, 0);

        pool.close().await;
    }

    #[tokio::test]
    async fn composite_foreign_keys_reject_cross_tenant_links() {
        let (_temp_dir, _database_path, pool) = create_database().await;
        let now = "2026-11-27T00:00:00Z";

        for tenant in [
            "00000000-0000-0000-0000-000000000001",
            "00000000-0000-0000-0000-000000000002",
        ] {
            query("INSERT OR IGNORE INTO tenant (id, name, created_at) VALUES (?1, 'Test', ?2)")
                .bind(tenant)
                .bind(now)
                .execute(&pool)
                .await
                .expect("tenant should be inserted");
        }

        for (id, tenant, number) in [
            ("issue-1", "00000000-0000-0000-0000-000000000001", 1),
            ("issue-2", "00000000-0000-0000-0000-000000000002", 1),
        ] {
            query(
                "INSERT INTO issue (id, tenant_id, number, title, status, position, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'Test issue', 'backlog', 1024, ?4, ?4)",
            )
            .bind(id)
            .bind(tenant)
            .bind(number)
            .bind(now)
            .execute(&pool)
            .await
            .expect("issue should be inserted");
        }

        for (id, tenant) in [
            ("label-1", "00000000-0000-0000-0000-000000000001"),
            ("label-2", "00000000-0000-0000-0000-000000000002"),
        ] {
            query(
                "INSERT INTO label (id, tenant_id, name, color, created_at)
                 VALUES (?1, ?2, ?1, '#123456', ?3)",
            )
            .bind(id)
            .bind(tenant)
            .bind(now)
            .execute(&pool)
            .await
            .expect("label should be inserted");
        }

        let cross_tenant = query(
            "INSERT INTO issue_label (tenant_id, issue_id, label_id)
             VALUES ('00000000-0000-0000-0000-000000000001', 'issue-1', 'label-2')",
        )
        .execute(&pool)
        .await;
        assert!(cross_tenant.is_err());

        query(
            "INSERT INTO issue_label (tenant_id, issue_id, label_id)
             VALUES ('00000000-0000-0000-0000-000000000001', 'issue-1', 'label-1')",
        )
        .execute(&pool)
        .await
        .expect("same-tenant label link should be accepted");

        pool.close().await;
    }
}
