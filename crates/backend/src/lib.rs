//! HTTP backend for Lighthouse Task Board.
//!
//! This crate owns all business routes and data access. It intentionally has no
//! dependency on Tauri so the same router can run inside the desktop application
//! or as a standalone server.

pub mod modules;
pub mod platform;

use std::{
    any::Any,
    fmt,
    path::{Path, PathBuf},
    str::FromStr,
    sync::Arc,
    time::Duration,
};

use axum::{
    Json, Router,
    http::{HeaderName, HeaderValue, Method},
    middleware,
    routing::get,
};
use serde::Serialize;
use sqlx::query::query;
use sqlx_sqlite::SqliteTransaction;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tower_http::{catch_panic::CatchPanicLayer, cors::CorsLayer};

use crate::{
    modules::runs::{
        ClaudeRuntime, CleanupPolicy, EventBus, RunEventStore, RunService, WorktreeManager,
        executor::{HoldExecutor, RunExecutor},
        spawn_external_watch,
    },
    modules::sync::service::SyncService,
    platform::{
        auth::{ApiToken, require_auth},
        config::AppConfig,
        db::{
            DatabasePool, WriteTransactionFuture, initialize_database,
            with_write_tx as run_write_tx,
        },
        error::AppError,
        request_id,
        tenant::{LOCAL_TENANT_ID, TENANT_HEADER, TenantId, require_tenant},
    },
};

const ALLOWED_ORIGINS: [&str; 4] = [
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
    "http://localhost:1420",
];

/// Shared state passed to every backend route.
#[derive(Clone)]
pub struct AppState {
    /// SQLite connection pool.
    pub pool: DatabasePool,
    /// Bearer token required by local API routes.
    api_token: ApiToken,
    /// Stable tenant used by local desktop mode.
    pub local_tenant: TenantId,
    /// Serializes application-level write work before acquiring SQLite's writer lock.
    pub write_lock: Arc<Mutex<()>>,
    /// Persistent run queue and its in-memory scheduler.
    pub runs: Arc<RunService>,
    /// Local sync capture service (disabled unless the user enables it).
    pub sync: Arc<SyncService>,
    /// Broadcast bus behind the SSE stream.
    events: EventBus,
    config: AppConfig,
}

impl AppState {
    /// Creates application state with an explicit API token.
    ///
    /// Uses [`HoldExecutor`], so tests never spawn a real CLI. Production
    /// entry points go through [`Self::initialize_with_token`], which wires
    /// the worktree/CLI runtime.
    pub fn with_token(config: AppConfig, pool: DatabasePool, api_token: ApiToken) -> Self {
        Self::with_executor(config, pool, api_token, Arc::new(HoldExecutor))
    }

    /// Creates application state with a caller-supplied run executor.
    ///
    /// V1.1-03 supplies the worktree/CLI runtime here; tests use it to hold or
    /// complete runs deterministically.
    pub fn with_executor(
        config: AppConfig,
        pool: DatabasePool,
        api_token: ApiToken,
        executor: Arc<dyn RunExecutor>,
    ) -> Self {
        Self::with_executor_and_events(config, pool, api_token, executor, EventBus::default())
    }

    /// Creates application state with a caller-supplied executor and event bus.
    pub fn with_executor_and_events(
        config: AppConfig,
        pool: DatabasePool,
        api_token: ApiToken,
        executor: Arc<dyn RunExecutor>,
        events: EventBus,
    ) -> Self {
        let write_lock = Arc::new(Mutex::new(()));
        let runs = RunService::new(
            pool.clone(),
            Arc::clone(&write_lock),
            executor,
            events.clone(),
        );
        let sync = Arc::new(SyncService::new(
            pool.clone(),
            Arc::clone(&write_lock),
            config.data_dir(),
            events.clone(),
        ));
        Self {
            pool,
            api_token,
            local_tenant: LOCAL_TENANT_ID,
            write_lock,
            runs,
            sync,
            events,
            config,
        }
    }

    /// Initializes the database and creates application state.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be opened, backed up, or
    /// migrated.
    pub async fn initialize(config: AppConfig) -> anyhow::Result<Self> {
        let token = ApiToken::generate()
            .map_err(|error| anyhow::anyhow!("failed to generate local API token: {error}"))?;
        Self::initialize_with_token(config, token).await
    }

