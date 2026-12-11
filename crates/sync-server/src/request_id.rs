//! Request identifiers and per-request completion logging.

use std::time::Instant;

use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::{HeaderName, HeaderValue, header},
    middleware::Next,
    response::Response,
};
use tracing::Instrument;
use uuid::Uuid;

/// Header used to accept and return the per-request identifier.
pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// Largest error body the middleware will buffer to inject the request id.
const MAX_BUFFERED_BODY: usize = 1024 * 1024;

/// Assigns a request id, logs completion, and adds the id to JSON error bodies.
pub async fn track_request(request: Request, next: Next) -> Response {
    let started = Instant::now();
    let method = request.method().clone();
    let path = request.uri().path().to_owned();

    let incoming_request_id = request
        .headers()
        .get(REQUEST_ID_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| Uuid::parse_str(value).is_ok())
        .map(str::to_owned);
    let request_id = incoming_request_id.unwrap_or_else(|| Uuid::now_v7().to_string());

    let span = tracing::info_span!(
        "http_request",
        request_id = %request_id,
        method = %method,
        path = %path,
    );

    let response = next.run(request).instrument(span.clone()).await;
    let status = response.status();
    let response = attach_request_id(response, &request_id).await;

    span.in_scope(|| {
        tracing::info!(
            status = status.as_u16(),
            duration_ms = started.elapsed().as_millis() as u64,
            "request completed"
        );
    });

    response
}

async fn attach_request_id(response: Response, request_id: &str) -> Response {
    let mut response = inject_error_request_id(response, request_id).await;

    if let Ok(value) = HeaderValue::from_str(request_id) {
        response
            .headers_mut()
            .insert(HeaderName::from_static(REQUEST_ID_HEADER), value);
    }

    response
}

async fn inject_error_request_id(response: Response, request_id: &str) -> Response {
    if !response.status().is_client_error() && !response.status().is_server_error() {
        return response;
    }

    let (mut parts, body) = response.into_parts();

    let declared_too_large = parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .is_some_and(|length| length > MAX_BUFFERED_BODY);
    if declared_too_large {
        return Response::from_parts(parts, body);
    }

    let bytes = match to_bytes(body, MAX_BUFFERED_BODY).await {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(%error, "error response body could not be buffered");
            let code = if parts.status.is_client_error() {
                "bad_request"
            } else {
                "internal"
            };
            let message = if parts.status.is_client_error() {
                "Request failed"
            } else {
                "Internal server error"
            };
            let fallback = serde_json::json!({
                "error": {
                    "code": code,
                    "message": message,
                    "request_id": request_id
                }
            });
            let body_bytes = serde_json::to_vec(&fallback).unwrap_or_default();
            replace_body(&mut parts, body_bytes.clone());
            return Response::from_parts(parts, Body::from(body_bytes));
        }
    };

    let mut value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(_) => return Response::from_parts(parts, Body::from(bytes)),
    };

    let Some(serde_json::Value::Object(error)) = value.get_mut("error") else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    error.insert(
        "request_id".to_owned(),
        serde_json::Value::String(request_id.to_owned()),
    );

    let body_bytes = match serde_json::to_vec(&value) {
        Ok(body_bytes) => body_bytes,
        Err(_) => return Response::from_parts(parts, Body::from(bytes)),
    };

    replace_body(&mut parts, body_bytes.clone());
    Response::from_parts(parts, Body::from(body_bytes))
}

fn replace_body(parts: &mut axum::http::response::Parts, body_bytes: Vec<u8>) {
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.remove(header::TRANSFER_ENCODING);
    if let Ok(length) = HeaderValue::from_str(&body_bytes.len().to_string()) {
        parts.headers.insert(header::CONTENT_LENGTH, length);
    }
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
}
