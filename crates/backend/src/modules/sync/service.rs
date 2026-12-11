//! Local sync service: configuration, lease, triggers, and the M4 capture worker.
//!
//! M4 deliberately has no HTTP client. The worker only moves business writes
//! into the outbox; push/pull/apply arrive in M5. A missing or corrupt
//! configuration never fails application startup.

use std::{fmt, path::PathBuf, sync::Arc, time::Duration};

use sqlx::query_scalar::query_scalar;
use tokio::{
    sync::{Mutex, watch},
    task::JoinHandle,
};
use uuid::Uuid;

use crate::{
    modules::sync::{
        capture,
        config::{self, DeviceKey, LoadedConfig},
        dto::{SyncSettings, SyncStatus, UpdateSyncSettings},
        lease, triggers,
    },
    platform::{
        db::{DatabasePool, with_write_tx},
        error::AppError,
    },
};

/// How often the worker polls for dirty rows.
const CAPTURE_INTERVAL: Duration = Duration::from_secs(2);
/// Marks whether the triggers + initial dirty scan were performed.
const TRIGGERS_INSTALLED_KEY: &str = "triggers_installed";
/// Last pull cursor placeholder; M5 updates it.
const LAST_PULL_CURSOR_KEY: &str = "last_pull_cursor";

/// Status machine exposed to the UI (docs/sync.md §8.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncState {
    /// Synchronization is off or not configured.
    Disabled,
    /// Enabled, but another process holds the lease.
    Connecting,
    /// This process owns the lease and captures local writes.
    Idle,
    /// Reserved for M5 while a push/pull round runs.
    Syncing,
    /// Enabled in the file, but the key/URL is missing or corrupt.
    ConfigError,
}

impl SyncState {
    /// Stable wire value.
    pub const fn as_str(self) -> &'static str {
        match self {
            SyncState::Disabled => "disabled",
            SyncState::Connecting => "connecting",
            SyncState::Idle => "idle",
            SyncState::Syncing => "syncing",
            SyncState::ConfigError => "config_error",
        }
    }
}

#[derive(Debug, Clone, Default)]
struct RuntimeConfig {
    stored_enabled: bool,
    server_url: String,
    device_name: String,
    key_prefix: Option<String>,
    device_id: Option<Uuid>,
    usable: bool,
    config_error: Option<String>,
}

impl RuntimeConfig {
    /// Effective switch: the user enabled it and the files are complete.
    fn enabled(&self) -> bool {
        self.stored_enabled && self.usable
    }
}

#[derive(Debug)]
struct Runtime {
    config: RuntimeConfig,
    owner: bool,
    state: SyncState,
    last_error: Option<String>,
    last_renew_ms: u64,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            config: RuntimeConfig::default(),
            owner: false,
            state: SyncState::Disabled,
            last_error: None,
            last_renew_ms: 0,
        }
    }
}

struct Worker {
    stop: watch::Sender<bool>,
    handle: JoinHandle<()>,
}

/// Owns sync configuration for one process and runs the capture worker.
pub struct SyncService {
    pool: DatabasePool,
    write_lock: Arc<Mutex<()>>,
    data_dir: PathBuf,
    instance_id: Uuid,
    runtime: Mutex<Runtime>,
    settings_lock: Mutex<()>,
    worker: Mutex<Option<Worker>>,
}

impl SyncService {
    /// Creates a disabled service. Call [`Self::prepare`] after the database is
    /// ready to read the configuration files.
    pub fn new(pool: DatabasePool, write_lock: Arc<Mutex<()>>, data_dir: PathBuf) -> Self {
        Self {
            pool,
            write_lock,
            data_dir,
            instance_id: Uuid::now_v7(),
            runtime: Mutex::new(Runtime::default()),
            settings_lock: Mutex::new(()),
            worker: Mutex::new(None),
        }
    }

