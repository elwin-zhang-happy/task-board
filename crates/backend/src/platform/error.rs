//! Common backend error boundary.

use std::collections::BTreeMap;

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

    /// The request body or query string could not be parsed.
    #[error("{0}")]
    BadRequest(String),

    /// One or more request fields failed validation.
    #[error("validation failed")]
    Validation {
        /// Field name to machine-readable error code.
        fields: BTreeMap<String, String>,
    },

    /// The issue was modified after the client last read it.
    #[error("issue was modified by another request")]
    RevisionConflict,

    /// The requested anchor is no longer adjacent, so the position is stale.
    #[error("issue position is stale")]
    PositionConflict,

    /// The request did not include the tenant header.
    #[error("X-Tenant-ID header is required")]
    TenantRequired,

    /// The tenant header was not a valid tenant UUID.
    #[error("X-Tenant-ID header is invalid")]
    InvalidTenantHeader,

    /// The requested tenant does not exist.
    #[error("tenant not found")]
    TenantNotFound,

    /// A tenant-scoped resource is in a state that forbids the request.
    #[error("{message}")]
    Conflict {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable explanation.
        message: &'static str,
    },

    /// A tenant-scoped resource does not exist.
    #[error("{resource} not found")]
    NotFound { resource: &'static str },

    /// The endpoint exists but its implementation lands in a later milestone.
    #[error("{message}")]
    NotWired { message: &'static str },

    /// An external service (the sync hub) could not satisfy the request.
    #[error("sync server request failed: {message}")]
    Upstream { message: String },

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
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, "bad_request", message.as_str()),
            Self::Validation { .. } => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "validation_failed",
                "Validation failed",
            ),
            Self::RevisionConflict => (
                StatusCode::CONFLICT,
                "revision_conflict",
                "Issue was modified by another request",
            ),
            Self::PositionConflict => (
                StatusCode::CONFLICT,
                "position_conflict",
                "Issue position is stale; refresh the board and retry",
            ),
            Self::Conflict { code, message } => (StatusCode::CONFLICT, *code, *message),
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
            Self::NotWired { message } => (StatusCode::NOT_IMPLEMENTED, "not_wired", *message),
            Self::Upstream { message } => (
                StatusCode::BAD_GATEWAY,
                "sync_unavailable",
                message.as_str(),
            ),
            Self::Database(_) | Self::Unexpected(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "Internal server error",
            ),
        };

        if status.is_server_error() {
            // Debug keeps the underlying sqlx/anyhow source, which Display drops.
            tracing::error!(error = ?self, "request failed");
        } else {
            tracing::debug!(%status, code, "request rejected");
        }

        let mut error = json!({
            "code": code,
            "message": message
        });
        if let Self::Validation { fields } = &self {
            error["fields"] = json!(fields);
        }

        (status, Json(json!({ "error": error }))).into_response()
    }
}
