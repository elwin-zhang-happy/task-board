//! Local sync service: configuration, lease, numbers, worker, and rounds.
//!
//! One process owns the lease at a time. A round captures local writes, pushes
//! the outbox, pulls and applies pages, acknowledges the cursor, and then
//! sleeps for three seconds (or an exponential backoff after a network error).
//! All network calls happen outside the application write lock.

use std::{
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use sqlx::{query::query, query_scalar::query_scalar};
use tokio::{
    sync::{Mutex, Notify, watch},
    task::JoinHandle,
};
use uuid::Uuid;

use crate::{
    modules::{
        runs::EventBus,
        sync::{
            apply::{Applier, ApplyError},
            bootstrap,
            capture::{
                self, CLOCK_OFFSET_KEY, LAST_HLC_KEY, LAST_PULL_CURSOR_KEY, LAST_SYNC_AT_KEY,
            },
            client::{SyncClient, SyncClientError},
            config::{self, DeviceKey, LoadedConfig, StoredSettings},
            dto::{SyncSettings, SyncStatus, UpdateSyncSettings},
            lease, numbers,
            push::{PushError, Pusher},
            restore, triggers,
        },
    },
    platform::{
        clock::now_rfc3339,
        db::{DatabasePool, with_write_tx},
        error::AppError,
        tenant::LOCAL_TENANT_ID,
    },
};

/// Idle polling interval (docs/sync.md §5.3).
pub const WORKER_INTERVAL: Duration = Duration::from_secs(3);
/// Idle interval while the SSE stream is connected; notifications wake the
/// worker immediately and this is only a missed-event safety net.
pub const SSE_IDLE_INTERVAL: Duration = Duration::from_secs(30);
/// Longest delay between SSE reconnect attempts.
pub const SSE_RECONNECT_MAX: Duration = Duration::from_secs(30);
/// Lease renewal cadence, independent of network rounds (docs/sync.md §8.3).
pub const LEASE_RENEW_INTERVAL: Duration = Duration::from_secs(20);
/// First retry delay after a retryable failure.
pub const INITIAL_BACKOFF: Duration = Duration::from_secs(3);
/// Retry ceiling.
pub const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// Pull page size requested from the hub.
pub const PULL_LIMIT: u32 = 500;
/// Maximum pages applied in one round before yielding to the next tick.
const MAX_PULL_PAGES: usize = 20;
/// Marks whether the triggers + initial dirty scan were performed.
const TRIGGERS_INSTALLED_KEY: &str = "triggers_installed";

/// Status machine exposed to the UI (docs/sync.md §8.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncState {
    /// Synchronization is off or not configured.
    Disabled,
    /// Enabled, but another process holds the lease.
    Connecting,
    /// This process owns the lease and is between rounds.
    Idle,
    /// A round is running.
    Syncing,
    /// The hub could not be reached; the outbox is retained.
    Offline,
    /// The key is unknown or revoked.
    AuthFailed,
    /// The hub pruned history past our cursor; restore is required.
    ResetRequired,
    /// The hub workspace is empty and this device holds the seed data.
    NeedsBootstrap,
    /// The hub workspace has data and this device is empty.
    NeedsRestore,
    /// The stored configuration cannot be used.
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
            SyncState::Offline => "offline",
            SyncState::AuthFailed => "auth_failed",
            SyncState::ResetRequired => "reset_required",
            SyncState::NeedsBootstrap => "needs_bootstrap",
            SyncState::NeedsRestore => "needs_restore",
            SyncState::ConfigError => "config_error",
        }
    }
}

/// Hub transport plus the device id embedded in the key.
pub(crate) struct Transport {
    /// HTTP client for this round.
    pub client: SyncClient,
    /// Device id from the key.
    pub device_id: Uuid,
}

#[derive(Debug, Clone, Default)]
struct RuntimeConfig {
    stored_enabled: bool,
    server_url: String,
    device_name: String,
    key: Option<DeviceKey>,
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
    clock_offset_ms: i64,
    backoff_ms: u64,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            config: RuntimeConfig::default(),
            owner: false,
            state: SyncState::Disabled,
            last_error: None,
            last_renew_ms: 0,
            clock_offset_ms: 0,
            backoff_ms: 0,
        }
    }
}

struct Worker {
    stop: watch::Sender<bool>,
    handle: JoinHandle<()>,
}

/// Summary returned by one synchronization round.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RunSummary {
    /// Final state value (`idle`, `offline`, `needs_bootstrap`, ...).
    pub status: String,
    /// Entities captured into the outbox.
    pub captured: usize,
    /// Outbox rows pushed.
    pub pushed: usize,
    /// Changes pulled from the hub.
    pub pulled: usize,
    /// Entities whose business rows changed.
    pub applied: usize,
    /// Human-readable explanation for non-idle states.
    pub message: Option<String>,
}

/// Owns sync configuration for one process and runs the synchronization worker.
pub struct SyncService {
    pool: DatabasePool,
    write_lock: Arc<Mutex<()>>,
    data_dir: PathBuf,
    events: EventBus,
    instance_id: Uuid,
    runtime: Mutex<Runtime>,
    settings_lock: Mutex<()>,
    number_lock: Mutex<()>,
    round_lock: Mutex<()>,
    worker: Mutex<Option<Worker>>,
    sse: Mutex<Option<Worker>>,
    lease_worker: Mutex<Option<Worker>>,
    sse_connected: AtomicBool,
    restoring: AtomicBool,
    wake: Notify,
}

impl SyncService {
    /// Creates a disabled service. Call [`Self::prepare`] after the database is
    /// ready to read the configuration files.
    pub fn new(
        pool: DatabasePool,
        write_lock: Arc<Mutex<()>>,
        data_dir: PathBuf,
        events: EventBus,
    ) -> Self {
        Self {
            pool,
            write_lock,
            data_dir,
            events,
            instance_id: Uuid::now_v7(),
            runtime: Mutex::new(Runtime::default()),
            settings_lock: Mutex::new(()),
            number_lock: Mutex::new(()),
            round_lock: Mutex::new(()),
            worker: Mutex::new(None),
            sse: Mutex::new(None),
            lease_worker: Mutex::new(None),
            sse_connected: AtomicBool::new(false),
            restoring: AtomicBool::new(false),
            wake: Notify::new(),
        }
    }

