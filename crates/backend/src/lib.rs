//! HTTP backend for Task Board.
//!
//! This crate owns all business routes and data access. It intentionally has no
//! dependency on Tauri so the same router can run inside the desktop application
//! or as a standalone server.

pub mod modules;
pub mod platform;

use std::{fmt, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    http::{HeaderName, HeaderValue, Method},
    middleware,
    routing::get,
};
use serde::Serialize;
use sqlx_sqlite::SqliteTransaction;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tower_http::{cors::CorsLayer, trace::TraceLayer};

use crate::platform::{
    auth::{ApiToken, require_auth},
    config::AppConfig,
    db::{
        DatabasePool, WriteTransactionFuture, initialize_database, with_write_tx as run_write_tx,
    },
    error::AppError,
    tenant::{LOCAL_TENANT_ID, TENANT_HEADER, TenantId, require_tenant},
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
    config: AppConfig,
}

impl AppState {
    /// Creates application state from validated configuration and an already
    /// initialized database pool.
    pub fn new(config: AppConfig, pool: DatabasePool) -> Self {
        let token = ApiToken::generate().expect("operating system randomness should be available");
        Self::with_token(config, pool, token)
    }

    /// Creates application state with an explicit API token.
    pub fn with_token(config: AppConfig, pool: DatabasePool, api_token: ApiToken) -> Self {
        Self {
            pool,
            api_token,
            local_tenant: LOCAL_TENANT_ID,
            write_lock: Arc::new(Mutex::new(())),
            config,
        }
    }

    /// Initializes the database and creates application state.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be opened, backed up,
    /// migrated, or seeded.
    pub async fn initialize(config: AppConfig) -> anyhow::Result<Self> {
        let token = ApiToken::generate()
            .map_err(|error| anyhow::anyhow!("failed to generate local API token: {error}"))?;
        Self::initialize_with_token(config, token).await
    }

    /// Initializes the database and creates application state with a host-supplied token.
    ///
    /// # Errors
    ///
    /// Returns an error when the database cannot be opened, backed up,
    /// migrated, or seeded.
    pub async fn initialize_with_token(config: AppConfig, token: ApiToken) -> anyhow::Result<Self> {
        let pool = initialize_database(config.database_url()).await?;
        Ok(Self::with_token(config, pool, token))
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
        let _guard = self.write_lock.lock().await;
        run_write_tx(&self.pool, operation).await
    }

    /// Returns the configuration used by this application instance.
    pub fn config(&self) -> &AppConfig {
        &self.config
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
            .field("config", &self.config)
            .finish()
    }
}

/// Builds the HTTP router shared by the desktop host and standalone server.
///
/// `/api/health` is public; all merged business routes require both a bearer
/// token and a valid tenant header.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .merge(modules::meta::api::routes())
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_tenant,
        ))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth))
        .layer(cors_layer())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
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
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(headers)
        .max_age(Duration::from_secs(3600))
}

/// Runs the backend on the address configured in [`AppConfig`].
///
/// The server serves all requests using the same [`router`] used by the Tauri
/// desktop host.
///
/// # Errors
///
/// Returns an error when the listener cannot bind or the server fails while
/// processing requests.
pub async fn serve(config: AppConfig) -> anyhow::Result<()> {
    let bind_addr = config.bind_addr();
    let state = AppState::initialize(config).await?;
    let listener = TcpListener::bind(bind_addr).await?;
    let address = listener.local_addr()?;

    tracing::info!(%address, "backend listening");

    axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;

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
        let pool = DatabasePool::connect_lazy("sqlite::memory:")
            .expect("in-memory test pool should be configured");
        let state = AppState::new(AppConfig::default(), pool);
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
    async fn cors_allows_each_whitelisted_origin() {
        for origin in ALLOWED_ORIGINS {
            let pool = DatabasePool::connect_lazy("sqlite::memory:")
                .expect("in-memory test pool should be configured");
            let app = router(AppState::new(AppConfig::default(), pool));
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
        let pool = DatabasePool::connect_lazy("sqlite::memory:")
            .expect("in-memory test pool should be configured");
        let response = router(AppState::new(AppConfig::default(), pool))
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
        let pool = DatabasePool::connect_lazy("sqlite::memory:")
            .expect("in-memory test pool should be configured");
        let response = router(AppState::new(AppConfig::default(), pool))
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
}
