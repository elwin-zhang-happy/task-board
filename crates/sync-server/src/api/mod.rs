//! Route assembly for the public health check and protected sync routes.

pub mod ack;
pub mod bootstrap;
pub mod device;
pub mod entity;
pub mod events;
pub mod health;
pub mod info;
pub mod numbers;
pub mod pull;
pub mod push;
pub mod shared;
pub mod snapshot;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    middleware,
    routing::{get, patch, post},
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
        .route("/api/sync/push", post(push::push))
        .route("/api/sync/pull", get(pull::pull))
        .route("/api/sync/ack", post(ack::ack))
        .route("/api/sync/entity", get(entity::entity))
        .route("/api/sync/numbers/reserve", post(numbers::reserve))
        .route("/api/sync/snapshot", get(snapshot::snapshot))
        .route("/api/sync/events", get(events::events))
        .route(
            "/api/sync/bootstrap",
            // Bootstrap streams NDJSON and enforces this limit itself; the
            // router-wide 4 MiB push budget must not apply to the import.
            post(bootstrap::bootstrap).layer(DefaultBodyLimit::max(bootstrap::MAX_BOOTSTRAP_BYTES)),
        )
        .route_layer(middleware::from_fn_with_state(state, require_auth))
}
