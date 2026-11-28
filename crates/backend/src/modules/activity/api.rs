//! HTTP routes for the issue activity log.

use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    routing::get,
};

use crate::{
    AppState,
    modules::activity::{dto::ActivityList, service},
    platform::{error::AppError, tenant::TenantId},
};

/// Returns the activity routes.
pub fn routes() -> Router<AppState> {
    Router::new().route("/api/issues/{id}/activity", get(list))
}

async fn list(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<ActivityList>, AppError> {
    Ok(Json(service::list(&state, tenant, &id).await?))
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        http::{Method, StatusCode},
    };
    use serde_json::{Value, json};
    use sqlx::query::query;
    use uuid::Uuid;

    use super::*;
    use crate::{
        platform::tenant::LOCAL_TENANT_ID,
        test_support::{request, send, state},
    };

    const TENANT2: TenantId = TenantId(Uuid::from_u128(2));

    async fn add_tenant(state: &AppState, tenant: TenantId) {
        query(
            "INSERT OR IGNORE INTO tenant (id, name, created_at) \
             VALUES (?, 'Other', '2026-11-27T00:00:00Z')",
        )
        .bind(tenant.to_string())
        .execute(&state.pool)
        .await
        .expect("tenant should be inserted");
    }

    async fn create_issue(app: &Router, tenant: TenantId, body: Value) -> String {
        let (status, created) = send(
            app.clone(),
            request(Method::POST, "/api/issues", tenant, Some(body)),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        created["id"]
            .as_str()
            .expect("created issue should have an id")
            .to_owned()
    }

    async fn list_activity(app: &Router, tenant: TenantId, issue_id: &str) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::GET,
                &format!("/api/issues/{issue_id}/activity"),
                tenant,
                None,
            ),
        )
        .await
    }

    async fn patch_issue(
        app: &Router,
        tenant: TenantId,
        issue_id: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::PATCH,
                &format!("/api/issues/{issue_id}"),
                tenant,
                Some(body),
            ),
        )
        .await
    }

    #[tokio::test]
    async fn records_created_updated_moved_and_archived_activity() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let issue_id = create_issue(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Task", "priority": "low" }),
        )
        .await;

        let (status, _) = patch_issue(
            &app,
            LOCAL_TENANT_ID,
            &issue_id,
            json!({ "title": "Renamed", "priority": "high", "due_date": "2026-12-01" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, _) = send(
            app.clone(),
            request(
                Method::POST,
                &format!("/api/issues/{issue_id}/move"),
                LOCAL_TENANT_ID,
                Some(json!({ "status": "todo", "before_id": null, "after_id": null })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, _) = send(
            app.clone(),
            request(
                Method::DELETE,
                &format!("/api/issues/{issue_id}"),
                LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, activity) = list_activity(&app, LOCAL_TENANT_ID, &issue_id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(activity["total"], json!(4));
        let items = activity["items"]
            .as_array()
            .expect("activity items should be an array");

        assert_eq!(items[0]["kind"], "created");
        assert_eq!(items[0]["payload"]["status"], "backlog");
        assert_eq!(items[0]["payload"]["priority"], "low");

        assert_eq!(items[1]["kind"], "updated");
        let changes = items[1]["payload"]["changes"]
            .as_array()
            .expect("changes should be an array");
        let fields = changes
            .iter()
            .map(|change| change["field"].as_str().expect("field name"))
            .collect::<Vec<_>>();
        assert_eq!(fields, ["title", "priority", "due_date"]);
        assert_eq!(changes[1]["from"], "low");
        assert_eq!(changes[1]["to"], "high");
        assert_eq!(changes[2]["from"], Value::Null);
        assert_eq!(changes[2]["to"], "2026-12-01");

        assert_eq!(items[2]["kind"], "moved");
        assert_eq!(items[2]["payload"]["from"], "backlog");
        assert_eq!(items[2]["payload"]["to"], "todo");

        assert_eq!(items[3]["kind"], "archived");
    }

    #[tokio::test]
    async fn a_no_op_update_adds_no_activity() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let issue_id = create_issue(&app, LOCAL_TENANT_ID, json!({ "title": "Task" })).await;

        let (status, _) =
            patch_issue(&app, LOCAL_TENANT_ID, &issue_id, json!({ "title": "Task" })).await;
        assert_eq!(status, StatusCode::OK);

        let (_, activity) = list_activity(&app, LOCAL_TENANT_ID, &issue_id).await;
        assert_eq!(activity["total"], json!(1));
        assert_eq!(activity["items"][0]["kind"], "created");
    }

    #[tokio::test]
    async fn unknown_and_cross_tenant_issues_return_not_found() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());
        add_tenant(&state, TENANT2).await;

        let (status, _) = list_activity(&app, LOCAL_TENANT_ID, &Uuid::now_v7().to_string()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let issue_id = create_issue(&app, LOCAL_TENANT_ID, json!({ "title": "Private" })).await;
        let (status, _) = list_activity(&app, TENANT2, &issue_id).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn activity_with_the_same_timestamp_sorts_by_id() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());
        let issue_id = create_issue(&app, LOCAL_TENANT_ID, json!({ "title": "Task" })).await;

        for id in ["activity-a", "activity-b"] {
            query(
                "INSERT INTO issue_activity (id, tenant_id, issue_id, kind, payload, created_at) \
                 VALUES (?, ?, ?, 'created', '{}', ?)",
            )
            .bind(id)
            .bind(LOCAL_TENANT_ID.to_string())
            .bind(&issue_id)
            .bind("2026-01-01T00:00:00Z")
            .execute(&state.pool)
            .await
            .expect("activity should be inserted");
        }

        let (_, activity) = list_activity(&app, LOCAL_TENANT_ID, &issue_id).await;
        let items = activity["items"]
            .as_array()
            .expect("activity items should be an array");
        assert_eq!(items[0]["id"], "activity-a");
        assert_eq!(items[1]["id"], "activity-b");
    }
}