    /// Whether a snapshot restore is replacing local rows. Local write
    /// endpoints reject writes while this is true, so an edit cannot be
    /// overwritten by a batch that was already in flight.
    pub fn is_restoring(&self) -> bool {
        self.restoring.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn set_restoring(&self, value: bool) {
        self.restoring
            .store(value, std::sync::atomic::Ordering::SeqCst);
    }

    /// Database pool (used by the bootstrap/restore flows).
    pub(crate) fn pool(&self) -> &DatabasePool {
        &self.pool
    }

    /// Application write lock (used by the bootstrap/restore flows).
    pub(crate) fn write_lock(&self) -> &Arc<Mutex<()>> {
        &self.write_lock
    }

    /// Data directory holding the database, keys, and backups.
    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// In-process event bus.
    pub(crate) fn events(&self) -> &EventBus {
        &self.events
    }

    /// Builds the transport from the current runtime configuration.
    pub(crate) async fn transport(&self) -> Result<Transport, AppError> {
        let runtime = self.runtime.lock().await;
        let config = runtime.config.clone();
        if !config.enabled() {
            return Err(AppError::Conflict {
                code: "sync_disabled",
                message: "Synchronization is not enabled or not configured",
            });
        }
        let key = config.key.clone().ok_or_else(|| AppError::Conflict {
            code: "sync_not_configured",
            message: "The sync key is missing",
        })?;
        let client = SyncClient::new(&config.server_url, &key)
            .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
        let device_id = key.device_id();
        Ok(Transport { client, device_id })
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

    /// Starts the synchronization worker, the lease renewal task, and the SSE
    /// listener when sync is effectively enabled. Safe to call repeatedly.
    pub async fn start(self: &Arc<Self>) {
        if !self.is_enabled().await {
            return;
        }
        self.start_worker().await;
        self.start_lease_worker().await;
        self.start_sse().await;
    }

    async fn start_worker(self: &Arc<Self>) {
        let mut worker = self.worker.lock().await;
        if worker.is_some() {
            return;
        }
        let (stop, mut stop_rx) = watch::channel(false);
        let service = Arc::clone(self);
        let handle = tokio::spawn(async move {
            loop {
                let delay = service.worker_delay().await;
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    () = tokio::time::sleep(delay) => {}
                    () = service.wake.notified() => {}
                }
                service.worker_tick().await;
            }
        });
        *worker = Some(Worker { stop, handle });
    }

    /// Renews the lease every [`LEASE_RENEW_INTERVAL`] regardless of network
    /// rounds, so an idle owner never loses ownership while a round is not due.
    async fn start_lease_worker(self: &Arc<Self>) {
        let mut guard = self.lease_worker.lock().await;
        if guard.is_some() {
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
                    () = tokio::time::sleep(LEASE_RENEW_INTERVAL) => {}
                }
                service.renew_lease_tick().await;
            }
        });
        *guard = Some(Worker { stop, handle });
    }

    async fn renew_lease_tick(&self) {
        if !self.is_enabled().await {
            return;
        }
        let owner = self.runtime.lock().await.owner;
        if !owner {
            return;
        }
        match self.renew_lease().await {
            Ok(true) => {
                self.set_runtime(|runtime| runtime.last_renew_ms = lease::now_ms())
                    .await;
            }
            Ok(false) | Err(_) => {
                // Another process took over after our lease expired. Stop using
                // the hub until this process reacquires it.
                self.sse_connected.store(false, Ordering::SeqCst);
                self.set_runtime(|runtime| runtime.owner = false).await;
                self.set_state(
                    SyncState::Connecting,
                    Some("the sync lease was lost".to_owned()),
                )
                .await;
            }
        }
    }

    /// Listens for `sync.available` notifications with reconnect and fallback
    /// polling (docs/sync.md §8.3). A broken stream never stops pushes: the
    /// worker keeps polling every [`WORKER_INTERVAL`] while disconnected.
    async fn start_sse(self: &Arc<Self>) {
        let mut guard = self.sse.lock().await;
        if guard.is_some() {
            return;
        }
        let (stop, stop_rx) = watch::channel(false);
        let service = Arc::clone(self);
        let handle = tokio::spawn(async move { service.sse_loop(stop_rx).await });
        *guard = Some(Worker { stop, handle });
    }

    async fn sse_loop(self: Arc<Self>, mut stop_rx: watch::Receiver<bool>) {
        let mut backoff = INITIAL_BACKOFF;
        'outer: loop {
            if *stop_rx.borrow() || !self.is_enabled().await {
                break;
            }
            if !self.is_owner().await {
                // Only the lease owner talks to the hub.
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break 'outer;
                        }
                    }
                    () = tokio::time::sleep(WORKER_INTERVAL) => {}
                }
                continue;
            }

            if let Ok(transport) = self.transport().await {
                match transport.client.events().await {
                    Ok(mut reader) => {
                        self.sse_connected.store(true, Ordering::SeqCst);
                        backoff = INITIAL_BACKOFF;
                        loop {
                            tokio::select! {
                                changed = stop_rx.changed() => {
                                    if changed.is_err() || *stop_rx.borrow() {
                                        break 'outer;
                                    }
                                }
                                next = reader.next_cursor() => match next {
                                    Ok(Some(cursor)) => {
                                        let local = self.read_cursor().await.unwrap_or(0);
                                        if cursor > local {
                                            self.wake();
                                        }
                                    }
                                    Ok(None) => break,
                                    Err(error) => {
                                        tracing::debug!(%error, "sync SSE stream ended");
                                        break;
                                    }
                                },
                            }
                        }
                        self.sse_connected.store(false, Ordering::SeqCst);
                    }
                    Err(error) => {
                        tracing::debug!(%error, "sync SSE connection failed");
                    }
                }
            }

            if *stop_rx.borrow() {
                break;
            }
            tokio::select! {
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break 'outer;
                    }
                }
                () = tokio::time::sleep(backoff) => {}
            }
            backoff = (backoff * 2).min(SSE_RECONNECT_MAX);
        }
        self.sse_connected.store(false, Ordering::SeqCst);
    }

    /// Wakes the worker immediately.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Stops the worker, lease renewal, and SSE tasks, then releases the lease.
    /// Triggers stay in place while sync remains enabled so the next owner does
    /// not miss writes.
    pub async fn shutdown(&self) {
        self.stop_background().await;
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
        let old_device_id = loaded.key.as_ref().map(DeviceKey::device_id);
        let old_url = stored.server_url.clone();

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

        // A different workspace or device contract invalidates the cursor and
        // any queued changes tied to the old identity.
        let new_device_id = key.as_ref().map(DeviceKey::device_id);
        let identity_changed =
            old_device_id.is_some() && new_device_id.is_some() && old_device_id != new_device_id;
        let switching_remote = identity_changed || (url_changed && !old_url.is_empty());
        if switching_remote && !input.force.unwrap_or(false) {
            let pending = self.outbox_count().await?;
            if pending > 0 {
                return Err(outbox_not_empty(pending));
            }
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

        // Background tasks may still hold the old URL/key; restart them so the
        // next round and SSE connection use the saved configuration.
        self.stop_background().await;

        if switching_remote {
            self.reset_remote_identity().await?;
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

    /// Stops synchronization, removes the key file, and resets the settings
    /// file. Sync tables stay so re-adding the same device can resume from its
    /// cursor; a non-empty outbox requires `force` (docs/sync.md §8.6).
    pub async fn clear_settings(self: &Arc<Self>, force: bool) -> Result<SyncSettings, AppError> {
        let _settings_guard = self.settings_lock.lock().await;
        if !force {
            let pending = self.outbox_count().await?;
            if pending > 0 {
                return Err(outbox_not_empty(pending));
            }
        }
        self.stop_background().await;
        config::save_settings(&self.data_dir, &StoredSettings::default())
            .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
        config::remove_key(&self.data_dir)
            .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
        if let Err(error) = self.disable_if_owned().await {
            tracing::warn!(%error, "failed to release the lease while clearing sync settings");
        }
        self.set_runtime(|runtime| {
            runtime.config = RuntimeConfig::default();
            runtime.owner = false;
            runtime.last_renew_ms = 0;
            runtime.state = SyncState::Disabled;
            runtime.last_error = None;
        })
        .await;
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

    /// Current state value (for tests and diagnostics).
    pub async fn state(&self) -> SyncState {
        self.runtime.lock().await.state
    }

    /// Captures dirty rows inside the application write lock.
    pub async fn capture(&self) -> Result<usize, AppError> {
        let (enabled, owner, device_id, offset) = {
            let runtime = self.runtime.lock().await;
            (
                runtime.config.enabled(),
                runtime.owner,
                runtime.config.device_id,
                runtime.clock_offset_ms,
            )
        };
        let Some(device_id) = device_id else {
            return Ok(0);
        };
        if !enabled || !owner {
            return Ok(0);
        }
        self.capture_with_offset(device_id, offset).await
    }

    async fn capture_with_offset(
        &self,
        device_id: Uuid,
        offset_ms: i64,
    ) -> Result<usize, AppError> {
        let _guard = self.write_lock.lock().await;
        with_write_tx(&self.pool, move |tx| {
            Box::pin(async move { capture::capture_in_tx_at(tx, device_id, offset_ms).await })
        })
        .await
    }

    /// Reserves a number block when fewer than 20% remain.
    ///
    /// Returns whether card creation should use the server-issued blocks. It
    /// returns `false` when sync is disabled or the hub workspace is still
    /// empty: before bootstrap the local counter must keep numbering so the
    /// existing board does not collide with a block allocated from 1.
    ///
    /// Called before creating a card so the transaction never waits on the
    /// network. A non-owner process only consumes the shared block; when it
    /// cannot reserve and no numbers are left it returns the explicit
    /// `number_block_exhausted` error.
    pub async fn ensure_number_block(&self) -> Result<bool, AppError> {
        if !self.is_enabled().await {
            return Ok(false);
        }
        let _guard = self.number_lock.lock().await;
        let mut conn = self.pool.acquire().await?;
        let balance = numbers::balance(&mut conn).await?;
        if !numbers::needs_reservation(balance) {
            return Ok(balance > 0);
        }
        drop(conn);

        let Ok(transport) = self.transport().await else {
            return if balance > 0 {
                Ok(true)
            } else {
                Err(numbers::exhausted())
            };
        };
        if !self.is_owner().await {
            return if balance > 0 {
                Ok(true)
            } else {
                Err(numbers::exhausted())
            };
        }

        match transport.client.info().await {
            Ok(info) if !info.workspace.initialized => return Ok(false),
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "failed to read sync info before reserving numbers");
                return if balance > 0 {
                    Ok(true)
                } else {
                    Err(numbers::exhausted())
                };
            }
        }

        match transport
            .client
            .reserve(Uuid::now_v7(), numbers::BLOCK_SIZE)
            .await
        {
            Ok(response) => {
                self.store_number_block(&response).await?;
                Ok(true)
            }
            Err(error) => {
                tracing::warn!(%error, "failed to reserve a sync number block");
                if balance > 0 {
                    Ok(true)
                } else {
                    Err(numbers::exhausted())
                }
            }
        }
    }

    /// Forces a reservation for bootstrap/restore when the balance is low.
    pub(crate) async fn reserve_after_restore(&self, client: &SyncClient) -> Result<(), AppError> {
        let _guard = self.number_lock.lock().await;
        let mut conn = self.pool.acquire().await?;
        let balance = numbers::balance(&mut conn).await?;
        drop(conn);
        if !numbers::needs_reservation(balance) {
            return Ok(());
        }
        let response = client
            .reserve(Uuid::now_v7(), numbers::BLOCK_SIZE)
            .await
            .map_err(client_error_to_app)?;
        self.store_number_block(&response).await
    }

    async fn store_number_block(
        &self,
        response: &lighthouse_task_board_sync_core::protocol::ReserveResponse,
    ) -> Result<(), AppError> {
        let start = i64::try_from(response.start).unwrap_or(i64::MAX);
        let end = i64::try_from(response.end).unwrap_or(i64::MAX);
        let reservation_id = response.reservation_id.to_string();
        let now = now_rfc3339()?;
        let _guard = self.write_lock.lock().await;
        with_write_tx(&self.pool, move |tx| {
            Box::pin(
                async move { numbers::insert_block(tx, &reservation_id, start, end, &now).await },
            )
        })
        .await
    }

    /// Runs one synchronization round after the current round finishes.
    pub async fn run_once(&self) -> Result<RunSummary, AppError> {
        let _round = self.round_lock.lock().await;
        self.run_round().await
    }

    async fn run_round(&self) -> Result<RunSummary, AppError> {
        let (enabled, usable, config_error, offset) = {
            let runtime = self.runtime.lock().await;
            (
                runtime.config.enabled(),
                runtime.config.usable,
                runtime.config.config_error.clone(),
                runtime.clock_offset_ms,
            )
        };
        if !enabled {
            self.set_runtime(|runtime| {
                runtime.state = if runtime.config.stored_enabled {
                    SyncState::ConfigError
                } else {
                    SyncState::Disabled
                };
            })
            .await;
            let status = self.state().await.as_str().to_owned();
            return Ok(RunSummary {
                status,
                message: config_error,
                ..RunSummary::default()
            });
        }
        if !usable {
            self.set_state(SyncState::ConfigError, config_error.clone())
                .await;
            return Ok(RunSummary {
                status: SyncState::ConfigError.as_str().to_owned(),
                message: config_error,
                ..RunSummary::default()
            });
        }

        if !self.is_owner().await {
            match self.ensure_owner().await {
                Ok(true) => {
                    self.set_runtime(|runtime| {
                        runtime.owner = true;
                        runtime.last_renew_ms = lease::now_ms();
                    })
                    .await;
                }
                Ok(false) => {
                    self.set_state(SyncState::Connecting, None).await;
                    return Ok(RunSummary {
                        status: SyncState::Connecting.as_str().to_owned(),
                        message: Some("another process owns the sync lease".to_owned()),
                        ..RunSummary::default()
                    });
                }
                Err(error) => {
                    self.set_state(SyncState::ConfigError, Some(error.to_string()))
                        .await;
                    return Ok(RunSummary {
                        status: SyncState::ConfigError.as_str().to_owned(),
                        message: Some(error.to_string()),
                        ..RunSummary::default()
                    });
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
                        self.set_state(SyncState::Connecting, None).await;
                        return Ok(RunSummary {
                            status: SyncState::Connecting.as_str().to_owned(),
                            message: Some("the sync lease was lost".to_owned()),
                            ..RunSummary::default()
                        });
                    }
                }
            }
        }

        let transport = match self.transport().await {
            Ok(transport) => transport,
            Err(error) => {
                self.set_state(SyncState::ConfigError, Some(error.to_string()))
                    .await;
                return Ok(RunSummary {
                    status: SyncState::ConfigError.as_str().to_owned(),
                    message: Some(error.to_string()),
                    ..RunSummary::default()
                });
            }
        };

        self.set_state(SyncState::Syncing, None).await;

        // Classify before capture: the initial dirty scan would otherwise make
        // an empty device look non-pristine.
        let cursor = self.read_cursor().await?;
        let local_data = self.local_board_has_data().await?;
        let pristine = self.local_device_is_pristine().await?;

        // Capture before touching the network so an offline hub never loses
        // local edits; the corrected offset from the previous round is used
        // until `info` refreshes it.
        let captured = match self.capture_with_offset(transport.device_id, offset).await {
            Ok(captured) => captured,
            Err(error) => {
                self.set_state(SyncState::Idle, Some(error.to_string()))
                    .await;
                return Err(error);
            }
        };

        let info = match transport.client.info().await {
            Ok(info) => info,
            Err(error) => {
                return self
                    .finish_client_failure(
                        error,
                        RunSummary {
                            captured,
                            ..RunSummary::default()
                        },
                    )
                    .await;
            }
        };
        let offset_now = server_offset_ms(&info.server_time);
        if offset_now != offset {
            let _ = self.write_clock_offset(offset_now).await;
            self.set_runtime(|runtime| runtime.clock_offset_ms = offset_now)
                .await;
        }

        if !info.workspace.initialized {
            if local_data {
                self.set_state(
                    SyncState::NeedsBootstrap,
                    Some("the hub workspace is empty; upload this device".to_owned()),
                )
                .await;
                return Ok(RunSummary {
                    status: SyncState::NeedsBootstrap.as_str().to_owned(),
                    captured,
                    message: Some("the hub workspace is empty; bootstrap is required".to_owned()),
                    ..RunSummary::default()
                });
            }
        } else if info.cursor.pruned_through > cursor {
            self.set_state(
                SyncState::ResetRequired,
                Some("the hub pruned changes beyond this device's cursor".to_owned()),
            )
            .await;
            return Ok(RunSummary {
                status: SyncState::ResetRequired.as_str().to_owned(),
                captured,
                message: Some("restore from a snapshot is required".to_owned()),
                ..RunSummary::default()
            });
        } else if cursor == 0 && local_data {
            // A populated device joining an initialized workspace is the
            // deferred v1.1 merge. Never push+pull silently: it creates
            // duplicate projects/labels and LWW overwrites.
            self.set_state(
                SyncState::NeedsRestore,
                Some("this device already has data; restore or clear it before syncing".to_owned()),
            )
            .await;
            return Ok(RunSummary {
                status: SyncState::NeedsRestore.as_str().to_owned(),
                captured,
                message: Some(
                    "this device already has data; restore or clear it before syncing".to_owned(),
                ),
                ..RunSummary::default()
            });
        } else if cursor == 0 && pristine && info.counts.entities > 0 {
            self.set_state(
                SyncState::NeedsRestore,
                Some("this device has no data for an initialized workspace".to_owned()),
            )
            .await;
            return Ok(RunSummary {
                status: SyncState::NeedsRestore.as_str().to_owned(),
                captured,
                message: Some("restore from a snapshot is required".to_owned()),
                ..RunSummary::default()
            });
        }

        let pusher = Pusher::new(
            &self.pool,
            &self.write_lock,
            &self.events,
            &transport.client,
            transport.device_id,
            offset_now,
        );
        let pushed = match pusher.push_all().await {
            Ok(stats) => stats.accepted + stats.rejected,
            Err(PushError::Client(error)) => {
                return self
                    .finish_client_failure(
                        error,
                        RunSummary {
                            captured,
                            ..RunSummary::default()
                        },
                    )
                    .await;
            }
            Err(PushError::Apply(error)) => {
                let mut summary = RunSummary {
                    captured,
                    ..RunSummary::default()
                };
                return match error {
                    ApplyError::Client(error) => self.finish_client_failure(error, summary).await,
                    ApplyError::Retry(message) => {
                        summary.status = SyncState::Idle.as_str().to_owned();
                        summary.message = Some(message.clone());
                        self.set_state(SyncState::Idle, Some(message)).await;
                        Ok(summary)
                    }
                    ApplyError::App(error) => Err(error),
                };
            }
            Err(PushError::App(error)) => return Err(error),
        };

        let applier = Applier::new(
            &self.pool,
            &self.write_lock,
            &self.events,
            &transport.client,
            transport.device_id,
            offset_now,
        );
        let mut pulled = 0usize;
        let mut applied = 0usize;
        for _ in 0..MAX_PULL_PAGES {
            let since = self.read_cursor().await?;
            let page = match transport.client.pull(since, PULL_LIMIT).await {
                Ok(page) => page,
                Err(error) => {
                    return self
                        .finish_client_failure(
                            error,
                            RunSummary {
                                captured,
                                pushed,
                                ..RunSummary::default()
                            },
                        )
                        .await;
                }
            };
            let count = page.changes.len();
            match applier.apply_page(page.changes, page.next_cursor).await {
                Ok(stats) => {
                    pulled += count;
                    applied += stats.applied;
                }
                Err(ApplyError::Client(error)) => {
                    return self
                        .finish_client_failure(
                            error,
                            RunSummary {
                                captured,
                                pushed,
                                pulled,
                                applied,
                                ..RunSummary::default()
                            },
                        )
                        .await;
                }
                Err(ApplyError::Retry(message)) => {
                    self.set_state(SyncState::Idle, Some(message.clone())).await;
                    return Ok(RunSummary {
                        status: SyncState::Idle.as_str().to_owned(),
                        captured,
                        pushed,
                        pulled,
                        applied,
                        message: Some(message),
                    });
                }
                Err(ApplyError::App(error)) => return Err(error),
            }
            if !page.has_more {
                break;
            }
            if count == 0 && page.next_cursor == since {
                break;
            }
        }

        let cursor_after = self.read_cursor().await?;
        if let Err(error) = transport.client.ack(cursor_after).await {
            tracing::debug!(%error, "sync ack failed; it will be retried next round");
        }

        let synced_at = now_rfc3339()?;
        self.write_sync_meta(LAST_SYNC_AT_KEY, &synced_at).await?;
        self.set_state(SyncState::Idle, None).await;
        Ok(RunSummary {
            status: SyncState::Idle.as_str().to_owned(),
            captured,
            pushed,
            pulled,
            applied,
            message: None,
        })
    }

    async fn finish_client_failure(
        &self,
        error: SyncClientError,
        mut summary: RunSummary,
    ) -> Result<RunSummary, AppError> {
        let (state, message) = match &error {
            SyncClientError::Unauthorized | SyncClientError::DeviceRevoked => {
                (SyncState::AuthFailed, error.to_string())
            }
            SyncClientError::ProtocolMismatch => (SyncState::ConfigError, error.to_string()),
            SyncClientError::ResetRequired { .. } => (SyncState::ResetRequired, error.to_string()),
            SyncClientError::WorkspaceInitialized => (SyncState::NeedsBootstrap, error.to_string()),
            SyncClientError::Network(_)
            | SyncClientError::RateLimited
            | SyncClientError::Server { .. }
            | SyncClientError::Decode(_)
            | SyncClientError::Io(_) => (SyncState::Offline, error.to_string()),
        };
        summary.status = state.as_str().to_owned();
        summary.message = Some(message.clone());
        self.set_state(state, Some(message)).await;
        Ok(summary)
    }

    async fn set_state(&self, state: SyncState, error: Option<String>) {
        self.set_runtime(|runtime| {
            runtime.state = state;
            runtime.last_error = error;
        })
        .await;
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
        let number_balance = numbers::balance(&mut conn).await?;
        let cursor = self.read_cursor_with(&mut conn).await?;
        let last_capture_at = capture::read_meta(&mut conn, capture::LAST_CAPTURE_KEY).await?;
        let last_sync_at = capture::read_meta(&mut conn, LAST_SYNC_AT_KEY).await?;

        Ok(SyncStatus {
            state: state.to_owned(),
            enabled,
            lease_owner: owner,
            sse_connected: self.sse_connected.load(Ordering::SeqCst),
            device_id,
            pending_outbox,
            pending_dirty,
            conflicts,
            cursor: i64::try_from(cursor).unwrap_or(i64::MAX),
            number_balance,
            last_capture_at,
            last_sync_at,
            last_error,
        })
    }

    async fn outbox_count(&self) -> Result<i64, AppError> {
        Ok(query_scalar::<_, i64>("SELECT COUNT(*) FROM sync_outbox")
            .fetch_one(&self.pool)
            .await?)
    }

    async fn worker_delay(&self) -> Duration {
        let runtime = self.runtime.lock().await;
        if runtime.backoff_ms > 0 {
            Duration::from_millis(runtime.backoff_ms)
        } else if runtime.owner && self.sse_connected.load(Ordering::SeqCst) {
            // SSE drives freshness; this interval only covers missed events.
            SSE_IDLE_INTERVAL
        } else {
            WORKER_INTERVAL
        }
    }

    async fn worker_tick(&self) {
        if !self.is_enabled().await {
            return;
        }
        // These states need user action (new key, bootstrap, restore). Keep
        // polling stopped instead of hitting the hub every three seconds.
        if matches!(
            self.state().await,
            SyncState::AuthFailed
                | SyncState::ResetRequired
                | SyncState::NeedsBootstrap
                | SyncState::NeedsRestore
                | SyncState::ConfigError
        ) {
            return;
        }
        match self.run_once().await {
            Ok(summary) => {
                let state = self.state().await;
                let mut runtime = self.runtime.lock().await;
                if state == SyncState::Offline {
                    let next = if runtime.backoff_ms == 0 {
                        INITIAL_BACKOFF.as_millis() as u64
                    } else {
                        (runtime.backoff_ms * 2).min(MAX_BACKOFF.as_millis() as u64)
                    };
                    runtime.backoff_ms = next;
                    if let Some(message) = summary.message {
                        runtime.last_error = Some(message);
                    }
                } else {
                    runtime.backoff_ms = 0;
                }
            }
            Err(error) => {
                tracing::warn!(%error, "sync round failed");
                self.set_runtime(|runtime| {
                    runtime.last_error = Some(error.to_string());
                })
                .await;
            }
        }
    }

    async fn read_cursor(&self) -> Result<u64, AppError> {
        let mut conn = self.pool.acquire().await?;
        self.read_cursor_with(&mut conn).await
    }

    async fn read_cursor_with(
        &self,
        conn: &mut sqlx_sqlite::SqliteConnection,
    ) -> Result<u64, AppError> {
        Ok(capture::read_meta(&mut *conn, LAST_PULL_CURSOR_KEY)
            .await?
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0))
    }

    async fn write_sync_meta(&self, key: &str, value: &str) -> Result<(), AppError> {
        query(
            "INSERT INTO sync_meta (key, value) VALUES (?, ?) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn write_clock_offset(&self, offset_ms: i64) -> Result<(), AppError> {
        self.write_sync_meta(capture::CLOCK_OFFSET_KEY, &offset_ms.to_string())
            .await
    }

    async fn local_board_has_data(&self) -> Result<bool, AppError> {
        let count: i64 = query_scalar(
            "SELECT \
                (SELECT COUNT(*) FROM issue) + \
                (SELECT COUNT(*) FROM label) + \
                (SELECT COUNT(*) FROM issue_comment) + \
                (SELECT COUNT(*) FROM issue_activity) + \
                (SELECT COUNT(*) FROM project WHERE is_default = 0)",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(count > 0)
    }

    async fn local_device_is_pristine(&self) -> Result<bool, AppError> {
        let count: i64 = query_scalar(
            "SELECT \
                (SELECT COUNT(*) FROM issue) + \
                (SELECT COUNT(*) FROM label) + \
                (SELECT COUNT(*) FROM issue_comment) + \
                (SELECT COUNT(*) FROM issue_activity) + \
                (SELECT COUNT(*) FROM project WHERE is_default = 0) + \
                (SELECT COUNT(*) FROM sync_entity_state) + \
                (SELECT COUNT(*) FROM sync_outbox)",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(count == 0)
    }

    async fn reset_remote_identity(&self) -> Result<(), AppError> {
        let now = lease::now_ms();
        let _guard = self.write_lock.lock().await;
        with_write_tx(&self.pool, move |tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                // Changes and clock values belong to the previous workspace or
                // device identity and must not leak into the new one.
                query("DELETE FROM sync_outbox").execute(&mut *conn).await?;
                query("DELETE FROM sync_dirty").execute(&mut *conn).await?;
                query("DELETE FROM sync_entity_state")
                    .execute(&mut *conn)
                    .await?;
                for key in [LAST_HLC_KEY, LAST_PULL_CURSOR_KEY, CLOCK_OFFSET_KEY] {
                    query("DELETE FROM sync_meta WHERE key = ?")
                        .bind(key)
                        .execute(&mut *conn)
                        .await?;
                }
                numbers::clear_blocks(conn).await?;
                triggers::mark_all_dirty(conn, now).await?;
                Ok(())
            })
        })
        .await?;
        self.set_runtime(|runtime| runtime.clock_offset_ms = 0)
            .await;
        Ok(())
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
                numbers::reset_counter_to_max_plus_one(conn, LOCAL_TENANT_ID).await?;
                numbers::clear_blocks(conn).await?;
                triggers::uninstall(&mut *conn).await?;
                capture::write_meta(&mut *conn, TRIGGERS_INSTALLED_KEY, "0").await?;
                lease::release(&mut *conn, &owner).await?;
                Ok(())
            })
        })
        .await
    }

    /// Makes sure this process owns the lease, acquiring it when it is free.
    pub(crate) async fn require_owner(&self) -> Result<(), AppError> {
        if self.is_owner().await {
            return Ok(());
        }
        match self.ensure_owner().await {
            Ok(true) => {
                self.set_runtime(|runtime| {
                    runtime.owner = true;
                    if runtime.state == SyncState::Connecting {
                        runtime.state = SyncState::Idle;
                    }
                    runtime.last_renew_ms = lease::now_ms();
                })
                .await;
                Ok(())
            }
            Ok(false) => Err(AppError::Conflict {
                code: "sync_not_owner",
                message: "This process does not own the sync lease",
            }),
            Err(error) => Err(error),
        }
    }

    /// Sets the runtime state from bootstrap/restore.
    pub(crate) async fn finish_manual_operation(&self, state: SyncState, message: Option<String>) {
        self.set_state(state, message).await;
    }

    /// Runs bootstrap and holds the round lock for its duration.
    pub async fn bootstrap(&self) -> Result<bootstrap::BootstrapSummary, AppError> {
        let _round = self.round_lock.lock().await;
        bootstrap::bootstrap(self).await
    }

    /// Runs restore and holds the round lock for its duration.
    pub async fn restore(&self) -> Result<restore::RestoreSummary, AppError> {
        let _round = self.round_lock.lock().await;
        restore::restore(self).await
    }

    async fn stop_background(&self) {
        self.stop_worker().await;
        self.stop_lease_worker().await;
        self.stop_sse().await;
    }

    async fn stop_worker(&self) {
        stop_task(self.worker.lock().await.take(), "sync worker").await;
    }

    async fn stop_lease_worker(&self) {
        stop_task(self.lease_worker.lock().await.take(), "sync lease renewal").await;
    }

    async fn stop_sse(&self) {
        stop_task(self.sse.lock().await.take(), "sync SSE listener").await;
        self.sse_connected.store(false, Ordering::SeqCst);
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

async fn stop_task(worker: Option<Worker>, label: &str) {
    if let Some(worker) = worker {
        let _ = worker.stop.send(true);
        if tokio::time::timeout(Duration::from_secs(3), worker.handle)
            .await
            .is_err()
        {
            tracing::warn!("{label} did not stop within 3 seconds");
        }
    }
}

fn outbox_not_empty(_pending: i64) -> AppError {
    AppError::Conflict {
        code: "sync_outbox_not_empty",
        message: "captured changes have not been pushed yet; synchronize or export them first",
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
        key: loaded.key.clone(),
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

/// Measures the hub's clock offset from its RFC 3339 timestamp.
pub(crate) fn server_offset_ms(server_time: &str) -> i64 {
    let Ok(server) =
        time::OffsetDateTime::parse(server_time, &time::format_description::well_known::Rfc3339)
    else {
        return 0;
    };
    let local = time::OffsetDateTime::now_utc();
    let server_ms = server.unix_timestamp_nanos() / 1_000_000;
    let local_ms = local.unix_timestamp_nanos() / 1_000_000;
    i64::try_from(server_ms - local_ms).unwrap_or(0)
}

/// Maps a transport error to a local API error for bootstrap/restore.
pub(crate) fn client_error_to_app(error: SyncClientError) -> AppError {
    match error {
        SyncClientError::Unauthorized | SyncClientError::DeviceRevoked => AppError::Conflict {
            code: "sync_auth_failed",
            message: "The sync hub rejected this device key",
        },
        SyncClientError::ProtocolMismatch => AppError::Conflict {
            code: "sync_protocol_mismatch",
            message: "The sync hub requires another protocol version",
        },
        SyncClientError::ResetRequired { .. } => AppError::Conflict {
            code: "reset_required",
            message: "The sync history was pruned; restore is required",
        },
        SyncClientError::WorkspaceInitialized => AppError::Conflict {
            code: "workspace_initialized",
            message: "The sync workspace already contains data",
        },
        other => AppError::Upstream {
            message: other.to_string(),
        },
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
            EventBus::default(),
        ));
        (pool, service)
    }

    fn write_enabled_config(data_dir: &std::path::Path) -> Uuid {
        let (key_text, device_id) = valid_key();
        config::save_settings(
            data_dir,
            &StoredSettings {
                enabled: true,
                server_url: "http://127.0.0.1:1".to_owned(),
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
            EventBus::default(),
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
    async fn run_once_reports_offline_and_keeps_the_outbox() {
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

        let summary = service.run_once().await.expect("run");
        assert_eq!(summary.status, "offline", "{summary:?}");
        assert_eq!(summary.captured, 1);
        assert_eq!(service.state().await, SyncState::Offline);
        let outbox: i64 = query_scalar("SELECT COUNT(*) FROM sync_outbox")
            .fetch_one(&pool)
            .await
            .expect("outbox");
        assert_eq!(outbox, 1, "an offline round must keep the outbox");
        let status = service.status().await.expect("status");
        assert_eq!(status.pending_outbox, 1);
        assert!(status.last_error.is_some());
    }

    #[tokio::test]
    async fn enabled_but_missing_key_is_a_config_error() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        std::fs::write(
            temp_dir.path().join(config::SETTINGS_FILE),
            r#"{"enabled":true,"server_url":"http://127.0.0.1:1","device_name":"Test"}"#,
        )
        .expect("settings");
        let database_url = format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let (_pool, service) = service(temp_dir.path(), &database_url).await;

        service.prepare().await.expect("prepare");
        assert!(!service.is_enabled().await);
        assert_eq!(service.state().await, SyncState::ConfigError);
        let status = service.status().await.expect("status");
        assert_eq!(status.state, "config_error");
        assert!(status.last_error.is_some());
    }

    #[tokio::test]
    async fn capture_waits_for_the_application_write_lock() {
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

        let guard = service.write_lock.lock().await;
        let clone = Arc::clone(&service);
        let handle = tokio::spawn(async move { clone.capture().await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !handle.is_finished(),
            "capture must wait for the application write lock"
        );
        drop(guard);
        assert_eq!(handle.await.expect("join").expect("capture"), 1);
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

    #[tokio::test]
    async fn clearing_settings_removes_files_and_releases_the_lease() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let database_url = format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let (pool, service) = service(temp_dir.path(), &database_url).await;
        write_enabled_config(temp_dir.path());
        service.prepare().await.expect("prepare");
        assert!(service.is_owner().await);
        assert!(temp_dir.path().join(config::KEY_FILE).exists());

        let cleared = service.clear_settings(false).await.expect("clear");
        assert!(!cleared.enabled);
        assert!(!cleared.configured);
        assert!(cleared.key_prefix.is_none());
        assert!(!temp_dir.path().join(config::KEY_FILE).exists());
        assert!(!service.is_enabled().await);
        assert_eq!(service.state().await, SyncState::Disabled);
        assert_eq!(trigger_count(&pool).await, 0);
        let owner: Option<String> = query_scalar("SELECT owner FROM sync_lease WHERE id = 1")
            .fetch_optional(&pool)
            .await
            .expect("lease");
        assert_eq!(owner, None);
    }

    #[tokio::test]
    async fn switching_or_clearing_with_a_pending_outbox_requires_force() {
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
             VALUES ('label-pending', ?, 'bug', '#123456', '2026-12-01T00:00:00Z')",
        )
        .bind(LOCAL_TENANT_ID.to_string())
        .execute(&pool)
        .await
        .expect("label");
        assert_eq!(service.capture().await.expect("capture"), 1);

        let (new_key, _) = valid_key();
        let error = service
            .apply_settings(UpdateSyncSettings {
                server_url: Some("https://other.example.com".to_owned()),
                key: Some(new_key.clone()),
                ..UpdateSyncSettings::default()
            })
            .await
            .expect_err("pending outbox must block the switch");
        match error {
            AppError::Conflict { code, .. } => assert_eq!(code, "sync_outbox_not_empty"),
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(
            service.settings().await.server_url,
            "http://127.0.0.1:1",
            "nothing may be saved before the confirmation"
        );

        service
            .apply_settings(UpdateSyncSettings {
                server_url: Some("https://other.example.com".to_owned()),
                key: Some(new_key),
                force: Some(true),
                ..UpdateSyncSettings::default()
            })
            .await
            .expect("forced switch");
        // Saving settings starts background tasks; stop them so this test can
        // make explicit rounds against a temporary hub-less configuration.
        service.shutdown().await;
        service.prepare().await.expect("reacquire");
        let outbox: i64 = query_scalar("SELECT COUNT(*) FROM sync_outbox")
            .fetch_one(&pool)
            .await
            .expect("outbox");
        assert_eq!(
            outbox, 0,
            "a forced identity switch discards the old outbox"
        );

        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
             VALUES ('label-pending-2', ?, 'bug-2', '#123456', '2026-12-01T00:00:00Z')",
        )
        .bind(LOCAL_TENANT_ID.to_string())
        .execute(&pool)
        .await
        .expect("label");
        assert!(
            service.capture().await.expect("capture") > 0,
            "the identity switch marks every row dirty for the new device"
        );
        let error = service
            .clear_settings(false)
            .await
            .expect_err("pending outbox must block clearing");
        match error {
            AppError::Conflict { code, .. } => assert_eq!(code, "sync_outbox_not_empty"),
            other => panic!("unexpected error: {other:?}"),
        }
        service.clear_settings(true).await.expect("forced clear");
    }

    #[tokio::test]
    async fn lease_renewal_tick_keeps_or_drops_ownership() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let database_url = format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let (pool, service) = service(temp_dir.path(), &database_url).await;
        write_enabled_config(temp_dir.path());
        service.prepare().await.expect("prepare");
        assert!(service.is_owner().await);

        query("UPDATE sync_lease SET renewed_at = 0 WHERE id = 1")
            .execute(&pool)
            .await
            .expect("age the lease");
        service.renew_lease_tick().await;
        let renewed_at: i64 = query_scalar("SELECT renewed_at FROM sync_lease WHERE id = 1")
            .fetch_one(&pool)
            .await
            .expect("renewed at");
        assert!(renewed_at > 0, "the owner must renew the lease");
        assert!(service.is_owner().await);

        query("UPDATE sync_lease SET owner = 'other-process', renewed_at = ? WHERE id = 1")
            .bind(i64::try_from(lease::now_ms()).unwrap_or(i64::MAX))
            .execute(&pool)
            .await
            .expect("steal the lease");
        service.renew_lease_tick().await;
        assert!(!service.is_owner().await);
        assert_eq!(service.state().await, SyncState::Connecting);
    }

    #[tokio::test]
    async fn a_crashed_owners_lease_expires_and_the_outbox_survives() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let database_url = format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let (pool, first) = service(temp_dir.path(), &database_url).await;
        write_enabled_config(temp_dir.path());
        first.prepare().await.expect("first prepare");
        query("DELETE FROM sync_dirty")
            .execute(&pool)
            .await
            .expect("clear initial dirty");
        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
             VALUES ('label-crash', ?, 'bug', '#123456', '2026-12-01T00:00:00Z')",
        )
        .bind(LOCAL_TENANT_ID.to_string())
        .execute(&pool)
        .await
        .expect("label");
        assert_eq!(first.capture().await.expect("capture"), 1);
        drop(first);

        let second = Arc::new(SyncService::new(
            pool.clone(),
            Arc::new(Mutex::new(())),
            temp_dir.path().to_path_buf(),
            EventBus::default(),
        ));
        second.prepare().await.expect("second prepare");
        assert!(
            !second.is_owner().await,
            "a fresh crashed lease must not be stolen before its TTL"
        );

        query("UPDATE sync_lease SET renewed_at = ? WHERE id = 1")
            .bind(i64::try_from(lease::now_ms() - lease::LEASE_TTL_MS - 1).unwrap_or(0))
            .execute(&pool)
            .await
            .expect("expire the lease");
        second.prepare().await.expect("take over");
        assert!(second.is_owner().await);
        let outbox: i64 = query_scalar("SELECT COUNT(*) FROM sync_outbox")
            .fetch_one(&pool)
            .await
            .expect("outbox");
        assert_eq!(outbox, 1, "a crash must never lose the outbox");
        assert_eq!(trigger_count(&pool).await, 14);
    }
}