    /// Loads the configuration and, when enabled, acquires the lease and
    /// installs triggers. Performs no network I/O.
    ///
    /// Configuration problems are reflected in the status and never returned
    /// as startup failures.
    pub async fn prepare(&self) -> Result<(), AppError> {
        let loaded = config::load(&self.data_dir);
        let runtime_config = runtime_config_from(&loaded);
        let enabled = runtime_config.enabled();

        {
            let mut runtime = self.runtime.lock().await;
            runtime.config = runtime_config;
        }

        if enabled {
            match self.ensure_owner().await {
                Ok(true) => {
                    self.set_runtime(|runtime| {
                        runtime.owner = true;
                        runtime.state = SyncState::Idle;
                        runtime.last_renew_ms = lease::now_ms();
                        runtime.last_error = None;
                    })
                    .await;
                }
                Ok(false) => {
                    self.set_runtime(|runtime| {
                        runtime.owner = false;
                        runtime.state = SyncState::Connecting;
                    })
                    .await;
                }
                Err(error) => {
                    tracing::warn!(%error, "failed to acquire the sync lease during startup");
                    self.set_runtime(|runtime| {
                        runtime.owner = false;
                        runtime.state = SyncState::ConfigError;
                        runtime.last_error = Some(error.to_string());
                    })
                    .await;
                }
            }
        } else {
            if let Err(error) = self.disable_if_owned().await {
                tracing::warn!(%error, "failed to clear sync ownership during startup");
            }
            self.set_runtime(|runtime| {
                runtime.owner = false;
                runtime.state = if runtime.config.stored_enabled {
                    SyncState::ConfigError
                } else {
                    SyncState::Disabled
                };
                runtime.last_error = runtime.config.config_error.clone();
            })
            .await;
        }
        Ok(())
    }

