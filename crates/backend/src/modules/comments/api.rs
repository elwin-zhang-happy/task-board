//! HTTP routes for issue comments.

use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    http::StatusCode,
    routing::{get, patch},
};

use crate::{
    AppState,
    modules::comments::{
        dto::{Comment, CommentList, CreateComment, UpdateComment},
        service,
    },
    platform::{error::AppError, extract::ApiJson, tenant::TenantId},
};

/// Returns the comment routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/issues/{id}/comments", get(list).post(create))
        .route("/api/comments/{id}", patch(update).delete(delete))
}

async fn list(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<CommentList>, AppError> {
    Ok(Json(service::list(&state, tenant, &id).await?))
}

async fn create(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<CreateComment>,
) -> Result<(StatusCode, Json<Comment>), AppError> {
    let comment = service::create(&state, tenant, &id, input).await?;
    Ok((StatusCode::CREATED, Json(comment)))
}

async fn update(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<UpdateComment>,
) -> Result<Json<Comment>, AppError> {
    Ok(Json(service::update(&state, tenant, &id, input).await?))
}

async fn delete(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<Comment>, AppError> {
    Ok(Json(service::delete(&state, tenant, &id).await?))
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

    async fn create_issue(app: &Router, tenant: TenantId, title: &str) -> String {
        let (status, body) = send(
            app.clone(),
            request(
                Method::POST,
                "/api/issues",
                tenant,
                Some(json!({ "title": title })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        body["id"]
            .as_str()
            .expect("created issue should have an id")
            .to_owned()
    }

    async fn add_comment(
        app: &Router,
        tenant: TenantId,
        issue_id: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::POST,
                &format!("/api/issues/{issue_id}/comments"),
                tenant,
                Some(body),
            ),
        )
        .await
    }

    async fn list_comments(app: &Router, tenant: TenantId, issue_id: &str) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::GET,
                &format!("/api/issues/{issue_id}/comments"),
                tenant,
                None,
            ),
        )
        .await
    }

    async fn patch_comment(
        app: &Router,
        tenant: TenantId,
        comment_id: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::PATCH,
                &format!("/api/comments/{comment_id}"),
                tenant,
                Some(body),
            ),
        )
        .await
    }

    async fn delete_comment(
        app: &Router,
        tenant: TenantId,
        comment_id: &str,
    ) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::DELETE,
                &format!("/api/comments/{comment_id}"),
                tenant,
                None,
            ),
        )
        .await
    }

    async fn next_event(
        updates: &mut tokio::sync::broadcast::Receiver<crate::modules::runs::stream::ServerEvent>,
        name: &str,
    ) -> crate::modules::runs::stream::ServerEvent {
        loop {
            let event = tokio::time::timeout(std::time::Duration::from_millis(500), updates.recv())
                .await
                .expect("event should arrive")
                .expect("bus should stay open");
            if event.name == name {
                return event;
            }
        }
    }

    #[tokio::test]
    async fn publishes_comment_events_for_api_writes() {
        let (_temp_dir, state) = state().await;
        let mut updates = state.events().subscribe();
        let app = crate::router(state);
        let issue_id = create_issue(&app, LOCAL_TENANT_ID, "Issue").await;

        let (status, root) =
            add_comment(&app, LOCAL_TENANT_ID, &issue_id, json!({ "body": "hello" })).await;
        assert_eq!(status, StatusCode::CREATED);
        let event = next_event(&mut updates, "comment.updated").await;
        assert_eq!(event.data["issue_id"], issue_id);
        assert_eq!(event.data["comment"]["id"], root["id"]);

        let comment_id = root["id"].as_str().expect("comment id").to_owned();
        let (status, _) = patch_comment(
            &app,
            LOCAL_TENANT_ID,
            &comment_id,
            json!({ "body": "edited" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let event = next_event(&mut updates, "comment.updated").await;
        assert_eq!(event.data["comment"]["body"], "edited");

        let (status, _) = delete_comment(&app, LOCAL_TENANT_ID, &comment_id).await;
        assert_eq!(status, StatusCode::OK);
        let event = next_event(&mut updates, "comment.updated").await;
        assert_eq!(event.data["issue_id"], issue_id);
    }

    #[tokio::test]
    async fn creates_and_lists_comments_with_one_level_replies() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let issue_id = create_issue(&app, LOCAL_TENANT_ID, "Issue").await;

        let (status, root) = add_comment(
            &app,
            LOCAL_TENANT_ID,
            &issue_id,
            json!({ "body": "  root comment  " }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(root["body"], "root comment");
        assert_eq!(root["author_type"], "user");
        assert_eq!(root["parent_id"], Value::Null);
        assert_eq!(root["issue_id"], issue_id);

        let (status, reply) = add_comment(
            &app,
            LOCAL_TENANT_ID,
            &issue_id,
            json!({ "body": "reply", "parent_id": root["id"] }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(reply["parent_id"], root["id"]);

        let (status, list) = list_comments(&app, LOCAL_TENANT_ID, &issue_id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["total"], json!(2));
        let items = list["items"].as_array().expect("items should be an array");
        assert_eq!(items[0]["id"], root["id"]);
        assert_eq!(items[1]["id"], reply["id"]);
    }

    #[tokio::test]
    async fn rejects_a_reply_to_a_reply() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let issue_id = create_issue(&app, LOCAL_TENANT_ID, "Issue").await;

        let (_, root) =
            add_comment(&app, LOCAL_TENANT_ID, &issue_id, json!({ "body": "root" })).await;
        let (_, reply) = add_comment(
            &app,
            LOCAL_TENANT_ID,
            &issue_id,
            json!({ "body": "reply", "parent_id": root["id"] }),
        )
        .await;

        let (status, body) = add_comment(
            &app,
            LOCAL_TENANT_ID,
            &issue_id,
            json!({ "body": "nested", "parent_id": reply["id"] }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"]["fields"]["parent_id"], "nested");
    }

    #[tokio::test]
    async fn rejects_invalid_unknown_and_foreign_parents() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());
        let issue_id = create_issue(&app, LOCAL_TENANT_ID, "Issue").await;
        let other_issue_id = create_issue(&app, LOCAL_TENANT_ID, "Other issue").await;

        let (status, body) = add_comment(
            &app,
            LOCAL_TENANT_ID,
            &issue_id,
            json!({ "body": "x", "parent_id": "not-a-uuid" }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"]["fields"]["parent_id"], "invalid");

        let (status, body) = add_comment(
            &app,
            LOCAL_TENANT_ID,
            &issue_id,
            json!({ "body": "x", "parent_id": Uuid::now_v7().to_string() }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"]["fields"]["parent_id"], "unknown");

        // A comment on another issue of the same tenant is not a usable parent.
        let (_, foreign) = add_comment(
            &app,
            LOCAL_TENANT_ID,
            &other_issue_id,
            json!({ "body": "other" }),
        )
        .await;
        let (status, body) = add_comment(
            &app,
            LOCAL_TENANT_ID,
            &issue_id,
            json!({ "body": "x", "parent_id": foreign["id"] }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"]["fields"]["parent_id"], "unknown");

        // A cross-tenant parent looks unknown, never "forbidden".
        add_tenant(&state, TENANT2).await;
        let foreign_issue_id = create_issue(&app, TENANT2, "Foreign").await;
        let (_, foreign_root) = add_comment(
            &app,
            TENANT2,
            &foreign_issue_id,
            json!({ "body": "foreign" }),
        )
        .await;
        let (status, body) = add_comment(
            &app,
            LOCAL_TENANT_ID,
            &issue_id,
            json!({ "body": "x", "parent_id": foreign_root["id"] }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"]["fields"]["parent_id"], "unknown");
    }

    #[tokio::test]
    async fn rejects_empty_and_oversized_bodies() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let issue_id = create_issue(&app, LOCAL_TENANT_ID, "Issue").await;

        let (status, body) =
            add_comment(&app, LOCAL_TENANT_ID, &issue_id, json!({ "body": "   " })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"]["fields"]["body"], "required");

        let (status, body) = add_comment(
            &app,
            LOCAL_TENANT_ID,
            &issue_id,
            json!({ "body": "x".repeat(20_001) }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"]["fields"]["body"], "too_long");

        let (_, root) =
            add_comment(&app, LOCAL_TENANT_ID, &issue_id, json!({ "body": "ok" })).await;
        let (status, body) = patch_comment(
            &app,
            LOCAL_TENANT_ID,
            root["id"].as_str().unwrap(),
            json!({ "body": null }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"]["fields"]["body"], "not_nullable");
    }

    #[tokio::test]
    async fn edits_and_deletes_a_comment_with_its_replies() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let issue_id = create_issue(&app, LOCAL_TENANT_ID, "Issue").await;

        let (_, root) = add_comment(
            &app,
            LOCAL_TENANT_ID,
            &issue_id,
            json!({ "body": "before" }),
        )
        .await;
        let root_id = root["id"].as_str().expect("root id").to_owned();
        add_comment(
            &app,
            LOCAL_TENANT_ID,
            &issue_id,
            json!({ "body": "reply", "parent_id": root_id }),
        )
        .await;

        let (status, edited) = patch_comment(
            &app,
            LOCAL_TENANT_ID,
            &root_id,
            json!({ "body": "  after  " }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(edited["body"], "after");
        assert!(
            edited["updated_at"].as_str().expect("updated_at")
                >= edited["created_at"].as_str().expect("created_at")
        );

        let (status, deleted) = delete_comment(&app, LOCAL_TENANT_ID, &root_id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(deleted["id"], root_id);

        let (_, list) = list_comments(&app, LOCAL_TENANT_ID, &issue_id).await;
        assert_eq!(list["total"], json!(0));

        let (status, _) =
            patch_comment(&app, LOCAL_TENANT_ID, &root_id, json!({ "body": "gone" })).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn cross_tenant_comments_are_not_found() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());
        add_tenant(&state, TENANT2).await;

        let issue_id = create_issue(&app, LOCAL_TENANT_ID, "Issue").await;
        let (_, root) = add_comment(
            &app,
            LOCAL_TENANT_ID,
            &issue_id,
            json!({ "body": "private" }),
        )
        .await;
        let comment_id = root["id"].as_str().expect("comment id").to_owned();

        let (status, _) = list_comments(&app, TENANT2, &issue_id).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, _) = patch_comment(&app, TENANT2, &comment_id, json!({ "body": "x" })).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, _) = delete_comment(&app, TENANT2, &comment_id).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let foreign_issue_id = create_issue(&app, TENANT2, "Foreign").await;
        let (status, _) = add_comment(
            &app,
            TENANT2,
            &foreign_issue_id,
            json!({ "body": "x", "parent_id": comment_id }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn comments_on_unknown_issues_are_not_found() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, _) = list_comments(&app, LOCAL_TENANT_ID, &Uuid::now_v7().to_string()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, _) = add_comment(
            &app,
            LOCAL_TENANT_ID,
            &Uuid::now_v7().to_string(),
            json!({ "body": "x" }),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn comments_with_the_same_timestamp_sort_by_id() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());
        let issue_id = create_issue(&app, LOCAL_TENANT_ID, "Issue").await;

        for id in ["comment-a", "comment-b"] {
            query(
                "INSERT INTO issue_comment \
                 (id, tenant_id, issue_id, parent_id, author_type, author_name, body, metadata, \
                  created_at, updated_at) \
                 VALUES (?, ?, ?, NULL, 'user', NULL, 'same', NULL, ?, ?)",
            )
            .bind(id)
            .bind(LOCAL_TENANT_ID.to_string())
            .bind(&issue_id)
            .bind("2026-01-01T00:00:00Z")
            .bind("2026-01-01T00:00:00Z")
            .execute(&state.pool)
            .await
            .expect("comment should be inserted");
        }

        let (_, list) = list_comments(&app, LOCAL_TENANT_ID, &issue_id).await;
        let items = list["items"].as_array().expect("items should be an array");
        assert_eq!(items[0]["id"], "comment-a");
        assert_eq!(items[1]["id"], "comment-b");
    }
}
