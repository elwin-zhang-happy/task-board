//! SQLite connection setup, migrations, backups, and write transactions.

use std::{
    collections::HashSet,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    str::FromStr,
    time::Duration,
};

use anyhow::{Context, bail};
use sqlx::{
    connection::Connection,
    migrate::{Migrate, Migrator},
    query::query,
    query_scalar::query_scalar,
};
use sqlx_sqlite::{
    SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePoolOptions,
    SqliteSynchronous, SqliteTransaction,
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

/// Opens the configured database and applies any pending migrations.
///
/// A backup is created only when an existing database has pending migrations.
/// If the migration run fails and a backup was created, the pool is closed and
/// the backup is restored before the error is returned.
pub async fn initialize_database(database_url: &str) -> anyhow::Result<DatabasePool> {
    initialize_database_with_migrator(database_url, &MIGRATOR).await
}

async fn initialize_database_with_migrator(
    database_url: &str,
    migrator: &Migrator,
) -> anyhow::Result<DatabasePool> {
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

    // Must be measured before the connection is opened: create_if_missing(true)
    // turns a missing file into an existing one. If the stat fails, assume the
    // database exists so a pending migration is still backed up.
    let database_existed = if in_memory {
        false
    } else {
        match tokio::fs::try_exists(&database_path).await {
            Ok(exists) => exists,
            Err(error) => {
                tracing::warn!(
                    %error,
                    path = %database_path.display(),
                    "could not inspect database file; assuming it exists so a pending migration is backed up"
                );
                true
            }
        }
    };

    let max_connections = if in_memory { 1 } else { MAX_CONNECTIONS };
    let pool = SqlitePoolOptions::new()
        .max_connections(max_connections)
        .connect_with(options)
        .await
        .context("failed to open SQLite database")?;

    let pending = if in_memory {
        false
    } else {
        match has_pending_migrations(&pool, migrator).await {
            Ok(pending) => pending,
            Err(error) => {
                pool.close().await;
                return Err(error);
            }
        }
    };

    let backup_path = if database_existed && pending {
        Some(backup_database(&pool, &database_path).await?)
    } else {
        None
    };

    let initialization_result = migrator
        .run(&pool)
        .await
        .context("failed to apply database migrations");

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

async fn has_pending_migrations(pool: &DatabasePool, migrator: &Migrator) -> anyhow::Result<bool> {
    let mut connection = pool.acquire().await?;
    let connection = &mut *connection;
    connection.ensure_migrations_table().await?;
    let applied: HashSet<i64> = connection
        .list_applied_migrations()
        .await?
        .into_iter()
        .map(|migration| migration.version)
        .collect();
    Ok(migrator
        .iter()
        .any(|migration| !applied.contains(&migration.version)))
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

/// Opens a connection for the cross-process board watcher.
///
/// The watcher holds this connection for the lifetime of the process, so it is
/// opened outside the pool and never borrows one of its slots. In-memory
/// databases are not shared with other processes, so they return `None`.
pub(crate) async fn open_monitor_connection(
    database_url: &str,
) -> anyhow::Result<Option<SqliteConnection>> {
    let options = SqliteConnectOptions::from_str(database_url)?
        .create_if_missing(false)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .busy_timeout(Duration::from_secs(5));
    let database_path = options.get_filename().to_path_buf();
    if is_in_memory_database(database_url, &database_path) {
        return Ok(None);
    }

    let connection = SqliteConnection::connect_with(&options).await?;
    Ok(Some(connection))
}

/// Reads the board revision bumped by [`crate::AppState::with_write_tx`].
pub(crate) async fn board_revision(connection: &mut SqliteConnection) -> Result<i64, sqlx::Error> {
    query_scalar::<_, i64>("SELECT revision FROM board_revision WHERE id = 1")
        .fetch_one(&mut *connection)
        .await
}

async fn backup_database(pool: &DatabasePool, database_path: &Path) -> anyhow::Result<PathBuf> {
    let backup_dir = database_parent(database_path)
        .unwrap_or_else(|| Path::new("."))
        .join("backups");
    tokio::fs::create_dir_all(&backup_dir)
        .await
        .with_context(|| format!("failed to create backup directory {}", backup_dir.display()))?;

    let timestamp = OffsetDateTime::now_utc().unix_timestamp_nanos();
    let backup_path = backup_dir.join(format!("lighthouse-task-board-{timestamp}.db"));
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
                if file_name.starts_with("lighthouse-task-board-") && file_name.ends_with(".db") {
                    backups.push(entry.path());
                }
            }
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(%error, "failed to read a database backup entry");
                break;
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
        let database_path = temp_dir.path().join("lighthouse-task-board.db");
        let database_url = format!("sqlite://{}", database_path.display());
        let pool = initialize_database(&database_url)
            .await
            .expect("empty database should initialize");

        (temp_dir, database_path, pool)
    }

    fn backups(database_path: &Path) -> Vec<PathBuf> {
        let backup_dir = database_path
            .parent()
            .expect("database should have a parent")
            .join("backups");
        let entries = match fs::read_dir(&backup_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(error) => {
                panic!(
                    "failed to read backup directory {}: {error}",
                    backup_dir.display()
                )
            }
        };
        let mut backups = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.starts_with("lighthouse-task-board-") && name.ends_with(".db")
                    })
            })
            .collect::<Vec<_>>();
        backups.sort();
        backups
    }

    #[tokio::test]
    async fn initializes_empty_database_with_required_pragmas_and_schema() {
        let (_temp_dir, database_path, pool) = create_database().await;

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
            "project",
            "status_def",
            "tenant",
        ] {
            assert!(tables.iter().any(|name| name == table), "missing {table}");
        }

        assert!(
            backups(&database_path).is_empty(),
            "a brand-new database must not be backed up"
        );

        pool.close().await;
    }

    #[tokio::test]
    async fn repeated_startup_is_idempotent_and_preserves_data_without_backup() {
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

        assert!(
            backups(&database_path).is_empty(),
            "reopening without pending migrations must not create a backup"
        );

        reopened.close().await;

        drop(temp_dir);
    }

    #[tokio::test]
    async fn backs_up_once_before_pending_migrations() {
        let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
        let migrations_dir = temp_dir.path().join("migrations");
        fs::create_dir_all(&migrations_dir).expect("migrations directory should be created");
        fs::write(
            migrations_dir.join("0001_init.sql"),
            "CREATE TABLE widget (id INTEGER PRIMARY KEY, name TEXT NOT NULL);",
        )
        .expect("initial migration should be written");

        let database_path = temp_dir.path().join("lighthouse-task-board.db");
        let database_url = format!("sqlite://{}", database_path.display());

        let initial_migrator = Migrator::new(migrations_dir.clone())
            .await
            .expect("initial migrator should build");
        let pool = initialize_database_with_migrator(&database_url, &initial_migrator)
            .await
            .expect("fresh database should initialize");
        assert!(
            backups(&database_path).is_empty(),
            "first launch must not back up a brand-new database"
        );

        query("INSERT INTO widget (id, name) VALUES (1, 'before migration')")
            .execute(&pool)
            .await
            .expect("marker row should be inserted");
        pool.close().await;

        fs::write(
            migrations_dir.join("0002_add.sql"),
            "ALTER TABLE widget ADD COLUMN note TEXT;",
        )
        .expect("pending migration should be written");
        let updated_migrator = Migrator::new(migrations_dir.clone())
            .await
            .expect("updated migrator should build");

        let reopened = initialize_database_with_migrator(&database_url, &updated_migrator)
            .await
            .expect("database with pending migration should reopen");

        let columns = query_scalar::<_, String>("SELECT name FROM pragma_table_info('widget')")
            .fetch_all(&reopened)
            .await
            .expect("migrated schema should be readable");
        assert!(columns.iter().any(|column| column == "note"));

        let all_backups = backups(&database_path);
        assert_eq!(all_backups.len(), 1, "exactly one backup should exist");
        let backup = &all_backups[0];
        verify_database_integrity(backup)
            .await
            .expect("backup should pass integrity_check");

        let backup_options = SqliteConnectOptions::new()
            .filename(backup)
            .create_if_missing(false)
            .read_only(true);
        let backup_pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(backup_options)
            .await
            .expect("backup should open");
        let marker_count =
            query_scalar::<_, i64>("SELECT count(*) FROM widget WHERE name = 'before migration'")
                .fetch_one(&backup_pool)
                .await
                .expect("backup should contain the pre-migration row");
        assert_eq!(marker_count, 1);
        let backup_columns =
            query_scalar::<_, String>("SELECT name FROM pragma_table_info('widget')")
                .fetch_all(&backup_pool)
                .await
                .expect("backup schema should be readable");
        assert!(
            !backup_columns.iter().any(|column| column == "note"),
            "backup must be taken before the pending migration applies"
        );
        backup_pool.close().await;
        reopened.close().await;

        let reopened_again = initialize_database_with_migrator(&database_url, &updated_migrator)
            .await
            .expect("database without pending migrations should reopen");
        assert_eq!(
            backups(&database_path).len(),
            1,
            "reopening without pending migrations must not create another backup"
        );
        reopened_again.close().await;
    }

    #[tokio::test]
    async fn project_migration_backfills_existing_issues() {
        use crate::platform::tenant::LOCAL_TENANT_ID;

        let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
        let migrations_dir = temp_dir.path().join("migrations");
        fs::create_dir_all(&migrations_dir).expect("migrations directory should be created");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        for entry in fs::read_dir(&source).expect("bundled migrations should be readable") {
            let entry = entry.expect("migration entry should be readable");
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("0010") {
                continue;
            }
            fs::copy(entry.path(), migrations_dir.join(&name))
                .expect("prior migration should be copied");
        }

        let database_path = temp_dir.path().join("lighthouse-task-board.db");
        let database_url = format!("sqlite://{}", database_path.display());
        let before = Migrator::new(migrations_dir.clone())
            .await
            .expect("pre-project migrator should build");
        let pool = initialize_database_with_migrator(&database_url, &before)
            .await
            .expect("pre-project database should initialize");

        query(
            "INSERT INTO issue (id, tenant_id, number, title, status, position, created_at, updated_at)
             VALUES ('legacy', ?1, 1, 'Legacy card', 'backlog', 1024, ?2, ?2)",
        )
        .bind(LOCAL_TENANT_ID.to_string())
        .bind("2026-12-01T00:00:00Z")
        .execute(&pool)
        .await
        .expect("pre-project schema accepts an issue without project_id");
        pool.close().await;

        fs::copy(
            source.join("0010_project.sql"),
            migrations_dir.join("0010_project.sql"),
        )
        .expect("project migration should be copied");
        let after = Migrator::new(migrations_dir)
            .await
            .expect("post-project migrator should build");
        let pool = initialize_database_with_migrator(&database_url, &after)
            .await
            .expect("project migration should apply");

        let project_id: String = query_scalar("SELECT project_id FROM issue WHERE id = 'legacy'")
            .fetch_one(&pool)
            .await
            .expect("legacy issue should keep its project");
        assert_eq!(project_id, format!("default-{LOCAL_TENANT_ID}"));

        let default_count: i64 =
            query_scalar("SELECT COUNT(*) FROM project WHERE tenant_id = ?1 AND is_default = 1")
                .bind(LOCAL_TENANT_ID.to_string())
                .fetch_one(&pool)
                .await
                .expect("default project should be countable");
        assert_eq!(default_count, 1);

        let unassigned = query(
            "INSERT INTO issue (id, tenant_id, number, title, status, position, created_at, updated_at)
             VALUES ('no-project', ?1, 2, 'No project', 'backlog', 2048, ?2, ?2)",
        )
        .bind(LOCAL_TENANT_ID.to_string())
        .bind("2026-12-09T00:00:00Z")
        .execute(&pool)
        .await;
        assert!(
            unassigned.is_err(),
            "the project guard must reject an issue without a project"
        );

        pool.close().await;
    }

    #[tokio::test]
    async fn sync_migration_upgrades_existing_data_without_creating_triggers() {
        use crate::platform::tenant::LOCAL_TENANT_ID;

        let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
        let migrations_dir = temp_dir.path().join("migrations");
        fs::create_dir_all(&migrations_dir).expect("migrations directory should be created");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        for entry in fs::read_dir(&source).expect("bundled migrations should be readable") {
            let entry = entry.expect("migration entry should be readable");
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("0011") {
                continue;
            }
            fs::copy(entry.path(), migrations_dir.join(&name))
                .expect("prior migration should be copied");
        }

        let database_path = temp_dir.path().join("lighthouse-task-board.db");
        let database_url = format!("sqlite://{}", database_path.display());
        let before = Migrator::new(migrations_dir.clone())
            .await
            .expect("pre-sync migrator should build");
        let pool = initialize_database_with_migrator(&database_url, &before)
            .await
            .expect("pre-sync database should initialize");
        query(
            "INSERT INTO issue (id, tenant_id, number, title, status, position, project_id, created_at, updated_at)
             VALUES ('legacy', ?1, 1, 'Legacy card', 'backlog', 1024, ?2, ?3, ?3)",
        )
        .bind(LOCAL_TENANT_ID.to_string())
        .bind(format!("default-{LOCAL_TENANT_ID}"))
        .bind("2026-12-01T00:00:00Z")
        .execute(&pool)
        .await
        .expect("legacy issue should insert");
        pool.close().await;

        fs::copy(
            source.join("0011_sync.sql"),
            migrations_dir.join("0011_sync.sql"),
        )
        .expect("sync migration should be copied");
        let after = Migrator::new(migrations_dir)
            .await
            .expect("post-sync migrator should build");
        let pool = initialize_database_with_migrator(&database_url, &after)
            .await
            .expect("sync migration should apply to existing data");

        let tables = query_scalar::<_, String>(
            "SELECT name FROM sqlite_schema WHERE type = 'table' \
             AND name LIKE 'sync\\_%' ESCAPE '\\' ORDER BY name",
        )
        .fetch_all(&pool)
        .await
        .expect("sync tables should be readable");
        assert_eq!(tables.len(), 8, "tables: {tables:?}");

        let guard: i64 = query_scalar("SELECT applying FROM sync_guard WHERE id = 1")
            .fetch_one(&pool)
            .await
            .expect("guard row should exist");
        assert_eq!(guard, 0);

        let triggers: i64 = query_scalar(
            "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'trigger' \
             AND name LIKE 'sync\\_%' ESCAPE '\\'",
        )
        .fetch_one(&pool)
        .await
        .expect("trigger count should be readable");
        assert_eq!(triggers, 0, "the migration must not install triggers");

        let issues: i64 = query_scalar("SELECT COUNT(*) FROM issue WHERE id = 'legacy'")
            .fetch_one(&pool)
            .await
            .expect("legacy issue should survive");
        assert_eq!(issues, 1);
        pool.close().await;

        assert_eq!(
            backups(&database_path).len(),
            1,
            "the pending migration should be backed up once"
        );
        let reopened = initialize_database_with_migrator(&database_url, &after)
            .await
            .expect("database without pending migrations should reopen");
        assert_eq!(
            backups(&database_path).len(),
            1,
            "reopening must not create another backup"
        );
        reopened.close().await;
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
            query(
                "INSERT OR IGNORE INTO project (id, tenant_id, name, color, is_default, created_at)
                 VALUES (?1, ?2, 'Default', '#64748b', 1, ?3)",
            )
            .bind(format!("default-{tenant}"))
            .bind(tenant)
            .bind(now)
            .execute(&pool)
            .await
            .expect("project should be inserted");
        }

        for (id, tenant, number) in [
            ("issue-1", "00000000-0000-0000-0000-000000000001", 1),
            ("issue-2", "00000000-0000-0000-0000-000000000002", 1),
        ] {
            query(
                "INSERT INTO issue (id, tenant_id, number, title, status, position, project_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'Test issue', 'backlog', 1024, ?4, ?5, ?5)",
            )
            .bind(id)
            .bind(tenant)
            .bind(number)
            .bind(format!("default-{tenant}"))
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

    #[tokio::test]
    async fn parent_triggers_reject_cross_tenant_and_self_parents() {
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
            query(
                "INSERT OR IGNORE INTO project (id, tenant_id, name, color, is_default, created_at)
                 VALUES (?1, ?2, 'Default', '#64748b', 1, ?3)",
            )
            .bind(format!("default-{tenant}"))
            .bind(tenant)
            .bind(now)
            .execute(&pool)
            .await
            .expect("project should be inserted");
        }

        for (id, tenant, number) in [
            ("issue-1", "00000000-0000-0000-0000-000000000001", 1),
            ("issue-2", "00000000-0000-0000-0000-000000000002", 1),
            ("issue-3", "00000000-0000-0000-0000-000000000001", 2),
        ] {
            query(
                "INSERT INTO issue (id, tenant_id, number, title, status, position, project_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'Test issue', 'backlog', 1024, ?4, ?5, ?5)",
            )
            .bind(id)
            .bind(tenant)
            .bind(number)
            .bind(format!("default-{tenant}"))
            .bind(now)
            .execute(&pool)
            .await
            .expect("issue should be inserted");
        }

        let cross_tenant = query("UPDATE issue SET parent_id = 'issue-2' WHERE id = 'issue-1'")
            .execute(&pool)
            .await;
        assert!(cross_tenant.is_err(), "a cross-tenant parent must fail");

        let self_parent = query("UPDATE issue SET parent_id = 'issue-1' WHERE id = 'issue-1'")
            .execute(&pool)
            .await;
        assert!(self_parent.is_err(), "an issue cannot parent itself");

        let inserted_with_foreign_parent = query(
            "INSERT INTO issue (id, tenant_id, number, title, status, position, parent_id, project_id, created_at, updated_at)
             VALUES ('issue-4', '00000000-0000-0000-0000-000000000001', 3, 'Test issue',
                     'backlog', 2048, 'issue-2', 'default-00000000-0000-0000-0000-000000000001', ?1, ?1)",
        )
        .bind(now)
        .execute(&pool)
        .await;
        assert!(
            inserted_with_foreign_parent.is_err(),
            "an insert naming another tenant's issue must fail"
        );

        query("UPDATE issue SET parent_id = 'issue-1' WHERE id = 'issue-3'")
            .execute(&pool)
            .await
            .expect("a same-tenant parent should be accepted");

        pool.close().await;
    }

    #[tokio::test]
    async fn comment_foreign_keys_reject_cross_tenant_issue_and_parent() {
        let (_temp_dir, _database_path, pool) = create_database().await;
        let now = "2026-11-27T00:00:00Z";
        let tenant_one = "00000000-0000-0000-0000-000000000001";
        let tenant_two = "00000000-0000-0000-0000-000000000002";

        for tenant in [tenant_one, tenant_two] {
            query("INSERT OR IGNORE INTO tenant (id, name, created_at) VALUES (?1, 'Test', ?2)")
                .bind(tenant)
                .bind(now)
                .execute(&pool)
                .await
                .expect("tenant should be inserted");
            query(
                "INSERT OR IGNORE INTO project (id, tenant_id, name, color, is_default, created_at)
                 VALUES (?1, ?2, 'Default', '#64748b', 1, ?3)",
            )
            .bind(format!("default-{tenant}"))
            .bind(tenant)
            .bind(now)
            .execute(&pool)
            .await
            .expect("project should be inserted");
        }

        for (id, tenant, number) in [("issue-1", tenant_one, 1), ("issue-2", tenant_two, 1)] {
            query(
                "INSERT INTO issue (id, tenant_id, number, title, status, position, project_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'Test issue', 'backlog', 1024, ?4, ?5, ?5)",
            )
            .bind(id)
            .bind(tenant)
            .bind(number)
            .bind(format!("default-{tenant}"))
            .bind(now)
            .execute(&pool)
            .await
            .expect("issue should be inserted");
        }

        let insert_comment = |id: &'static str,
                              tenant: &'static str,
                              issue: &'static str,
                              parent: Option<&'static str>| {
            let query = query(
                "INSERT INTO issue_comment
                 (id, tenant_id, issue_id, parent_id, author_type, author_name, body, metadata,
                  created_at, updated_at)
                 VALUES (?, ?, ?, ?, 'user', NULL, 'body', NULL, ?, ?)",
            )
            .bind(id)
            .bind(tenant)
            .bind(issue)
            .bind(parent)
            .bind(now)
            .bind(now);
            query.execute(&pool)
        };

        assert!(
            insert_comment("cross-issue", tenant_one, "issue-2", None)
                .await
                .is_err(),
            "a comment cannot point at another tenant's issue"
        );

        insert_comment("root-1", tenant_one, "issue-1", None)
            .await
            .expect("a same-tenant issue should be accepted");
        insert_comment("root-2", tenant_two, "issue-2", None)
            .await
            .expect("a same-tenant issue should be accepted");

        assert!(
            insert_comment("cross-parent", tenant_one, "issue-1", Some("root-2"))
                .await
                .is_err(),
            "a reply cannot point at another tenant's comment"
        );

        insert_comment("reply-1", tenant_one, "issue-1", Some("root-1"))
            .await
            .expect("a same-tenant parent comment should be accepted");

        pool.close().await;
    }
}