    /// Starts the capture worker when synchronization is effectively enabled.
    /// Safe to call repeatedly.
    pub async fn start(self: &Arc<Self>) {
        if !self.is_enabled().await {
            return;
        }
        let mut worker = self.worker.lock().await;
        if worker.is_some() {
            return;
        }
        let (stop, mut stop_rx) = watch::channel(false);
        let service = Arc::clone(self);
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    () = tokio::time::sleep(CAPTURE_INTERVAL) => {
                        service.worker_tick().await;
                    }
                }
            }
        });
        *worker = Some(Worker { stop, handle });
    }

    /// Stops the worker and releases the lease. Triggers stay in place while
    /// sync remains enabled so the next owner does not miss writes.
    pub async fn shutdown(&self) {
        self.stop_worker().await;
        if let Err(error) = self.release_lease().await {
            tracing::warn!(%error, "failed to release the sync lease during shutdown");
        }
        self.set_runtime(|runtime| {
            runtime.owner = false;
            runtime.state = if runtime.config.enabled() {
                SyncState::Connecting
            } else {
                SyncState::Disabled
            };
        })
        .await;
    }

    /// Reads the configuration for the settings UI. Never exposes the key.
    pub async fn settings(&self) -> SyncSettings {
        let runtime = self.runtime.lock().await;
        settings_from(&runtime.config)
    }

    /// Saves settings, then reconfigures ownership and the worker.
    pub async fn apply_settings(
        self: &Arc<Self>,
        input: UpdateSyncSettings,
    ) -> Result<SyncSettings, AppError> {
        let _settings_guard = self.settings_lock.lock().await;
        let loaded = config::load(&self.data_dir);
        let mut stored = loaded.settings.clone();
        let mut key = loaded.key.clone();

        let mut url_changed = false;
        if let Some(raw) = input.server_url.as_deref() {
            let normalized = config::normalize_server_url(raw)
                .map_err(|problem| validation("server_url", url_problem_code(problem)))?;
            url_changed = normalized != stored.server_url;
            stored.server_url = normalized;
        }
        if let Some(raw) = input.device_name.as_deref() {
            stored.device_name = config::normalize_device_name(raw)
                .map_err(|_| validation("device_name", "too_long"))?;
        }

        let supplied_key = input
            .key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty());
        if url_changed && !stored.server_url.is_empty() && supplied_key.is_none() {
            // Prevents a compromised local API from silently pointing existing
            // credentials at another server (docs/sync.md §8.1).
            return Err(validation("server_url", "key_required"));
        }
        if let Some(raw) = supplied_key {
            key = Some(DeviceKey::parse(raw).ok_or_else(|| validation("key", "invalid"))?);
        }
        if let Some(enabled) = input.enabled {
            stored.enabled = enabled;
        }
        if stored.enabled && (stored.server_url.is_empty() || key.is_none()) {
            return Err(validation("enabled", "not_configured"));
        }

        config::save_settings(&self.data_dir, &stored)
            .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
        if supplied_key.is_some() {
            let key = key.as_ref().expect("supplied key was parsed");
            config::save_key(&self.data_dir, key)
                .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
        }

        // Re-read the files so a previously corrupt file no longer taints the
        // runtime snapshot after the user repaired it.
        let saved = config::load(&self.data_dir);
        let runtime_config = runtime_config_from(&saved);
        let enabled = runtime_config.enabled();
        self.set_runtime(move |runtime| {
            runtime.config = runtime_config;
        })
        .await;

        if enabled {
            match self.ensure_owner().await {
                Ok(true) => {
                    self.set_runtime(|runtime| {
                        runtime.owner = true;
                        runtime.state = SyncState::Idle;
                        runtime.last_renew_ms = lease::now_ms();
                        runtime.last_error = None;
                    })
                    .await;
                }
                Ok(false) => {
                    self.set_runtime(|runtime| {
                        runtime.owner = false;
                        runtime.state = SyncState::Connecting;
                    })
                    .await;
                }
                Err(error) => {
                    self.set_runtime(|runtime| {
                        runtime.owner = false;
                        runtime.state = SyncState::ConfigError;
                        runtime.last_error = Some(error.to_string());
                    })
                    .await;
                }
            }
            self.start().await;
        } else {
            self.stop_worker().await;
            if let Err(error) = self.disable_if_owned().await {
                tracing::warn!(%error, "failed to disable sync");
            }
            self.set_runtime(|runtime| {
                runtime.owner = false;
                runtime.state = if runtime.config.stored_enabled {
                    SyncState::ConfigError
                } else {
                    SyncState::Disabled
                };
                runtime.last_error = runtime.config.config_error.clone();
            })
            .await;
        }

        Ok(self.settings().await)
    }

    /// Whether the user switch is on and the configuration is complete.
    pub async fn is_enabled(&self) -> bool {
        self.runtime.lock().await.config.enabled()
    }

    /// Whether this process currently owns the capture lease.
    pub async fn is_owner(&self) -> bool {
        let runtime = self.runtime.lock().await;
        runtime.config.enabled() && runtime.owner
    }

    /// Captures dirty rows inside the application write lock.
    pub async fn capture(&self) -> Result<usize, AppError> {
        let (enabled, owner, device_id) = {
            let runtime = self.runtime.lock().await;
            (
                runtime.config.enabled(),
                runtime.owner,
                runtime.config.device_id,
            )
        };
        let Some(device_id) = device_id else {
            return Ok(0);
        };
        if !enabled || !owner {
            return Ok(0);
        }

        let _guard = self.write_lock.lock().await;
        with_write_tx(&self.pool, move |tx| {
            Box::pin(async move { capture::capture_in_tx(tx, device_id).await })
        })
        .await
    }

    /// Loads counts and runtime state for `GET /api/sync/status`.
    pub async fn status(&self) -> Result<SyncStatus, AppError> {
        let (state, enabled, owner, device_id, last_error) = {
            let runtime = self.runtime.lock().await;
            (
                runtime.state.as_str(),
                runtime.config.stored_enabled,
                runtime.owner,
                runtime.config.device_id.map(|id| id.to_string()),
                runtime.last_error.clone(),
            )
        };

        let mut conn = self.pool.acquire().await?;
        let pending_outbox = query_scalar::<_, i64>("SELECT COUNT(*) FROM sync_outbox")
            .fetch_one(&mut *conn)
            .await?;
        let pending_dirty = query_scalar::<_, i64>("SELECT COUNT(*) FROM sync_dirty")
            .fetch_one(&mut *conn)
            .await?;
        let conflicts = query_scalar::<_, i64>("SELECT COUNT(*) FROM sync_conflict")
            .fetch_one(&mut *conn)
            .await?;
        let number_balance = query_scalar::<_, i64>(
            "SELECT COALESCE(SUM(end_number - next_number + 1), 0) \
             FROM sync_number_block WHERE next_number <= end_number",
        )
        .fetch_one(&mut *conn)
        .await?;
        let cursor = capture::read_meta(&mut conn, LAST_PULL_CURSOR_KEY)
            .await?
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        let last_capture_at = capture::read_meta(&mut conn, capture::LAST_CAPTURE_KEY).await?;

        Ok(SyncStatus {
            state: state.to_owned(),
            enabled,
            lease_owner: owner,
            device_id,
            pending_outbox,
            pending_dirty,
            conflicts,
            cursor,
            number_balance,
            last_capture_at,
            last_error,
        })
    }

    async fn worker_tick(&self) {
        let (enabled, owner) = {
            let runtime = self.runtime.lock().await;
            (runtime.config.enabled(), runtime.owner)
        };
        if !enabled {
            return;
        }

        if !owner {
            match self.ensure_owner().await {
                Ok(true) => {
                    self.set_runtime(|runtime| {
                        runtime.owner = true;
                        runtime.state = SyncState::Idle;
                        runtime.last_renew_ms = lease::now_ms();
                    })
                    .await;
                }
                Ok(false) => {
                    self.set_runtime(|runtime| {
                        runtime.state = SyncState::Connecting;
                    })
                    .await;
                    return;
                }
                Err(error) => {
                    self.set_runtime(|runtime| {
                        runtime.owner = false;
                        runtime.state = SyncState::Connecting;
                        runtime.last_error = Some(error.to_string());
                    })
                    .await;
                    return;
                }
            }
        } else {
            let renew_due = {
                let runtime = self.runtime.lock().await;
                lease::now_ms().saturating_sub(runtime.last_renew_ms) >= lease::RENEW_INTERVAL_MS
            };
            if renew_due {
                match self.renew_lease().await {
                    Ok(true) => {
                        self.set_runtime(|runtime| {
                            runtime.last_renew_ms = lease::now_ms();
                        })
                        .await;
                    }
                    Ok(false) | Err(_) => {
                        self.set_runtime(|runtime| {
                            runtime.owner = false;
                            runtime.state = SyncState::Connecting;
                        })
                        .await;
                        return;
                    }
                }
            }
        }

        match self.capture().await {
            Ok(_) => {
                self.set_runtime(|runtime| {
                    runtime.last_error = None;
                })
                .await;
            }
            Err(error) => {
                tracing::warn!(%error, "sync capture failed");
                self.set_runtime(|runtime| {
                    runtime.last_error = Some(error.to_string());
                })
                .await;
            }
        }
    }

    /// Acquires the lease and installs triggers + the one-time initial dirty
    /// scan in a single transaction.
    async fn ensure_owner(&self) -> Result<bool, AppError> {
        let owner = self.instance_id.to_string();
        let now = lease::now_ms();
        let _guard = self.write_lock.lock().await;
        with_write_tx(&self.pool, move |tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let acquired = lease::acquire(conn, &owner, now).await?;
                if acquired {
                    let already_installed =
                        capture::read_meta(&mut *conn, TRIGGERS_INSTALLED_KEY).await?;
                    // IF NOT EXISTS makes this safe when taking over from an
                    // owner that crashed without dropping its triggers.
                    triggers::install(&mut *conn).await?;
                    if already_installed.as_deref() != Some("1") {
                        triggers::mark_all_dirty(&mut *conn, now).await?;
                        capture::write_meta(&mut *conn, TRIGGERS_INSTALLED_KEY, "1").await?;
                    }
                }
                Ok(acquired)
            })
        })
        .await
    }

    async fn renew_lease(&self) -> Result<bool, AppError> {
        let owner = self.instance_id.to_string();
        let now = lease::now_ms();
        let _guard = self.write_lock.lock().await;
        with_write_tx(&self.pool, move |tx| {
            Box::pin(async move { Ok(lease::renew(tx, &owner, now).await?) })
        })
        .await
    }

    async fn release_lease(&self) -> Result<(), AppError> {
        let owner = self.instance_id.to_string();
        let _guard = self.write_lock.lock().await;
        with_write_tx(&self.pool, move |tx| {
            Box::pin(async move { Ok(lease::release(tx, &owner).await?) })
        })
        .await
    }

    /// Drops triggers and releases the lease, but only if this process is
    /// still the owner. A non-owner never touches another process's triggers.
    async fn disable_if_owned(&self) -> Result<(), AppError> {
        let owner = self.instance_id.to_string();
        let _guard = self.write_lock.lock().await;
        with_write_tx(&self.pool, move |tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                if lease::current_owner(&mut *conn).await?.as_deref() != Some(owner.as_str()) {
                    return Ok(());
                }
                triggers::uninstall(&mut *conn).await?;
                capture::write_meta(&mut *conn, TRIGGERS_INSTALLED_KEY, "0").await?;
                lease::release(&mut *conn, &owner).await?;
                Ok(())
            })
        })
        .await
    }

    async fn stop_worker(&self) {
        let worker = self.worker.lock().await.take();
        if let Some(worker) = worker {
            let _ = worker.stop.send(true);
            if tokio::time::timeout(Duration::from_secs(3), worker.handle)
                .await
                .is_err()
            {
                tracing::warn!("sync worker did not stop within 3 seconds");
            }
        }
    }

    async fn set_runtime(&self, update: impl FnOnce(&mut Runtime)) {
        let mut runtime = self.runtime.lock().await;
        update(&mut runtime);
    }
}

