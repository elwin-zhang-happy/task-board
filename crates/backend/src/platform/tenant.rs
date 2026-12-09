//! Tenant identity and request-scoped tenant validation.

use std::{fmt, str::FromStr};

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::Response,
};
use serde::{Deserialize, Serialize};
use sqlx::query_scalar::query_scalar;
use uuid::Uuid;

use crate::{
    AppState,
    platform::{db::DatabasePool, error::AppError},
};

const HEALTH_PATH: &str = "/api/health";

/// Header used by the local desktop mode to identify the active tenant.
pub const TENANT_HEADER: &str = "x-tenant-id";

/// Stable tenant identifier used by single-tenant local installations.
pub const LOCAL_TENANT_ID: TenantId = TenantId(Uuid::from_u128(1));

/// Newtype that keeps tenant identity distinct from other UUID values.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(transparent)]
pub struct TenantId(pub Uuid);

impl TenantId {
    /// Returns the UUID inside the tenant identifier.
    pub const fn into_inner(self) -> Uuid {
        self.0
    }
}

impl fmt::Display for TenantId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for TenantId {
    type Err = uuid::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(value).map(Self)
    }
}

/// Returns whether a tenant row exists for the supplied identifier.
pub async fn tenant_exists(pool: &DatabasePool, tenant: TenantId) -> Result<bool, sqlx::Error> {
    let row = query_scalar::<_, i64>("SELECT 1 FROM tenant WHERE id = ?1")
        .bind(tenant.to_string())
        .fetch_optional(pool)
        .await?;
    Ok(row.is_some())
}