    /// Initializes the database and creates application state with a host-supplied token.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be opened, backed up, or
    /// migrated.
    pub async fn initialize_with_token(config: AppConfig, token: ApiToken) -> anyhow::Result<Self> {
        let data_dir = config.data_dir();
        let pool = initialize_database(config.database_url()).await?;

        let events = EventBus::default();
        let sink = RunEventStore::new(pool.clone(), events.clone());
        let worktrees = WorktreeManager::new(data_dir);
        let runtime = Arc::new(ClaudeRuntime::new(
            worktrees,
            worktree_cleanup_policy(),
            sink,
        ));
        let state = Self::with_executor_and_events(config, pool, token, runtime.clone(), events);
        // Another process may share this database; poll its revision so the
        // board also follows writes made by a standalone server.
        spawn_external_watch(state.clone());
        // Runs left `running` by a previous process are reconciled before the
        // API starts serving; queued runs are picked up by the scheduler.
        state.runs.recover().await?;

        // Reading local sync configuration and installing triggers does not
        // touch the network. Configuration errors degrade to disabled and must
        // never keep the board from starting.
        if let Err(error) = state.sync.prepare().await {
            tracing::warn!(%error, "failed to prepare local sync");
        }
        state.sync.start().await;

        // Resolve each enabled CLI in the background so the first run does not
        // depend on the user opening settings. Failures are logged per agent.
        let probe_state = state.clone();
        tokio::spawn(async move {
            if let Err(error) = crate::modules::agents::service::probe_enabled(&probe_state).await {
                tracing::warn!(%error, "startup CLI probe failed");
            }
        });

        // Collect worktrees that outlived the retention period without
        // delaying API startup. Dirty worktrees are never removed.
        tokio::spawn(async move {
            if let Some(report) = runtime.gc_worktrees().await {
                tracing::info!(
                    removed = report.removed,
                    skipped_dirty = report.skipped_dirty,
                    failed = report.failed,
                    "startup worktree GC finished"
                );
            }
        });

        Ok(state)
    }

    /// Reconciles active runs as interrupted and stops the scheduler.
    ///
    /// Hosts call this on graceful shutdown; startup recovery covers crashes.
    pub async fn shutdown_runs(&self) -> Result<(), AppError> {
        self.runs.shutdown().await
    }

    /// Stops background work and releases the sync lease.
    ///
    /// Trigger installation is deliberately left alone while sync stays
    /// enabled: the next process to take the lease keeps capturing without a
    /// gap that would miss writes.
    pub async fn shutdown(&self) -> Result<(), AppError> {
        self.sync.shutdown().await;
        self.runs.shutdown().await
    }

    /// Returns the SQLite connection pool.
    pub fn pool(&self) -> &DatabasePool {
        &self.pool
    }

    /// Returns the bearer token used to protect local API routes.
    pub fn api_token(&self) -> &ApiToken {
        &self.api_token
    }

    /// Runs a write operation while holding the process-wide application write
    /// lock and an immediate SQLite transaction.
    pub async fn with_write_tx<T, F>(&self, operation: F) -> Result<T, AppError>
    where
        F: for<'a> FnOnce(&'a mut SqliteTransaction<'static>) -> WriteTransactionFuture<'a, T>,
    {
        if self.sync.is_restoring() {
            return Err(AppError::Conflict {
                code: "sync_restore_in_progress",
                message: "A sync restore is running; try again when it finishes",
            });
        }
        let _guard = self.write_lock.lock().await;
        let value = run_write_tx(&self.pool, operation).await?;
        // Signals the cross-process watcher that the board changed. It runs
        // after the commit as an autocommit statement: a failure here only
        // costs a missed live refresh, so the write must not report failure.
        // Run log rows bypass this path on purpose, so the revision tracks
        // board-visible writes only.
        if let Err(error) = query("UPDATE board_revision SET revision = revision + 1 WHERE id = 1")
            .execute(&self.pool)
            .await
        {
            tracing::warn!(%error, "failed to bump the board revision");
        }
        Ok(value)
    }

    /// Runs an internal write (capture, outbox, entity state) without bumping
    /// `board_revision`, so sync bookkeeping does not look like a board change.
    pub async fn with_internal_write_tx<T, F>(&self, operation: F) -> Result<T, AppError>
    where
        F: for<'a> FnOnce(&'a mut SqliteTransaction<'static>) -> WriteTransactionFuture<'a, T>,
    {
        let _guard = self.write_lock.lock().await;
        run_write_tx(&self.pool, operation).await
    }

    /// Returns the configuration used by this application instance.
    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    /// Returns the SSE event bus.
    pub fn events(&self) -> &EventBus {
        &self.events
    }
}