impl fmt::Debug for SyncService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SyncService")
            .field("instance_id", &self.instance_id)
            .field("data_dir", &self.data_dir)
            .finish_non_exhaustive()
    }
}

fn runtime_config_from(loaded: &LoadedConfig) -> RuntimeConfig {
    let usable = loaded.is_usable();
    let config_error = loaded.error.clone().or_else(|| {
        if loaded.settings.enabled && !usable {
            Some("sync configuration is incomplete".to_owned())
        } else {
            None
        }
    });
    RuntimeConfig {
        stored_enabled: loaded.settings.enabled,
        server_url: loaded.settings.server_url.clone(),
        device_name: loaded.settings.device_name.clone(),
        key_prefix: loaded.key.as_ref().map(DeviceKey::prefix),
        device_id: loaded.key.as_ref().map(DeviceKey::device_id),
        usable,
        config_error,
    }
}

fn settings_from(config: &RuntimeConfig) -> SyncSettings {
    SyncSettings {
        enabled: config.stored_enabled,
        server_url: config.server_url.clone(),
        device_name: config.device_name.clone(),
        key_prefix: config.key_prefix.clone(),
        device_id: config.device_id.map(|id| id.to_string()),
        configured: config.usable,
    }
}

fn validation(field: &str, code: &str) -> AppError {
    AppError::Validation {
        fields: std::collections::BTreeMap::from([(field.to_owned(), code.to_owned())]),
    }
}

