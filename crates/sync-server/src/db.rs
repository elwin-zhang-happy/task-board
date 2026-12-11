//! SQLite connection setup, migrations, backups, and workspace defaults.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, bail};
use sqlx::{
    migrate::{Migrate, Migrator},
    query::query,
    query_scalar::query_scalar,
};
use sqlx_sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::config::DEFAULT_WORKSPACE_NAME;

/// SQLite connection pool used by the synchronization hub.
pub type DatabasePool = sqlx_sqlite::SqlitePool;

/// Database file name inside the data directory.
pub const DATABASE_FILE: &str = "sync-server.db";

const MAX_CONNECTIONS: u32 = 5;
const BACKUP_RETENTION: usize = 10;
const BACKUP_PREFIX: &str = "sync-server-";
const MAX_WORKSPACE_NAME_CHARS: usize = 200;

static MIGRATOR: Migrator = sqlx_macros::migrate!("./migrations");

/// One workspace row. A server relays exactly one workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub protocol: u32,
    pub created_at: String,
}

/// Opens the data directory, runs migrations, and ensures defaults exist.
///
/// This is what `serve` and every admin command use, so a key can be created
/// against a database that has never been served.
///
/// # Errors
///
/// Returns an error when the directory or database cannot be created, a
/// pending migration fails, or the workspace/counter rows cannot be written.
pub async fn initialize_data_dir(data_dir: &Path) -> anyhow::Result<DatabasePool> {
    let pool = initialize_database(data_dir).await?;
    ensure_workspace(&pool, DEFAULT_WORKSPACE_NAME).await?;
    ensure_number_counter(&pool).await?;
    Ok(pool)
}

/// Opens `<data_dir>/sync-server.db`, backing it up before pending migrations.
///
/// # Errors
///
/// Returns an error when the database cannot be opened, backed up, migrated,
/// or restored after a failed migration.
pub async fn initialize_database(data_dir: &Path) -> anyhow::Result<DatabasePool> {
    initialize_database_with_migrator(data_dir, &MIGRATOR).await
}

/// Creates an on-demand `VACUUM INTO` backup and keeps the newest snapshots.
///
/// Used by `sync-server backup` (cron-friendly). Returns the new backup path.
///
/// # Errors
///
/// Returns an error when the database is missing, cannot be opened, the copy
/// fails, or the backup fails its integrity check.
pub async fn backup_now(data_dir: &Path) -> anyhow::Result<PathBuf> {
    let database_path = data_dir.join(DATABASE_FILE);
    if !tokio::fs::try_exists(&database_path).await? {
        bail!(
            "sync database does not exist: {} (run `sync-server init` first)",
            database_path.display()
        );
    }

    let pool = initialize_database(data_dir).await?;
    let result = backup_database(&pool, &database_path).await;
    pool.close().await;
    let backup_path = result?;
    prune_backups(&backup_path).await;
    Ok(backup_path)
}

