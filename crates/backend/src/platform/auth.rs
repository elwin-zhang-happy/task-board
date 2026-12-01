//! Local API bearer-token authentication.

use std::{fmt, io::Write, path::Path, sync::Arc};

use anyhow::Context;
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
    /// external secret store. Desktop and standalone startup use
    /// [`Self::load_or_create`].
    pub fn from_secret(secret: impl Into<String>) -> Self {
        Self(secret.into().into())
    }

    /// Loads a token from `path`, creating a new token file when it is missing
    /// or empty. On Unix the file is kept owner-only (0600).
    ///
    /// The desktop app and the standalone server use this so the token survives
    /// restarts and local agents can find it, without writing it to the logs.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read or written, or when the
    /// operating system random source is unavailable.
    pub fn load_or_create(path: &Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(contents) => {
                let secret = contents.trim();
                if !secret.is_empty() {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                            .with_context(|| {
                                format!("failed to secure API token file {}", path.display())
                            })?;
                    }
                    return Ok(Self::from_secret(secret));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err::<Self, _>(error)
                    .with_context(|| format!("failed to read API token file {}", path.display()));
            }
        }

        let token = Self::generate()
            .map_err(|error| anyhow::anyhow!("failed to generate API token: {error}"))?;

        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("failed to create API token directory {}", parent.display())
            })?;
        }

        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }

        let mut file = options
            .open(path)
            .with_context(|| format!("failed to create API token file {}", path.display()))?;
        file.write_all(token.expose().as_bytes())
            .and_then(|()| file.write_all(b"\n"))
            .with_context(|| format!("failed to write API token file {}", path.display()))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("failed to secure API token file {}", path.display()))?;
        }

        Ok(token)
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

    #[test]
    fn token_file_is_created_owner_only_and_reused() {
        let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
        let path = temp_dir.path().join("api-token");

        let first = ApiToken::load_or_create(&path).expect("token file should be created");
        assert_eq!(
            std::fs::read_to_string(&path)
                .expect("token file should be readable")
                .trim(),
            first.expose()
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path)
                .expect("token file metadata should be readable")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let second = ApiToken::load_or_create(&path).expect("existing token file should load");
        assert_eq!(second.expose(), first.expose());
    }

    #[test]
    fn empty_token_file_is_replaced() {
        let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
        let path = temp_dir.path().join("api-token");
        std::fs::write(&path, "  \n").expect("empty token file should be written");

        let token = ApiToken::load_or_create(&path).expect("empty token file should be replaced");
        assert_eq!(
            std::fs::read_to_string(&path)
                .expect("token file should be readable")
                .trim(),
            token.expose()
        );
    }

    #[cfg(unix)]
    #[test]
    fn existing_token_file_permissions_are_tightened() {
        use std::os::unix::fs::PermissionsExt;

        let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
        let path = temp_dir.path().join("api-token");
        std::fs::write(&path, "existing-token\n").expect("token file should be written");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
            .expect("permissive mode should be set");

        let token = ApiToken::load_or_create(&path).expect("existing token should load");
        assert_eq!(token.expose(), "existing-token");

        let mode = std::fs::metadata(&path)
            .expect("token file metadata should be readable")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
