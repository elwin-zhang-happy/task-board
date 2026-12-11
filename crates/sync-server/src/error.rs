//! HTTP error boundary with the frozen `{"error":{...}}` body.

use std::collections::BTreeMap;

use axum::{
    Json,
    extract::rejection::JsonRejection,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use lighthouse_task_board_sync_core::protocol::{ApiErrorBody, ApiErrorDetail, error_code};
use serde_json::Value;
use thiserror::Error;

/// Errors that can cross the HTTP boundary.
///
/// Messages are written for clients; database and unexpected errors are
/// logged with their source but never exposed in the response body.
#[derive(Debug, Error)]
pub enum ApiError {
    #[error("{0}")]
    BadRequest(String),

    #[error("a valid device key is required")]
    Unauthorized,

    #[error("this device has been revoked")]
    DeviceRevoked,

    #[error("too many authentication failures; retry later")]
    RateLimited,

    #[error("request body is too large")]
    PayloadTooLarge,

    #[error("invalid document")]
    InvalidDocument { fields: BTreeMap<String, Value> },

    #[error("cursor is older than the pruned history; take a snapshot")]
    ResetRequired { pruned_through: u64, latest: u64 },

    #[error("this workspace already contains data")]
    WorkspaceInitialized,

    #[error("{message}")]
    Conflict { code: &'static str, message: String },

    #[error("unsupported sync protocol version")]
    ProtocolMismatch,

    #[error("resource not found")]
    NotFound,

    #[error("database operation failed")]
    Database(#[from] sqlx::Error),

    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

impl ApiError {
    /// Converts an extractor rejection into the shared JSON error contract.
    pub fn from_json_rejection(rejection: JsonRejection) -> Self {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            Self::PayloadTooLarge
        } else {
            Self::BadRequest("request body is missing or not valid JSON".to_owned())
        }
    }

    /// Builds a 422 with one field-level message.
    pub fn invalid_field(field: &str, message: &str) -> Self {
        Self::InvalidDocument {
            fields: BTreeMap::from([(field.to_owned(), Value::String(message.to_owned()))]),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message, fields) = match &self {
            Self::BadRequest(message) => (
                StatusCode::BAD_REQUEST,
                error_code::BAD_REQUEST,
                message.clone(),
                BTreeMap::new(),
            ),
            Self::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                error_code::UNAUTHORIZED,
                "a valid device key is required".to_owned(),
                BTreeMap::new(),
            ),
            Self::DeviceRevoked => (
                StatusCode::UNAUTHORIZED,
                error_code::DEVICE_REVOKED,
                "this device has been revoked".to_owned(),
                BTreeMap::new(),
            ),
            Self::RateLimited => (
                StatusCode::TOO_MANY_REQUESTS,
                error_code::RATE_LIMITED,
                "too many authentication failures; retry later".to_owned(),
                BTreeMap::new(),
            ),
            Self::PayloadTooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                error_code::PAYLOAD_TOO_LARGE,
                "request body is too large".to_owned(),
                BTreeMap::new(),
            ),
            Self::InvalidDocument { fields } => (
                StatusCode::UNPROCESSABLE_ENTITY,
                error_code::INVALID_DOCUMENT,
                "invalid document".to_owned(),
                fields.clone(),
            ),
            Self::ResetRequired {
                pruned_through,
                latest,
            } => (
                StatusCode::CONFLICT,
                error_code::RESET_REQUIRED,
                "cursor is older than the pruned history; take a snapshot".to_owned(),
                BTreeMap::from([
                    ("pruned_through".to_owned(), Value::from(*pruned_through)),
                    ("latest".to_owned(), Value::from(*latest)),
                ]),
            ),
            Self::WorkspaceInitialized => (
                StatusCode::CONFLICT,
                error_code::WORKSPACE_INITIALIZED,
                "this workspace already contains data".to_owned(),
                BTreeMap::new(),
            ),
            Self::Conflict { code, message } => (
                StatusCode::CONFLICT,
                *code,
                message.clone(),
                BTreeMap::new(),
            ),
            Self::ProtocolMismatch => (
                StatusCode::UPGRADE_REQUIRED,
                error_code::PROTOCOL_MISMATCH,
                "unsupported sync protocol version".to_owned(),
                BTreeMap::new(),
            ),
            Self::NotFound => (
                StatusCode::NOT_FOUND,
                "not_found",
                "resource not found".to_owned(),
                BTreeMap::new(),
            ),
            Self::Database(error) => {
                tracing::error!(error = ?error, "database operation failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    error_code::INTERNAL,
                    "internal server error".to_owned(),
                    BTreeMap::new(),
                )
            }
            Self::Internal(error) => {
                tracing::error!(error = ?error, "request failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    error_code::INTERNAL,
                    "internal server error".to_owned(),
                    BTreeMap::new(),
                )
            }
        };

        if status.is_client_error() && !matches!(self, Self::Database(_) | Self::Internal(_)) {
            tracing::debug!(%status, code, "request rejected");
        }

        let body = ApiErrorBody {
            error: ApiErrorDetail {
                code: code.to_owned(),
                message,
                request_id: None,
                fields,
            },
        };
        (status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_errors_use_the_document_code() {
        let error = ApiError::invalid_field("name", "must not be empty");
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
}
