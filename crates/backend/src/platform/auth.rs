//! Local API bearer-token authentication.

use std::{fmt, sync::Arc};

use axum::{
    extract::{Request, State},
    http::header,
    middleware::Next,
    response::Response,
};
use subtle::ConstantTimeEq;

use crate::{AppState, platform::error::AppError};

const TOKEN_BYTES: usize = 32;
const HEALTH_PATH: &str = "/api/health";

/// A 256-bit bearer token generated when the local API starts.
#[derive(Clone)]
pub struct ApiToken(Arc<str>);

impl ApiToken {
    /// Generates a random token encoded as 64 lowercase hexadecimal characters.
    ///
    /// # Errors
    ///
    /// Returns an error when the operating system random source is unavailable.
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut bytes = [0_u8; TOKEN_BYTES];
        getrandom::fill(&mut bytes)?;
        Ok(Self(hex::encode(bytes).into()))
    }

    /// Creates a token from an existing secret.
    ///
    /// This is intended for tests and for hosts that load a token from an
    /// external secret store. Local desktop startup should use [`Self::generate`].
    pub fn from_secret(secret: impl Into<String>) -> Self {
        Self(secret.into().into())
    }

    /// Returns the secret so the desktop host can inject it into the WebView.
    pub fn expose(&self) -> &str {
        &self.0
    }

    fn matches(&self, candidate: &str) -> bool {
        self.0.as_bytes().ct_eq(candidate.as_bytes()).into()
    }
}

impl fmt::Debug for ApiToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ApiToken([REDACTED])")
    }
}

/// Requires a valid `Authorization: Bearer <token>` header.
pub async fn require_auth(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Result<Response, AppError> {
    if request.uri().path() == HEALTH_PATH {
        return Ok(next.run(request).await);
    }

    let authorization = request
        .headers()
        .get(header::AUTHORIZATION)
        .ok_or(AppError::Unauthorized)?
        .to_str()
        .map_err(|_| AppError::Unauthorized)?;

    let (scheme, token) = authorization
        .split_once(' ')
        .ok_or(AppError::Unauthorized)?;
    if !scheme.eq_ignore_ascii_case("bearer")
        || token.is_empty()
        || !state.api_token().matches(token)
    {
        return Err(AppError::Unauthorized);
    }

    Ok(next.run(request).await)
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode},
        middleware,
        routing::get,
    };
    use serde_json::json;
    use tower::ServiceExt;

    use super::*;
    use crate::{
        AppState,
        platform::{config::AppConfig, db::DatabasePool},
    };

    const TEST_TOKEN: &str = "test-token";

    fn protected_router() -> Router {
        let pool = DatabasePool::connect_lazy("sqlite::memory:")
            .expect("in-memory test pool should be configured");
        let state = AppState::with_token(
            AppConfig::default(),
            pool,
            ApiToken::from_secret(TEST_TOKEN),
        );

        Router::new()
            .route("/api/protected", get(|| async { "ok" }))
            .route_layer(middleware::from_fn_with_state(state.clone(), require_auth))
            .with_state(state)
    }

    #[test]
    fn generated_token_is_32_random_bytes_encoded_as_hex() {
        let token = ApiToken::generate().expect("operating system randomness should be available");
        let secret = token.expose();

        assert_eq!(secret.len(), TOKEN_BYTES * 2);
        assert!(secret.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[tokio::test]
    async fn missing_token_returns_unauthorized() {
        let response = protected_router()
            .oneshot(
                Request::builder()
                    .uri("/api/protected")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let body = to_bytes(response.into_body(), 1024)
            .await
            .expect("response body should be readable");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body)
                .expect("response should contain JSON"),
            json!({
                "error": {
                    "code": "unauthorized",
                    "message": "Bearer token is missing or invalid"
                }
            })
        );
    }

    #[tokio::test]
    async fn wrong_token_returns_unauthorized() {
        let response = protected_router()
            .oneshot(
                Request::builder()
                    .uri("/api/protected")
                    .header(header::AUTHORIZATION, "Bearer wrong-token")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn valid_token_reaches_protected_handler() {
        let response = protected_router()
            .oneshot(
                Request::builder()
                    .uri("/api/protected")
                    .header(header::AUTHORIZATION, "Bearer test-token")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn health_route_is_exempt_from_authentication() {
        let pool = DatabasePool::connect_lazy("sqlite::memory:")
            .expect("in-memory test pool should be configured");
        let state = AppState::with_token(
            AppConfig::default(),
            pool,
            ApiToken::from_secret(TEST_TOKEN),
        );
        let app = Router::new()
            .route("/api/health", get(|| async { "ok" }))
            .layer(middleware::from_fn_with_state(state.clone(), require_auth))
            .with_state(state);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        assert_eq!(response.status(), StatusCode::OK);
    }
}