async fn initialize_database_with_migrator(
    data_dir: &Path,
    migrator: &Migrator,
) -> anyhow::Result<DatabasePool> {
    tokio::fs::create_dir_all(data_dir)
        .await
        .with_context(|| format!("failed to create data directory {}", data_dir.display()))?;

    let database_path = data_dir.join(DATABASE_FILE);
    let database_existed = tokio::fs::try_exists(&database_path).await?;

    let options = SqliteConnectOptions::new()
        .filename(&database_path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5));

    let pool = SqlitePoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        .connect_with(options)
        .await
        .context("failed to open the sync database")?;

    let pending = match has_pending_migrations(&pool, migrator).await {
        Ok(pending) => pending,
        Err(error) => {
            pool.close().await;
            return Err(error);
        }
    };

    let backup_path = if database_existed && pending {
        match backup_database(&pool, &database_path).await {
            Ok(path) => Some(path),
            Err(error) => {
                pool.close().await;
                return Err(error);
            }
        }
    } else {
        None
    };

    if let Err(error) = migrator
        .run(&pool)
        .await
        .context("failed to apply sync database migrations")
    {
        pool.close().await;

        if let Some(backup_path) = &backup_path
            && let Err(restore_error) = restore_database(&database_path, backup_path).await
        {
            return Err(anyhow::anyhow!(
                "migration failed: {error:#}; backup restore also failed: {restore_error:#}"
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

/// Inserts the singleton workspace row when it is missing.
///
/// The insert is a single `INSERT ... SELECT ... WHERE NOT EXISTS` statement,
/// so two processes racing through `init` cannot create two rows. An existing
/// workspace keeps its original id and name.
///
/// # Errors
///
/// Returns an error for an empty or overlong name, or when the row cannot be
/// read or written.
pub async fn ensure_workspace(pool: &DatabasePool, name: &str) -> anyhow::Result<Workspace> {
    let name = normalize_workspace_name(name)?;

    if let Some(workspace) = load_workspace(pool).await? {
        return Ok(workspace);
    }

    let id = Uuid::now_v7().to_string();
    let created_at = now_rfc3339();
    query(
        "INSERT INTO workspace (id, name, protocol, created_at)
         SELECT ?, ?, ?, ?
         WHERE NOT EXISTS (SELECT 1 FROM workspace)",
    )
    .bind(&id)
    .bind(&name)
    .bind(i64::from(
        lighthouse_task_board_sync_core::protocol::PROTOCOL_VERSION,
    ))
    .bind(&created_at)
    .execute(pool)
    .await?;

    load_workspace(pool)
        .await?
        .context("workspace row vanished after creation")
}

/// Reads the workspace row, if one exists.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn load_workspace(pool: &DatabasePool) -> anyhow::Result<Option<Workspace>> {
    let row = sqlx::query_as::query_as::<_, (String, String, i64, String)>(
        "SELECT id, name, protocol, created_at FROM workspace ORDER BY created_at LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|(id, name, protocol, created_at)| Workspace {
        id,
        name,
        protocol: u32::try_from(protocol).unwrap_or(0),
        created_at,
    }))
}

/// Ensures the singleton number counter starts at 1.
///
/// # Errors
///
/// Returns an error when the row cannot be written.
pub async fn ensure_number_counter(pool: &DatabasePool) -> anyhow::Result<()> {
    query("INSERT INTO number_counter (id, next_number) VALUES (1, 1) ON CONFLICT (id) DO NOTHING")
        .execute(pool)
        .await?;
    Ok(())
}

fn normalize_workspace_name(name: &str) -> anyhow::Result<String> {
    let name = name.trim();
    let length = name.chars().count();
    if length == 0 || length > MAX_WORKSPACE_NAME_CHARS {
        bail!("workspace name must be 1-{MAX_WORKSPACE_NAME_CHARS} characters");
    }
    Ok(name.to_owned())
}

pub(crate) fn now_rfc3339() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default()
}

async fn backup_database(pool: &DatabasePool, database_path: &Path) -> anyhow::Result<PathBuf> {
    let backup_dir = database_parent(database_path)
        .unwrap_or_else(|| Path::new("."))
        .join("backups");
    tokio::fs::create_dir_all(&backup_dir)
        .await
        .with_context(|| format!("failed to create backup directory {}", backup_dir.display()))?;

    let timestamp = OffsetDateTime::now_utc().unix_timestamp_nanos();
    let backup_path = backup_dir.join(format!("{BACKUP_PREFIX}{timestamp}.db"));
    let quoted_path = quote_sqlite_string(&backup_path)?;

    query(&format!("VACUUM INTO {quoted_path}"))
        .execute(pool)
        .await
        .with_context(|| format!("failed to back up database to {}", backup_path.display()))?;

    verify_database_integrity(&backup_path)
        .await
        .with_context(|| format!("integrity check failed for {}", backup_path.display()))?;

    tracing::info!(path = %backup_path.display(), "sync database backup created");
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
        "sync database restored from pre-migration backup"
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
            tracing::warn!(%error, "failed to inspect sync database backups");
            return;
        }
    };
    let mut backups = Vec::new();
    loop {
        match entries.next_entry().await {
            Ok(Some(entry)) => {
                let file_name = entry.file_name();
                let file_name = file_name.to_string_lossy();
                if file_name.starts_with(BACKUP_PREFIX) && file_name.ends_with(".db") {
                    backups.push(entry.path());
                }
            }
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(%error, "failed to read a sync database backup entry");
                break;
            }
        }
    }

    backups.sort();
    let excess = backups.len().saturating_sub(BACKUP_RETENTION);
    for backup in backups.into_iter().take(excess) {
        if let Err(error) = tokio::fs::remove_file(&backup).await {
            tracing::warn!(path = %backup.display(), %error, "failed to prune sync database backup");
        }
    }
}