impl fmt::Debug for AppState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AppState")
            .field("pool", &self.pool)
            .field("api_token", &self.api_token)
            .field("local_tenant", &self.local_tenant)
            .field("write_lock", &self.write_lock)
            .field("runs", &self.runs)
            .field("sync", &self.sync)
            .field("events", &"EventBus")
            .field("config", &self.config)
            .finish()
    }
}

/// Reads the worktree cleanup policy from the environment.
///
/// The desktop app uses the default (`keep`); the standalone server can opt
/// into `on_success` or `never` without a schema change.
fn worktree_cleanup_policy() -> CleanupPolicy {
    let Ok(value) = std::env::var("LIGHTHOUSE_TASK_BOARD_WORKTREE_CLEANUP") else {
        return CleanupPolicy::default();
    };
    CleanupPolicy::from_setting(&value).unwrap_or_else(|| {
        tracing::warn!(
            value = %value,
            "unknown LIGHTHOUSE_TASK_BOARD_WORKTREE_CLEANUP value; using the default policy"
        );
        CleanupPolicy::default()
    })
}

/// Builds the HTTP router shared by the desktop host and standalone server.
///
/// `/api/health` is public; all merged business routes require both a bearer
/// token and a valid tenant header.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .merge(modules::meta::api::routes())
        .merge(modules::agents::api::routes())
        .merge(modules::issues::api::routes())
        .merge(modules::labels::api::routes())
        .merge(modules::projects::api::routes())
        .merge(modules::comments::api::routes())
        .merge(modules::activity::api::routes())
        .merge(modules::runs::api::routes())
        .merge(modules::search::api::routes())
        .merge(modules::sync::api::routes())
        .layer(axum::extract::DefaultBodyLimit::max(1_048_576))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_tenant,
        ))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth))
        .layer(cors_layer())
        // Inside `track_request` so a recovered panic still gets a request id in
        // both the response header and the JSON error body.
        .layer(CatchPanicLayer::custom(handle_panic))
        .layer(middleware::from_fn(request_id::track_request))
        .with_state(state)
}

fn handle_panic(payload: Box<dyn Any + Send + 'static>) -> axum::response::Response {
    use axum::response::IntoResponse;

    // Keep the panic message in the log: the HTTP body is deliberately generic,
    // so without this the only record of what broke is "request handler panicked".
    let detail = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("non-string panic payload");
    tracing::error!(panic = detail, "request handler panicked");

    AppError::Unexpected(anyhow::anyhow!("request handler panicked")).into_response()
}

fn cors_layer() -> CorsLayer {
    let origins = ALLOWED_ORIGINS.map(HeaderValue::from_static);
    let headers = [
        HeaderName::from_static("authorization"),
        HeaderName::from_static("content-type"),
        HeaderName::from_static("x-request-id"),
        HeaderName::from_static(TENANT_HEADER),
    ];

    CorsLayer::new()
        .allow_origin(origins)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(headers)
        .expose_headers([HeaderName::from_static(request_id::REQUEST_ID_HEADER)])
        .max_age(Duration::from_secs(3600))
}

/// Runs the backend on the address configured in [`AppConfig`].
///
/// Loads an API token from `api-token` next to the configured database, or
/// creates a new token file (0600 on Unix) with a generated token when it is
/// missing. This keeps the standalone server usable across restarts without
/// writing the secret to the logs. Use [`serve_with_token`] when the host
/// already owns a token.
///
/// # Errors
///
/// Returns an error when the token file cannot be read or created, the database
/// cannot be initialized, the listener cannot bind, or the server fails while
/// processing requests.
pub async fn serve(config: AppConfig) -> anyhow::Result<()> {
    let token_path = api_token_path(&config);
    let api_token = ApiToken::load_or_create(&token_path)?;
    tracing::info!(path = %token_path.display(), "loaded local API token file");
    serve_with_token(config, api_token).await
}

fn api_token_path(config: &AppConfig) -> PathBuf {
    let fallback = PathBuf::from("api-token");
    let Ok(options) = sqlx_sqlite::SqliteConnectOptions::from_str(config.database_url()) else {
        return fallback;
    };
    let database_path = options.get_filename();
    if database_path == Path::new(":memory:") {
        return fallback;
    }
    database_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or(fallback, |parent| parent.join("api-token"))
}

