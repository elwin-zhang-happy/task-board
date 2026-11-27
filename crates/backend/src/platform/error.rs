//! Common backend error boundary.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;
use thiserror::Error;

/// Errors that can cross the HTTP boundary.
#[derive(Debug, Error)]
pub enum AppError {
    /// The request did not include a valid bearer token.
    #[error("bearer token is missing or invalid")]
    Unauthorized,

    /// The request did not include the tenant header.
    #[error("X-Tenant-ID header is required")]
    TenantRequired,

    /// The tenant header was not a valid tenant UUID.
    #[error("X-Tenant-ID header is invalid")]
    InvalidTenantHeader,

    /// The requested tenant does not exist.
    #[error("tenant not found")]
    TenantNotFound,

    /// A tenant-scoped resource does not exist.
    #[error("{resource} not found")]
    NotFound { resource: &'static str },

    /// A database operation failed.
    #[error("database operation failed")]
    Database(#[from] sqlx::Error),

    /// An unexpected application failure occurred.
    #[error(transparent)]
    Unexpected(#[from] anyhow::Error),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code, message) = match &self {
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "Bearer token is missing or invalid",
            ),
            Self::TenantRequired => (
                StatusCode::BAD_REQUEST,
                "tenant_required",
                "X-Tenant-ID header is required",
            ),
            Self::InvalidTenantHeader => (
                StatusCode::BAD_REQUEST,
                "bad_request",
                "X-Tenant-ID header must be a valid UUID",
            ),
            Self::TenantNotFound => (
                StatusCode::NOT_FOUND,
                "tenant_not_found",
                "Tenant not found",
            ),
            Self::NotFound { .. } => (StatusCode::NOT_FOUND, "not_found", "Resource not found"),
            Self::Database(_) | Self::Unexpected(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "Internal server error",
            ),
        };

        if status.is_server_error() {
            tracing::error!(error = %self, "request failed");
        } else {
            tracing::debug!(%status, code, "request rejected");
        }

        (
            status,
            Json(json!({
                "error": {
                    "code": code,
                    "message": message
                }
            })),
        )
            .into_response()
    }
}