fn url_problem_code(problem: config::UrlProblem) -> &'static str {
    match problem {
        config::UrlProblem::Empty => "required",
        config::UrlProblem::Scheme | config::UrlProblem::Format => "invalid",
    }
}

#[cfg(test)]
mod tests {
    use sqlx::{query::query, query_scalar::query_scalar};

    use super::*;
    use crate::{
        modules::sync::config::StoredSettings,
        platform::{db::initialize_database, tenant::LOCAL_TENANT_ID},
    };

    fn valid_key() -> (String, Uuid) {
        let device_id = Uuid::now_v7();
        (format!("lstb_{device_id}_{}", "ab".repeat(32)), device_id)
    }

    async fn service(
        data_dir: &std::path::Path,
        database_url: &str,
    ) -> (DatabasePool, Arc<SyncService>) {
        let pool = initialize_database(database_url)
            .await
            .expect("database should initialize");
        let service = Arc::new(SyncService::new(
            pool.clone(),
            Arc::new(Mutex::new(())),
            data_dir.to_path_buf(),
        ));
        (pool, service)
    }

    fn write_enabled_config(data_dir: &std::path::Path) -> Uuid {
        let (key_text, device_id) = valid_key();
        config::save_settings(
            data_dir,
            &StoredSettings {
                enabled: true,
                server_url: "https://sync.example.com".to_owned(),
                device_name: "Test".to_owned(),
            },
        )
        .expect("settings");
        config::save_key(
            data_dir,
            &DeviceKey::parse(&key_text).expect("key should parse"),
        )
        .expect("key");
        device_id
    }