/// Runs the backend with a caller-supplied API token.
///
/// This holds the shared bind/serve logic used by [`serve`] and by hosts that
/// pin a token. The token is never logged by this function.
///
/// # Errors
///
/// Returns an error when the database cannot be initialized, the listener
/// cannot bind, or the server fails while processing requests.
pub async fn serve_with_token(config: AppConfig, api_token: ApiToken) -> anyhow::Result<()> {
    let bind_addr = config.bind_addr();
    let state = AppState::initialize_with_token(config, api_token).await?;
    let listener = TcpListener::bind(bind_addr).await?;
    let address = listener.local_addr()?;

    tracing::info!(%address, "backend listening");

    axum::serve(listener, router(state.clone()))
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    if let Err(error) = state.shutdown().await {
        tracing::warn!(%error, "failed to stop background work during shutdown");
    }

    tracing::info!("backend stopped");
    Ok(())
}

#[derive(Debug, Serialize)]
struct HealthResponse {
    status: &'static str,
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse { status: "ok" })
}

async fn shutdown_signal() {
    if let Err(error) = tokio::signal::ctrl_c().await {
        tracing::warn!(%error, "failed to listen for shutdown signal");
    }
}

/// Shared helpers for backend route tests.
#[cfg(test)]
pub(crate) mod test_support {
    use axum::{
        body::{Body, to_bytes},
        http::{Method, Request, StatusCode, header},
    };
    use serde_json::Value;
    use tempfile::TempDir;
    use tower::ServiceExt;

    use super::*;

    /// Bearer token configured by [`state`].
    pub(crate) const TOKEN: &str = "test-token";

    /// Returns the SQLite URL for the database inside `temp_dir`.
    pub(crate) fn database_url(temp_dir: &TempDir) -> String {
        format!(
            "sqlite://{}",
            temp_dir.path().join("lighthouse-task-board.db").display()
        )
    }

    /// Builds state with a lazy in-memory pool for routing-only tests.
    pub(crate) fn lazy_state() -> AppState {
        let pool = DatabasePool::connect_lazy("sqlite::memory:")
            .expect("in-memory test pool should be configured");
        AppState::with_token(AppConfig::default(), pool, ApiToken::from_secret(TOKEN))
    }

    /// Builds application state backed by the database at `database_url`.
    pub(crate) async fn state_at(database_url: &str) -> AppState {
        let pool = initialize_database(database_url)
            .await
            .expect("database should initialize");
        AppState::with_token(AppConfig::default(), pool, ApiToken::from_secret(TOKEN))
    }

    /// Creates an isolated temporary database with an authenticated state.
    pub(crate) async fn state() -> (TempDir, AppState) {
        let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
        let state = state_at(&database_url(&temp_dir)).await;
        (temp_dir, state)
    }

    /// Creates an isolated temporary database with a caller-supplied run
    /// executor.
    #[cfg(unix)]
    pub(crate) async fn state_with_executor(executor: Arc<dyn RunExecutor>) -> (TempDir, AppState) {
        let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
        let pool = initialize_database(&database_url(&temp_dir))
            .await
            .expect("database should initialize");
        let state = AppState::with_executor(
            AppConfig::default(),
            pool,
            ApiToken::from_secret(TOKEN),
            executor,
        );
        (temp_dir, state)
    }

    /// Builds an authenticated, tenant-scoped JSON request.
    pub(crate) fn request(
        method: Method,
        uri: &str,
        tenant: TenantId,
        body: Option<Value>,
    ) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(TENANT_HEADER, tenant.to_string());

