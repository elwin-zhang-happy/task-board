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

/// Request-scoped identifier available to handlers through request extensions.
#[derive(Clone, Debug)]
pub struct RequestId(pub String);

/// Assigns a request id, records request completion, and adds the id to JSON
/// error bodies.
pub async fn track_request(mut request: Request, next: Next) -> Response {
    let started = Instant::now();
    let method = request.method().clone();
    let path = request.uri().path().to_owned();

    // Accept a client-supplied identifier only when it is a valid UUID; otherwise
    // fall back to a freshly generated UUID v7.
    let incoming_request_id = request
        .headers()
        .get(REQUEST_ID_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| Uuid::parse_str(value).is_ok())
        .map(str::to_owned);
    let request_id = incoming_request_id.unwrap_or_else(|| Uuid::now_v7().to_string());

    request
        .extensions_mut()
        .insert(RequestId(request_id.clone()));

    let span = tracing::info_span!(
        "http_request",
        request_id = %request_id,
        tenant_id = tracing::field::Empty,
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

    // Avoid consuming a body we already know is too large to buffer.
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
            // The original body is gone; replace it with a structured error that
            // still carries the request id instead of returning an empty body.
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
            parts.headers.remove(header::CONTENT_LENGTH);
            parts.headers.remove(header::TRANSFER_ENCODING);
            if let Ok(length) = HeaderValue::from_str(&body_bytes.len().to_string()) {
                parts.headers.insert(header::CONTENT_LENGTH, length);
            }
            parts.headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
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

    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.remove(header::TRANSFER_ENCODING);
    if let Ok(length) = HeaderValue::from_str(&body_bytes.len().to_string()) {
        parts.headers.insert(header::CONTENT_LENGTH, length);
    }

    Response::from_parts(parts, Body::from(body_bytes))
}

#[cfg(test)]
mod tests {
    use axum::{
        Json, Router,
        body::Body,
        http::{Request, StatusCode},
        middleware,
        routing::get,
    };
    use serde_json::json;
    use tower::ServiceExt;

    use super::*;

    fn test_app() -> Router {
        Router::new()
            .route("/ok", get(|| async { "ok" }))
            .route(
                "/fail",
                get(|| async {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({
                            "error": {
                                "code": "bad_request",
                                "message": "bad request"
                            }
                        })),
                    )
                }),
            )
            .layer(middleware::from_fn(track_request))
    }

    async fn response_parts(response: Response) -> (StatusCode, String, Option<String>) {
        let status = response.status();
        let header = response
            .headers()
            .get(REQUEST_ID_HEADER)
            .map(|value| value.to_str().expect("header should be UTF-8").to_owned());
        let body = to_bytes(response.into_body(), MAX_BUFFERED_BODY)
            .await
            .expect("response body should be readable");
        (
            status,
            String::from_utf8(body.to_vec()).expect("body should be UTF-8"),
            header,
        )
    }

    #[tokio::test]
    async fn missing_request_id_generates_uuid_v7_and_embeds_it_in_errors() {
        let response = test_app()
            .oneshot(
                Request::builder()
                    .uri("/fail")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        let (status, body, header) = response_parts(response).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let request_id = header.expect("response should carry a request id");
        let parsed = Uuid::parse_str(&request_id).expect("request id should be a UUID");
        assert_eq!(
            parsed.get_version_num(),
            7,
            "generated id should be UUID v7"
        );

        let payload: serde_json::Value =
            serde_json::from_str(&body).expect("error body should be JSON");
        assert_eq!(
            payload["error"]["request_id"],
            serde_json::Value::String(request_id)
        );
    }

    #[tokio::test]
    async fn incoming_uuid_request_id_is_echoed() {
        let incoming = "018f3f7e-6a8f-7c3b-8f3e-0123456789ab";
        let response = test_app()
            .oneshot(
                Request::builder()
                    .uri("/fail")
                    .header(REQUEST_ID_HEADER, incoming)
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        let (_, body, header) = response_parts(response).await;
        assert_eq!(header.as_deref(), Some(incoming));
        let payload: serde_json::Value =
            serde_json::from_str(&body).expect("error body should be JSON");
        assert_eq!(
            payload["error"]["request_id"],
            serde_json::Value::String(incoming.to_owned())
        );
    }

    #[tokio::test]
    async fn invalid_request_id_is_replaced_with_generated_uuid() {
        let response = test_app()
            .oneshot(
                Request::builder()
                    .uri("/fail")
                    .header(REQUEST_ID_HEADER, "not-a-uuid")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        let (_, body, header) = response_parts(response).await;
        let request_id = header.expect("response should carry a request id");
        assert_ne!(request_id, "not-a-uuid");
        assert!(Uuid::parse_str(&request_id).is_ok());
        let payload: serde_json::Value =
            serde_json::from_str(&body).expect("error body should be JSON");
        assert_eq!(
            payload["error"]["request_id"],
            serde_json::Value::String(request_id)
        );
    }

    #[tokio::test]
    async fn successful_response_gets_header_without_changing_body() {
        let response = test_app()
            .oneshot(
                Request::builder()
                    .uri("/ok")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        let (status, body, header) = response_parts(response).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "ok");
        assert!(Uuid::parse_str(&header.expect("response should carry a request id")).is_ok());
    }
}