/// Validates `X-Tenant-ID`, verifies that the tenant exists, and inserts the
/// resulting [`TenantId`] into request extensions.
pub async fn require_tenant(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, AppError> {
    if request.uri().path() == HEALTH_PATH {
        return Ok(next.run(request).await);
    }

    let tenant_header = request
        .headers()
        .get(TENANT_HEADER)
        .ok_or(AppError::TenantRequired)?;
    let tenant = tenant_header
        .to_str()
        .map_err(|_| AppError::InvalidTenantHeader)?
        .trim()
        .parse::<TenantId>()
        .map_err(|_| AppError::InvalidTenantHeader)?;

    if !tenant_exists(state.pool(), tenant).await? {
        return Err(AppError::TenantNotFound);
    }

    tracing::Span::current().record("tenant_id", tracing::field::display(tenant));

    request.extensions_mut().insert(tenant);
    Ok(next.run(request).await)
}

#[cfg(test)]
mod tests {
    use axum::{
        Json, Router,
        body::{Body, to_bytes},
        extract::{Extension, Path, State},
        http::{Request, StatusCode},
        middleware,
        routing::get,
    };
    use serde_json::json;
    use sqlx::query::query;
    use tempfile::TempDir;
    use tower::ServiceExt;

    use super::*;
    use crate::platform::auth::ApiToken;

    async fn protected_router() -> (TempDir, DatabasePool, Router) {
        let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
        let database_path = temp_dir.path().join("lighthouse-task-board.db");
        let database_url = format!("sqlite://{}", database_path.display());
        let pool = crate::platform::db::initialize_database(&database_url)
            .await
            .expect("database should initialize");
        let state = AppState::with_token(
            crate::platform::config::AppConfig::default(),
            pool.clone(),
            ApiToken::from_secret("test-token"),
        );

        let app = Router::new()
            .route("/api/protected", get(read_tenant))
            .route("/api/issues/{id}", get(read_issue))
            .route_layer(middleware::from_fn_with_state(
                state.clone(),
                require_tenant,
            ))
            .with_state(state);

        (temp_dir, pool, app)
    }

    async fn read_tenant(Extension(tenant): Extension<TenantId>) -> Json<serde_json::Value> {
        Json(json!({ "tenant_id": tenant.to_string() }))
    }

    async fn read_issue(
        State(state): State<AppState>,
        Extension(tenant): Extension<TenantId>,
        Path(id): Path<String>,
    ) -> Result<Json<serde_json::Value>, AppError> {
        let exists = query_scalar::<_, i64>("SELECT 1 FROM issue WHERE tenant_id = ?1 AND id = ?2")
            .bind(tenant.to_string())
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .is_some();

        if !exists {
            return Err(AppError::NotFound { resource: "issue" });
        }

        Ok(Json(json!({ "id": id })))
    }

    #[tokio::test]
    async fn local_tenant_has_stable_seed_uuid() {
        assert_eq!(
            LOCAL_TENANT_ID.to_string(),
            "00000000-0000-0000-0000-000000000001"
        );
        assert_eq!(
            "00000000-0000-0000-0000-000000000001"
                .parse::<TenantId>()
                .expect("seed UUID should parse"),
            LOCAL_TENANT_ID
        );
    }

    #[tokio::test]
    async fn missing_tenant_header_returns_tenant_required() {
        let (_temp_dir, _pool, app) = protected_router().await;
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/protected")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = to_bytes(response.into_body(), 1024)
            .await
            .expect("response body should be readable");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body)
                .expect("response should contain JSON"),
            json!({
                "error": {
                    "code": "tenant_required",
                    "message": "X-Tenant-ID header is required"
                }
            })
        );
    }

    #[tokio::test]
    async fn unknown_tenant_returns_tenant_not_found() {
        let (_temp_dir, _pool, app) = protected_router().await;
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/protected")
                    .header(TENANT_HEADER, "00000000-0000-0000-0000-000000000002")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = to_bytes(response.into_body(), 1024)
            .await
            .expect("response body should be readable");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body)
                .expect("response should contain JSON"),
            json!({
                "error": {
                    "code": "tenant_not_found",
                    "message": "Tenant not found"
                }
            })
        );
    }

    #[tokio::test]
    async fn valid_tenant_is_added_to_request_extensions() {
        let (_temp_dir, _pool, app) = protected_router().await;
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/protected")
                    .header(TENANT_HEADER, LOCAL_TENANT_ID.to_string())
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024)
            .await
            .expect("response body should be readable");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body)
                .expect("response should contain JSON"),
            json!({ "tenant_id": LOCAL_TENANT_ID.to_string() })
        );
    }

    #[tokio::test]
    async fn malformed_tenant_header_returns_bad_request() {
        let (_temp_dir, _pool, app) = protected_router().await;
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/protected")
                    .header(TENANT_HEADER, "not-a-uuid")
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn accessing_another_tenants_issue_returns_not_found() {
        let (_temp_dir, pool, app) = protected_router().await;
        let now = "2026-11-27T00:00:00Z";

        query("INSERT INTO tenant (id, name, created_at) VALUES (?1, 'Other', ?2)")
            .bind("00000000-0000-0000-0000-000000000002")
            .bind(now)
            .execute(&pool)
            .await
            .expect("other tenant should be inserted");
        query(
            "INSERT INTO project (id, tenant_id, name, color, is_default, created_at)
             VALUES ('project-other', '00000000-0000-0000-0000-000000000002', 'Other',
                     '#64748b', 1, ?1)",
        )
        .bind(now)
        .execute(&pool)
        .await
        .expect("other tenant project should be inserted");
        query(
            "INSERT INTO issue (id, tenant_id, number, title, status, position, project_id, created_at, updated_at)
             VALUES ('other-issue', '00000000-0000-0000-0000-000000000002', 1, 'Other issue', 'backlog', 1024, 'project-other', ?1, ?1)",
        )
        .bind(now)
        .execute(&pool)
        .await
        .expect("other tenant issue should be inserted");

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/issues/other-issue")
                    .header(TENANT_HEADER, LOCAL_TENANT_ID.to_string())
                    .body(Body::empty())
                    .expect("request should be valid"),
            )
            .await
            .expect("request should complete");

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = to_bytes(response.into_body(), 1024)
            .await
            .expect("response body should be readable");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body)
                .expect("response should contain JSON"),
            json!({
                "error": {
                    "code": "not_found",
                    "message": "Resource not found"
                }
            })
        );

        pool.close().await;
    }
}