        let body = match body {
            Some(value) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(&value).expect("request body should serialize"))
            }
            None => Body::empty(),
        };

        builder.body(body).expect("request should be valid")
    }

    /// Builds a request with full control over tenant and raw body bytes.
    ///
    /// Used for tests that need a missing tenant header, malformed JSON, or a
    /// body larger than the JSON extractor's 1 MiB limit.
    pub(crate) fn request_raw(
        method: Method,
        uri: &str,
        tenant: Option<TenantId>,
        content_type: Option<&str>,
        body: Vec<u8>,
    ) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"));

        if let Some(tenant) = tenant {
            builder = builder.header(TENANT_HEADER, tenant.to_string());
        }
        if let Some(content_type) = content_type {
            builder = builder.header(header::CONTENT_TYPE, content_type);
        }

        builder
            .body(Body::from(body))
            .expect("request should be valid")
    }

    /// Sends a request to the app and returns its status and JSON body.
    pub(crate) async fn send(app: Router, request: Request<Body>) -> (StatusCode, Value) {
        let response = app.oneshot(request).await.expect("request should complete");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body should be readable");
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, to_bytes},
        http::{Method, Request, StatusCode, header},
    };
    use tower::ServiceExt;

    use super::*;

    #[tokio::test]
    async fn health_endpoint_reports_ok() {
        let state = test_support::lazy_state();
        let response = router(state)
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .body(Body::empty())
                    .expect("health request should be valid"),
            )
            .await
            .expect("health request should succeed");

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE),
            Some(&header::HeaderValue::from_static("application/json"))
        );

        let body = to_bytes(response.into_body(), 1024)
            .await
            .expect("health response body should be readable");
        let payload: serde_json::Value =
            serde_json::from_slice(&body).expect("health response should contain JSON");

        assert_eq!(payload, serde_json::json!({ "status": "ok" }));
    }

    #[tokio::test]
    async fn panicking_handler_returns_internal_error_with_request_id() {
        async fn boom() -> &'static str {
            panic!("boom")
        }

        let app = Router::new()
            .route("/boom", get(boom))
            .layer(CatchPanicLayer::custom(handle_panic))
            .layer(middleware::from_fn(request_id::track_request));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/boom")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("panic should be converted into a response");

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let request_id = response
            .headers()
            .get(request_id::REQUEST_ID_HEADER)
            .expect("recovered panic should carry a request id")
            .to_str()
            .expect("request id should be UTF-8")
            .to_owned();

        let body = to_bytes(response.into_body(), 1024)
            .await
            .expect("error body should be readable");
        let payload: serde_json::Value =
            serde_json::from_slice(&body).expect("error body should be JSON");
        assert_eq!(payload["error"]["code"], "internal");
        assert_eq!(payload["error"]["request_id"], request_id);
    }

    #[tokio::test]
    async fn cors_allows_each_whitelisted_origin() {
        for origin in ALLOWED_ORIGINS {
            let app = router(test_support::lazy_state());
            let response = app
                .oneshot(
                    Request::builder()
                        .uri("/api/health")
                        .header(header::ORIGIN, origin)
                        .body(Body::empty())
                        .expect("request should be valid"),
                )
                .await
                .expect("request should complete");

            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
                Some(&HeaderValue::from_static(origin))
            );
        }
    }

    #[tokio::test]
    async fn cors_rejects_unlisted_origin() {
        let response = router(test_support::lazy_state())
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .header(header::ORIGIN, "https://example.com")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
    }

    #[tokio::test]
    async fn cors_preflight_allows_api_headers() {
        let response = router(test_support::lazy_state())
            .oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri("/api/health")
                    .header(header::ORIGIN, "tauri://localhost")
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                    .header(
                        header::ACCESS_CONTROL_REQUEST_HEADERS,
                        "authorization,content-type,x-request-id,x-tenant-id",
                    )
                    .body(Body::empty())
                    .expect("preflight request should be valid"),
            )
            .await
            .expect("preflight request should complete");

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&HeaderValue::from_static("tauri://localhost"))
        );
        assert!(
            response
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_METHODS)
        );
        assert!(
            response
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_HEADERS)
        );
    }

    #[tokio::test]
    async fn unauthenticated_errors_carry_matching_request_id() {
        let response = router(test_support::lazy_state())
            .oneshot(
                Request::builder()
                    .uri("/api/does-not-exist")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let request_id = response
            .headers()
            .get(request_id::REQUEST_ID_HEADER)
            .expect("error response should carry a request id")
            .to_str()
            .expect("request id should be UTF-8")
            .to_owned();

        let body = to_bytes(response.into_body(), 1024)
            .await
            .expect("error response body should be readable");
        let payload: serde_json::Value =
            serde_json::from_slice(&body).expect("error response should contain JSON");
        assert_eq!(
            payload["error"]["request_id"],
            serde_json::Value::String(request_id)
        );
    }

    #[tokio::test]
    async fn cors_exposes_request_id_header() {
        let response = router(test_support::lazy_state())
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .header(header::ORIGIN, "tauri://localhost")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_EXPOSE_HEADERS)
                .and_then(|value| value.to_str().ok()),
            Some(request_id::REQUEST_ID_HEADER)
        );
    }

    #[test]
    fn token_path_sits_next_to_file_database() {
        let config = AppConfig::new(
            "sqlite:///var/lib/lighthouse-task-board/lighthouse-task-board.db",
            std::net::SocketAddr::from(([127, 0, 0, 1], 17820)),
        );
        assert_eq!(
            api_token_path(&config),
            PathBuf::from("/var/lib/lighthouse-task-board/api-token")
        );
    }

    #[test]
    fn token_path_falls_back_for_in_memory_database() {
        let config = AppConfig::new(
            "sqlite::memory:",
            std::net::SocketAddr::from(([127, 0, 0, 1], 17820)),
        );
        assert_eq!(api_token_path(&config), PathBuf::from("api-token"));
    }
}