fn database_parent(database_path: &Path) -> Option<&Path> {
    database_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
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

    use sqlx::query_scalar::query_scalar;

    use super::*;

    async fn create_database() -> (tempfile::TempDir, DatabasePool) {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let pool = initialize_data_dir(temp_dir.path())
            .await
            .expect("empty data directory should initialize");
        (temp_dir, pool)
    }

    fn backups(database_dir: &Path) -> Vec<PathBuf> {
        backup_files(&database_dir.join("backups"))
    }

    fn backup_files(backup_dir: &Path) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(backup_dir) else {
            return Vec::new();
        };
        let mut backups = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(BACKUP_PREFIX) && name.ends_with(".db"))
            })
            .collect::<Vec<_>>();
        backups.sort();
        backups
    }

    #[tokio::test]
    async fn initializes_schema_with_wal_foreign_keys_and_defaults() {
        let (temp_dir, pool) = create_database().await;
        assert!(temp_dir.path().join(DATABASE_FILE).is_file());

        let journal_mode = query_scalar::<_, String>("PRAGMA journal_mode")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(journal_mode, "wal");

        let foreign_keys = query_scalar::<_, i64>("PRAGMA foreign_keys")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(foreign_keys, 1);

        for table in [
            "workspace",
            "device",
            "entity",
            "change",
            "number_counter",
            "number_block",
            "issue_number",
            "meta",
        ] {
            let count = query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?",
            )
            .bind(table)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(count, 1, "table {table} should exist");
        }

        let workspace = load_workspace(&pool).await.unwrap().unwrap();
        assert_eq!(workspace.name, DEFAULT_WORKSPACE_NAME);
        assert_eq!(
            workspace.protocol,
            lighthouse_task_board_sync_core::protocol::PROTOCOL_VERSION
        );

        let next_number =
            query_scalar::<_, i64>("SELECT next_number FROM number_counter WHERE id = 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(next_number, 1);
    }

    #[tokio::test]
    async fn repeated_initialization_is_idempotent() {
        let (temp_dir, pool) = create_database().await;
        let first = load_workspace(&pool).await.unwrap().unwrap();
        pool.close().await;

        let pool = initialize_data_dir(temp_dir.path()).await.unwrap();
        let second = load_workspace(&pool).await.unwrap().unwrap();
        assert_eq!(first, second);
        assert!(backups(temp_dir.path()).is_empty());
    }

    #[test]
    fn workspace_name_is_trimmed_and_validated() {
        assert_eq!(
            normalize_workspace_name("  My Board  ").unwrap(),
            "My Board"
        );
        assert!(normalize_workspace_name("   ").is_err());
        assert!(normalize_workspace_name(&"x".repeat(201)).is_err());
    }

    #[tokio::test]
    async fn ensure_workspace_keeps_the_existing_name() {
        let (temp_dir, pool) = create_database().await;
        let original = load_workspace(&pool).await.unwrap().unwrap();
        let again = ensure_workspace(&pool, "Another name").await.unwrap();
        assert_eq!(again, original);
        pool.close().await;

        // A fresh directory honors the requested name.
        let other = tempfile::tempdir().unwrap();
        let pool = initialize_database(other.path()).await.unwrap();
        let workspace = ensure_workspace(&pool, "Another name").await.unwrap();
        assert_eq!(workspace.name, "Another name");
        drop(temp_dir);
    }

    async fn migration_dir(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, sql) in files {
            fs::write(dir.path().join(name), sql).unwrap();
        }
        dir
    }

    #[tokio::test]
    async fn pending_migration_backs_up_the_database() {
        let data_dir = tempfile::tempdir().unwrap();
        let first =
            migration_dir(&[("0001_one.sql", "CREATE TABLE one (id INTEGER PRIMARY KEY);")]).await;
        let migrator = Migrator::new(first.path()).await.unwrap();
        let pool = initialize_database_with_migrator(data_dir.path(), &migrator)
            .await
            .unwrap();
        pool.close().await;

        let second = migration_dir(&[
            ("0001_one.sql", "CREATE TABLE one (id INTEGER PRIMARY KEY);"),
            ("0002_two.sql", "CREATE TABLE two (id INTEGER PRIMARY KEY);"),
        ])
        .await;
        let migrator = Migrator::new(second.path()).await.unwrap();
        let pool = initialize_database_with_migrator(data_dir.path(), &migrator)
            .await
            .unwrap();

        let table_exists = query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'two'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(table_exists, 1);

        let backups = backups(data_dir.path());
        assert_eq!(backups.len(), 1, "one backup should be created");
        verify_database_integrity(&backups[0]).await.unwrap();
    }

    #[tokio::test]
    async fn failed_migration_restores_the_pre_migration_database() {
        let data_dir = tempfile::tempdir().unwrap();
        let first =
            migration_dir(&[("0001_one.sql", "CREATE TABLE one (id INTEGER PRIMARY KEY);")]).await;
        let migrator = Migrator::new(first.path()).await.unwrap();
        let pool = initialize_database_with_migrator(data_dir.path(), &migrator)
            .await
            .unwrap();
        pool.close().await;

        let broken = migration_dir(&[
            ("0001_one.sql", "CREATE TABLE one (id INTEGER PRIMARY KEY);"),
            ("0002_bad.sql", "CREATE TABLE two (;"),
        ])
        .await;
        let migrator = Migrator::new(broken.path()).await.unwrap();
        assert!(
            initialize_database_with_migrator(data_dir.path(), &migrator)
                .await
                .is_err()
        );

        let pool = sqlx_sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(data_dir.path().join(DATABASE_FILE))
                    .create_if_missing(false),
            )
            .await
            .unwrap();
        let table_exists = query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'two'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(table_exists, 0);
        let one_exists = query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'one'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(one_exists, 1);
        assert_eq!(backups(data_dir.path()).len(), 1);
    }

    #[tokio::test]
    async fn backup_pruning_keeps_the_newest_ten() {
        let temp_dir = tempfile::tempdir().unwrap();
        let backup_dir = temp_dir.path().join("backups");
        fs::create_dir_all(&backup_dir).unwrap();
        for index in 0..12 {
            fs::write(
                backup_dir.join(format!("{BACKUP_PREFIX}{index:03}.db")),
                b"backup",
            )
            .unwrap();
        }

        prune_backups(&backup_dir.join(format!("{BACKUP_PREFIX}999.db"))).await;

        let remaining = backup_files(&backup_dir);
        assert_eq!(remaining.len(), BACKUP_RETENTION);
        assert!(!remaining.iter().any(|path| path.ends_with("000.db")));
        assert!(!remaining.iter().any(|path| path.ends_with("001.db")));
    }

    #[tokio::test]
    async fn on_demand_backup_creates_a_verified_file() {
        let (temp_dir, pool) = create_database().await;
        let path = backup_now(temp_dir.path()).await.expect("backup");
        assert!(path.is_file());
        assert_eq!(backups(temp_dir.path()).len(), 1);
        pool.close().await;
    }
}
