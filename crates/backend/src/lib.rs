//! HTTP backend for Task Board.
//!
//! This crate owns all business routes and data access. It intentionally has no
//! dependency on Tauri so the same router can run inside the desktop application
//! or as a standalone server.

pub mod modules;
pub mod platform;

use std::sync::Arc;

use axum::{Json, Router, routing::get};
use serde::Serialize;
use sqlx_sqlite::SqliteTransaction;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tower_http::trace::TraceLayer;

use crate::platform::{
    config::AppConfig,
    db::{
        DatabasePool, WriteTransactionFuture, initialize_database, with_write_tx as run_write_tx,
    },
    error::AppError,
    tenant::{LOCAL_TENANT_ID, TenantId},
};

/// Shared state passed to every backend route.
#[derive(Clone, Debug)]
pub struct AppState {
    /// SQLite connection pool.
    pub pool: DatabasePool,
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
        Self {
            pool,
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
        let pool = initialize_database(config.database_url()).await?;
        Ok(Self::new(config, pool))
    }

    /// Returns the SQLite connection pool.
    pub fn pool(&self) -> &DatabasePool {
        &self.pool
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

/// Builds the HTTP router shared by the desktop host and standalone server.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/health", get(health))
        .merge(modules::meta::api::routes())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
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
        http::{Request, StatusCode, header},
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
}
