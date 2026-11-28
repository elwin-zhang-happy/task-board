//! HTTP routes for system metadata.

use axum::{
    Json, Router,
    extract::{Extension, State},
    routing::get,
};
use serde::Serialize;

use super::PRIORITIES;
use crate::{
    AppState,
    modules::meta::repo::{self, StatusDefinition, TenantInfo},
    platform::{error::AppError, tenant::TenantId},
};

/// Response body for `GET /api/meta`.
#[derive(Debug, Serialize)]
pub struct MetaResponse {
    /// Active tenant.
    pub tenant: TenantInfo,
    /// Workflow statuses in board order.
    pub statuses: Vec<StatusDefinition>,
    /// Accepted priority names.
    pub priorities: Vec<&'static str>,
}

/// Returns the metadata routes.
pub fn routes() -> Router<AppState> {
    Router::new().route("/api/meta", get(get_meta))
}

/// Reads the active tenant, its workflow statuses, and the priority names.
///
/// This endpoint is read-only; it calls the repository directly rather than
/// introducing a service layer for a single query.
async fn get_meta(
    State(state): State<AppState>,
    Extension(tenant_id): Extension<TenantId>,
) -> Result<Json<MetaResponse>, AppError> {
    let tenant = repo::get_tenant(&state.pool, tenant_id)
        .await?
        .ok_or(AppError::TenantNotFound)?;
    let statuses = repo::list_statuses(&state.pool, tenant_id).await?;

    Ok(Json(MetaResponse {
        tenant,
        statuses,
        priorities: PRIORITIES.to_vec(),
    }))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    use crate::{
        platform::tenant::LOCAL_TENANT_ID,
        test_support::{request, request_raw, send, state},
    };

    #[tokio::test]
    async fn meta_returns_tenant_statuses_and_priorities() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, payload) = send(
            app.clone(),
            request(Method::GET, "/api/meta", LOCAL_TENANT_ID, None),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["tenant"]["id"], LOCAL_TENANT_ID.to_string());
        assert_eq!(payload["tenant"]["name"], "Local");

        let statuses = payload["statuses"]
            .as_array()
            .expect("statuses should be an array");
        assert_eq!(statuses.len(), 7);
        let keys = statuses
            .iter()
            .map(|status| {
                status["key"]
                    .as_str()
                    .expect("status key should be a string")
            })
            .collect::<Vec<_>>();
        assert_eq!(
            keys,
            [
                "backlog",
                "todo",
                "in_progress",
                "in_review",
                "done",
                "blocked",
                "cancelled"
            ]
        );
        assert!(
            statuses
                .iter()
                .all(|status| status["is_system"] == json!(true))
        );

        assert_eq!(
            payload["priorities"],
            json!(["urgent", "high", "medium", "low", "none"])
        );
    }

    #[tokio::test]
    async fn meta_requires_tenant_header() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let request = request_raw(Method::GET, "/api/meta", None, None, Vec::new());
        let (status, payload) = send(app, request).await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(payload["error"]["code"], "tenant_required");
    }
}
