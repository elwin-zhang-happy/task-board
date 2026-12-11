//! Sync hub library: configuration, storage, and HTTP API.
//!
//! The `sync-server` binary is a thin CLI wrapper around this library so
//! integration tests can drive the real router without a separate process.

pub mod admin;
pub mod api;
pub mod auth;
pub mod config;
pub mod db;
pub mod error;
pub mod maintenance;
pub mod rate_limit;
pub mod request_id;
pub mod sse;
pub mod state;
pub mod store;
pub mod test_support;

use std::{any::Any, net::SocketAddr, time::Duration};

use axum::{Router, extract::DefaultBodyLimit, middleware, response::Response};
use lighthouse_task_board_sync_core::protocol::MAX_PUSH_BYTES;
use tower_http::catch_panic::CatchPanicLayer;

use crate::{config::Config, error::ApiError, state::AppState};

/// Stable service name reported by health checks and logs.
pub const SERVICE_NAME: &str = "lighthouse-sync";

/// Builds the HTTP router shared by the binary and tests.
pub fn router(state: AppState) -> Router {
    api::public()
        .merge(api::protected(state.clone()))
        .fallback(not_found)
        .layer(DefaultBodyLimit::max(MAX_PUSH_BYTES))
        .layer(CatchPanicLayer::custom(handle_panic))
        .layer(middleware::from_fn(request_id::track_request))
        .with_state(state)
}

/// Opens the data directory and serves until Ctrl-C.
///
/// Built-in TLS is used when `--tls-cert/--tls-key` were supplied; otherwise
/// [`Config::validate`] has already rejected non-loopback binds unless the
/// caller explicitly allowed insecure HTTP.
///
/// # Errors
///
/// Returns an error for an invalid configuration, a database failure, unreadable
/// TLS files, or a listener failure.
pub async fn serve(config: Config) -> anyhow::Result<()> {
    let state = AppState::initialize(config).await?;
    let bind = state.config.bind;
    maintenance::spawn_background(state.pool.clone(), state.config.data_dir.clone());
    tracing::info!(
        %bind,
        tls = state.config.tls.is_some(),
        trust_proxy = state.config.trust_proxy,
        "sync server listening"
    );

    let handle = axum_server::Handle::new();
    spawn_shutdown(handle.clone());
    let service = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();

    if let Some(tls) = &state.config.tls {
        // Ring keeps the build toolchain small and is deliberately pinned over
        // the default provider, which may require a C/CMake toolchain.
        #[allow(deprecated)]
        rustls::crypto::ring::default_provider()
            .install_default()
            .ok();
        let tls_config =
            axum_server::tls_rustls::RustlsConfig::from_pem_file(&tls.cert, &tls.key).await?;
        axum_server::bind_rustls(bind, tls_config)
            .handle(handle)
            .serve(service)
            .await?;
    } else {
        axum_server::bind(bind)
            .handle(handle)
            .serve(service)
            .await?;
    }

    tracing::info!("sync server stopped");
    Ok(())
}

fn spawn_shutdown(handle: axum_server::Handle) {
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};

            let mut terminate = match signal(SignalKind::terminate()) {
                Ok(signal) => signal,
                Err(error) => {
                    tracing::warn!(%error, "failed to listen for SIGTERM");
                    let _ = tokio::signal::ctrl_c().await;
                    tracing::info!("shutdown signal received");
                    handle.graceful_shutdown(Some(Duration::from_secs(10)));
                    return;
                }
            };

            tokio::select! {
                result = tokio::signal::ctrl_c() => {
                    if let Err(error) = result {
                        tracing::warn!(%error, "failed to listen for SIGINT");
                    }
                }
                _ = terminate.recv() => {}
            }
        }

        #[cfg(not(unix))]
        {
            if let Err(error) = tokio::signal::ctrl_c().await {
                tracing::warn!(%error, "failed to listen for Ctrl-C");
            }
        }

        tracing::info!("shutdown signal received");
        handle.graceful_shutdown(Some(Duration::from_secs(10)));
    });
}

async fn not_found() -> ApiError {
    ApiError::NotFound
}

fn handle_panic(payload: Box<dyn Any + Send + 'static>) -> Response {
    use axum::response::IntoResponse;

    let detail = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("non-string panic payload");
    tracing::error!(panic = detail, "request handler panicked");

    ApiError::Internal(anyhow::anyhow!("request handler panicked")).into_response()
}

#[cfg(test)]
mod tests {
    use super::SERVICE_NAME;

    #[test]
    fn service_name_is_stable() {
        assert_eq!(SERVICE_NAME, "lighthouse-sync");
    }
}
