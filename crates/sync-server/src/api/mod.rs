//! Route assembly for the public health check and protected sync routes.

pub mod device;
pub mod health;
pub mod info;

use axum::{
    Router, middleware,
    routing::{get, patch},
};

use crate::{auth::require_auth, state::AppState};

/// Routes that do not require a device key.
pub fn public() -> Router<AppState> {
    Router::new().route("/api/health", get(health::health))
}

/// Routes that require a valid device key.
pub fn protected(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/api/sync/info", get(info::info))
        .route("/api/sync/device", patch(device::update_device))
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