    async fn trigger_count(pool: &DatabasePool) -> i64 {
        query_scalar(
            "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'trigger' AND name LIKE 'sync\\_%' ESCAPE '\\'",
        )
        .fetch_one(pool)
        .await
        .expect("trigger count")
    }

    #[tokio::test]
    async fn disabled_by_default_and_installs_nothing() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let database_url = format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let (pool, service) = service(temp_dir.path(), &database_url).await;

        service.prepare().await.expect("prepare");
        let settings = service.settings().await;
        assert!(!settings.enabled);
        assert!(!settings.configured);
        let status = service.status().await.expect("status");
        assert_eq!(status.state, "disabled");
        assert!(!status.lease_owner);
        assert_eq!(trigger_count(&pool).await, 0);

        let runtime = service.runtime.lock().await;
        assert_eq!(runtime.state, SyncState::Disabled);
        drop(runtime);
        let worker = service.worker.lock().await;
        assert!(worker.is_none(), "disabled sync must not start a worker");
    }

    #[tokio::test]
    async fn enabled_config_installs_triggers_and_marks_existing_rows() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let database_url = format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let (pool, service) = service(temp_dir.path(), &database_url).await;
        let device_id = write_enabled_config(temp_dir.path());

        service.prepare().await.expect("prepare");
        let settings = service.settings().await;
        assert!(settings.enabled);
        assert!(settings.configured);
        assert_eq!(settings.device_id, Some(device_id.to_string()));
        assert!(settings.key_prefix.is_some());
        assert!(service.is_owner().await);
        let status = service.status().await.expect("status");
        assert_eq!(status.state, "idle");
        assert!(status.lease_owner);
        assert_eq!(status.pending_dirty, 1, "seeded default project");
        assert_eq!(trigger_count(&pool).await, 14);

        // Taking the same lease again must not re-scan the whole database.
        query("DELETE FROM sync_dirty")
            .execute(&pool)
            .await
            .expect("clear dirty");
        service.prepare().await.expect("prepare again");
        let dirty: i64 = query_scalar("SELECT COUNT(*) FROM sync_dirty")
            .fetch_one(&pool)
            .await
            .expect("dirty");
        assert_eq!(dirty, 0, "initial scan runs only once");

        service.shutdown().await;
        let owner: Option<String> = query_scalar("SELECT owner FROM sync_lease WHERE id = 1")
            .fetch_optional(&pool)
            .await
            .expect("lease");
        assert_eq!(owner, None);
        assert_eq!(
            trigger_count(&pool).await,
            14,
            "triggers stay while sync remains enabled"
        );
    }

    #[tokio::test]
    async fn disabling_removes_triggers_and_releases_the_lease() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let database_url = format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let (pool, service) = service(temp_dir.path(), &database_url).await;
        write_enabled_config(temp_dir.path());
        service.prepare().await.expect("prepare");
        assert_eq!(trigger_count(&pool).await, 14);

        service
            .apply_settings(UpdateSyncSettings {
                enabled: Some(false),
                ..UpdateSyncSettings::default()
            })
            .await
            .expect("disable");

        let settings = service.settings().await;
        assert!(!settings.enabled);
        assert!(!service.is_enabled().await);
        assert_eq!(trigger_count(&pool).await, 0);
        let owner: Option<String> = query_scalar("SELECT owner FROM sync_lease WHERE id = 1")
            .fetch_optional(&pool)
            .await
            .expect("lease");
        assert_eq!(owner, None);
        let status = service.status().await.expect("status");
        assert_eq!(status.state, "disabled");
    }

    #[tokio::test]
    async fn only_one_service_owns_the_shared_database() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let database_url = format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let (pool, first) = service(temp_dir.path(), &database_url).await;
        let second = Arc::new(SyncService::new(
            pool.clone(),
            Arc::new(Mutex::new(())),
            temp_dir.path().to_path_buf(),
        ));
        write_enabled_config(temp_dir.path());

        first.prepare().await.expect("first prepare");
        second.prepare().await.expect("second prepare");
        assert!(first.is_owner().await);
        assert!(!second.is_owner().await);
        let second_status = second.status().await.expect("status");
        assert_eq!(second_status.state, "connecting");

        first.shutdown().await;
        second.prepare().await.expect("second retry");
        assert!(second.is_owner().await);
        assert_eq!(trigger_count(&pool).await, 14);
    }

    #[tokio::test]
    async fn capture_moves_trigger_writes_into_the_outbox() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let database_url = format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let (pool, service) = service(temp_dir.path(), &database_url).await;
        write_enabled_config(temp_dir.path());
        service.prepare().await.expect("prepare");
        query("DELETE FROM sync_dirty")
            .execute(&pool)
            .await
            .expect("clear initial dirty");

        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
             VALUES ('label-1', ?, 'bug', '#123456', '2026-12-01T00:00:00Z')",
        )
        .bind(LOCAL_TENANT_ID.to_string())
        .execute(&pool)
        .await
        .expect("label");
        assert_eq!(service.capture().await.expect("capture"), 1);
        let outbox: i64 = query_scalar("SELECT COUNT(*) FROM sync_outbox")
            .fetch_one(&pool)
            .await
            .expect("outbox");
        assert_eq!(outbox, 1);
        let dirty: i64 = query_scalar("SELECT COUNT(*) FROM sync_dirty")
            .fetch_one(&pool)
            .await
            .expect("dirty");
        assert_eq!(dirty, 0);
        let mut conn = pool.acquire().await.expect("connection");
        assert!(
            capture::read_meta(&mut conn, capture::LAST_CAPTURE_KEY)
                .await
                .expect("meta")
                .is_some()
        );
    }

    #[tokio::test]
    async fn changing_the_url_requires_a_new_key() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let database_url = format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let (_pool, service) = service(temp_dir.path(), &database_url).await;
        write_enabled_config(temp_dir.path());
        service.prepare().await.expect("prepare");

        let error = service
            .apply_settings(UpdateSyncSettings {
                server_url: Some("https://other.example.com".to_owned()),
                ..UpdateSyncSettings::default()
            })
            .await
            .expect_err("changing the URL must require the key");
        match error {
            AppError::Validation { fields } => {
                assert_eq!(
                    fields.get("server_url").map(String::as_str),
                    Some("key_required")
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }

        // Supplying a key allows the change.
        let (key_text, _) = valid_key();
        service
            .apply_settings(UpdateSyncSettings {
                server_url: Some("https://other.example.com".to_owned()),
                key: Some(key_text),
                ..UpdateSyncSettings::default()
            })
            .await
            .expect("url change with key");

        // Only the device name does not need a key.
        service
            .apply_settings(UpdateSyncSettings {
                device_name: Some("Renamed".to_owned()),
                ..UpdateSyncSettings::default()
            })
            .await
            .expect("rename");
    }

    #[tokio::test]
    async fn enabling_without_configuration_is_rejected() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let database_url = format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let (_pool, service) = service(temp_dir.path(), &database_url).await;
        service.prepare().await.expect("prepare");

        let error = service
            .apply_settings(UpdateSyncSettings {
                enabled: Some(true),
                ..UpdateSyncSettings::default()
            })
            .await
            .expect_err("missing configuration");
        assert!(matches!(error, AppError::Validation { .. }));
    }

    #[tokio::test]
    async fn corrupt_configuration_degrades_to_disabled() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        std::fs::write(temp_dir.path().join(config::SETTINGS_FILE), "{not json")
            .expect("corrupt settings");
        let database_url = format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let (pool, service) = service(temp_dir.path(), &database_url).await;

        service.prepare().await.expect("prepare");
        assert!(!service.is_enabled().await);
        assert_eq!(trigger_count(&pool).await, 0);
        let status = service.status().await.expect("status");
        assert_eq!(status.state, "disabled");
    }
}
