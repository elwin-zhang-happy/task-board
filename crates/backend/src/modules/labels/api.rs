//! HTTP routes for labels.

use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    http::StatusCode,
    routing::get,
};

use crate::{
    AppState,
    modules::labels::{
        dto::{CreateLabel, Label, LabelList, UpdateLabel},
        service,
    },
    platform::{error::AppError, extract::ApiJson, tenant::TenantId},
};

/// Returns the label routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/labels", get(list).post(create))
        .route(
            "/api/labels/{id}",
            axum::routing::patch(update).delete(delete),
        )
}

async fn list(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
) -> Result<Json<LabelList>, AppError> {
    Ok(Json(service::list(&state, tenant).await?))
}

async fn create(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    ApiJson(input): ApiJson<CreateLabel>,
) -> Result<(StatusCode, Json<Label>), AppError> {
    let label = service::create(&state, tenant, input).await?;
    Ok((StatusCode::CREATED, Json(label)))
}

async fn update(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<UpdateLabel>,
) -> Result<Json<Label>, AppError> {
    Ok(Json(service::update(&state, tenant, &id, input).await?))
}

async fn delete(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<Label>, AppError> {
    Ok(Json(service::delete(&state, tenant, &id).await?))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::query::query;
    use sqlx::query_scalar::query_scalar;
    use uuid::Uuid;

    use super::*;
    use crate::{
        platform::tenant::LOCAL_TENANT_ID,
        test_support::{self, request, request_raw, send, state},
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

    async fn create_label(app: &Router, tenant: TenantId, body: Value) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::POST, "/api/labels", tenant, Some(body)),
        )
        .await
    }

    async fn make_label(app: &Router, tenant: TenantId, name: &str, color: &str) -> String {
        let (status, label) =
            create_label(app, tenant, json!({ "name": name, "color": color })).await;
        assert_eq!(status, StatusCode::CREATED, "label setup should succeed");
        label["id"]
            .as_str()
            .expect("created label should have an id")
            .to_owned()
    }

    async fn list_labels(app: &Router, tenant: TenantId) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::GET, "/api/labels", tenant, None),
        )
        .await
    }

    fn label_uri(id: &str) -> String {
        format!("/api/labels/{id}")
    }

    async fn patch_label(
        app: &Router,
        tenant: TenantId,
        id: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::PATCH, &label_uri(id), tenant, Some(body)),
        )
        .await
    }

    async fn delete_label(app: &Router, tenant: TenantId, id: &str) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::DELETE, &label_uri(id), tenant, None),
        )
        .await
    }

    async fn create_issue(app: &Router, tenant: TenantId, body: Value) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::POST, "/api/issues", tenant, Some(body)),
        )
        .await
    }

    async fn get_issue(app: &Router, tenant: TenantId, id: &str) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::GET, &format!("/api/issues/{id}"), tenant, None),
        )
        .await
    }

    async fn patch_issue(
        app: &Router,
        tenant: TenantId,
        id: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::PATCH,
                &format!("/api/issues/{id}"),
                tenant,
                Some(body),
            ),
        )
        .await
    }

    fn assert_field_error(payload: &Value, field: &str, code: &str) {
        assert_eq!(payload["error"]["code"], "validation_failed");
        assert_eq!(payload["error"]["fields"][field], code);
    }

    fn label_names(issue: &Value) -> Vec<String> {
        issue["labels"]
            .as_array()
            .expect("labels should be an array")
            .iter()
            .map(|label| label["name"].as_str().expect("label name").to_owned())
            .collect()
    }

    #[tokio::test]
    async fn creates_and_lists_labels_ordered_by_name() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, label) = create_label(
            &app,
            LOCAL_TENANT_ID,
            json!({ "name": "  bug  ", "color": "#ef4444" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(label["name"], "bug");
        assert_eq!(label["color"], "#ef4444");
        assert_eq!(label["tenant_id"], LOCAL_TENANT_ID.to_string());
        assert!(Uuid::parse_str(label["id"].as_str().expect("id")).is_ok());

        create_label(
            &app,
            LOCAL_TENANT_ID,
            json!({ "name": "feature", "color": "#3b82f6" }),
        )
        .await;

        let (status, payload) = list_labels(&app, LOCAL_TENANT_ID).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["total"], json!(2));
        let names = payload["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|item| item["name"].as_str().expect("name").to_owned())
            .collect::<Vec<_>>();
        // Ordering ignores case, so "bug" precedes "feature".
        assert_eq!(names, ["bug", "feature"]);
    }

    #[tokio::test]
    async fn create_validates_name_and_color() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        for (body, field, code) in [
            (json!({ "color": "#123456" }), "name", "required"),
            (
                json!({ "name": "   ", "color": "#123456" }),
                "name",
                "required",
            ),
            (
                json!({ "name": "a".repeat(41), "color": "#123456" }),
                "name",
                "too_long",
            ),
            (json!({ "name": "ok" }), "color", "required"),
            (json!({ "name": "ok", "color": "red" }), "color", "invalid"),
            (
                json!({ "name": "ok", "color": "#12345" }),
                "color",
                "invalid",
            ),
            (
                json!({ "name": "ok", "color": "#1234567" }),
                "color",
                "invalid",
            ),
            (
                json!({ "name": "ok", "color": "#12345g" }),
                "color",
                "invalid",
            ),
            (
                json!({ "name": "ok", "color": "url(x)" }),
                "color",
                "invalid",
            ),
        ] {
            let (status, error) = create_label(&app, LOCAL_TENANT_ID, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_field_error(&error, field, code);
        }

        // 40 characters counted as characters, not bytes.
        let (status, _) = create_label(
            &app,
            LOCAL_TENANT_ID,
            json!({ "name": "标".repeat(40), "color": "#ABCDEF" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn name_is_unique_per_tenant_but_reusable_across_tenants() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        let id = make_label(&app, LOCAL_TENANT_ID, "bug", "#ef4444").await;

        let (status, error) = create_label(
            &app,
            LOCAL_TENANT_ID,
            json!({ "name": "bug", "color": "#111111" }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "name", "duplicate");

        let (status, other) =
            create_label(&app, TENANT2, json!({ "name": "bug", "color": "#ef4444" })).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_ne!(other["id"], json!(id));
    }

    #[tokio::test]
    async fn patch_renames_recolors_and_rejects_duplicates() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let id = make_label(&app, LOCAL_TENANT_ID, "bug", "#ef4444").await;
        make_label(&app, LOCAL_TENANT_ID, "feature", "#3b82f6").await;

        let (status, updated) =
            patch_label(&app, LOCAL_TENANT_ID, &id, json!({ "name": "defect" })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(updated["name"], "defect");
        assert_eq!(updated["color"], "#ef4444");

        let (status, updated) =
            patch_label(&app, LOCAL_TENANT_ID, &id, json!({ "color": "#f97316" })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(updated["name"], "defect");
        assert_eq!(updated["color"], "#f97316");

        let (status, error) =
            patch_label(&app, LOCAL_TENANT_ID, &id, json!({ "name": "feature" })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "name", "duplicate");

        for body in [
            json!({ "name": null }),
            json!({ "color": null }),
            json!({ "name": "" }),
            json!({ "color": "blue" }),
        ] {
            let (status, error) = patch_label(&app, LOCAL_TENANT_ID, &id, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(error["error"]["code"], "validation_failed");
        }

        // Renaming a label to its current name is a no-op, not a conflict.
        let (status, _) =
            patch_label(&app, LOCAL_TENANT_ID, &id, json!({ "name": "defect" })).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn patch_unknown_and_cross_tenant_return_not_found() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        let id = make_label(&app, LOCAL_TENANT_ID, "mine", "#123456").await;

        let (status, _) = patch_label(
            &app,
            LOCAL_TENANT_ID,
            &Uuid::now_v7().to_string(),
            json!({ "name": "missing" }),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, error) = patch_label(&app, TENANT2, &id, json!({ "name": "stolen" })).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(error["error"]["code"], "not_found");

        let (status, _) = delete_label(&app, TENANT2, &id).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (_, payload) = list_labels(&app, LOCAL_TENANT_ID).await;
        assert_eq!(payload["items"][0]["name"], "mine");
    }

    #[tokio::test]
    async fn list_is_tenant_scoped() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        make_label(&app, LOCAL_TENANT_ID, "mine", "#123456").await;
        make_label(&app, TENANT2, "theirs", "#654321").await;

        let (_, payload) = list_labels(&app, LOCAL_TENANT_ID).await;
        assert_eq!(payload["total"], json!(1));
        assert_eq!(payload["items"][0]["name"], "mine");
    }

    #[tokio::test]
    async fn delete_removes_the_label_and_every_issue_link() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());

        let id = make_label(&app, LOCAL_TENANT_ID, "bug", "#ef4444").await;
        let (_, created) = create_issue(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Labeled", "label_ids": [id] }),
        )
        .await;
        let issue_id = created["id"].as_str().expect("issue id").to_owned();

        let (status, deleted) = delete_label(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(deleted["name"], "bug");

        let links = query_scalar::<_, i64>("SELECT COUNT(*) FROM issue_label")
            .fetch_one(&state.pool)
            .await
            .expect("links should be countable");
        assert_eq!(links, 0);

        let (status, fetched) = get_issue(&app, LOCAL_TENANT_ID, &issue_id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(fetched["labels"], json!([]));

        let (status, _) = delete_label(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn issue_create_assigns_labels_and_dedupes() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let bug = make_label(&app, LOCAL_TENANT_ID, "bug", "#ef4444").await;
        let feature = make_label(&app, LOCAL_TENANT_ID, "feature", "#3b82f6").await;

        let (status, issue) = create_issue(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "title": "Both",
                "label_ids": [bug, feature, bug]
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let labels = issue["labels"].as_array().expect("labels");
        assert_eq!(labels.len(), 2);
        assert_eq!(label_names(&issue), ["bug", "feature"]);
        assert_eq!(labels[0]["color"], "#ef4444");
    }

    #[tokio::test]
    async fn issue_responses_embed_labels_on_get_list_update_move_and_archive() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let bug = make_label(&app, LOCAL_TENANT_ID, "bug", "#ef4444").await;
        let (_, created) = create_issue(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "One", "label_ids": [bug] }),
        )
        .await;
        let id = created["id"].as_str().expect("issue id").to_owned();
        create_issue(&app, LOCAL_TENANT_ID, json!({ "title": "Two" })).await;

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(label_names(&fetched), ["bug"]);

        let (_, list) = send(
            app.clone(),
            request(Method::GET, "/api/issues", LOCAL_TENANT_ID, None),
        )
        .await;
        let items = list["items"].as_array().expect("items");
        let labeled = items
            .iter()
            .find(|item| item["id"] == json!(id))
            .expect("labeled issue should be listed");
        let plain = items
            .iter()
            .find(|item| item["title"] == "Two")
            .expect("plain issue should be listed");
        assert_eq!(label_names(labeled), ["bug"]);
        assert_eq!(plain["labels"], json!([]));

        let feature = make_label(&app, LOCAL_TENANT_ID, "feature", "#3b82f6").await;
        let (status, patched) = patch_issue(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({ "label_ids": [feature] }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(label_names(&patched), ["feature"]);
        assert_eq!(patched["revision"], json!(1));

        let (_, moved) = send(
            app.clone(),
            request(
                Method::POST,
                &format!("/api/issues/{id}/move"),
                LOCAL_TENANT_ID,
                Some(json!({ "status": "todo", "before_id": null, "after_id": null })),
            ),
        )
        .await;
        assert_eq!(label_names(&moved["issue"]), ["feature"]);

        let (_, archived) = send(
            app.clone(),
            request(
                Method::DELETE,
                &format!("/api/issues/{id}"),
                LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(label_names(&archived), ["feature"]);
    }

    #[tokio::test]
    async fn issue_update_clears_labels_with_null_or_empty() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let bug = make_label(&app, LOCAL_TENANT_ID, "bug", "#ef4444").await;
        let (_, created) = create_issue(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Clear", "label_ids": [bug] }),
        )
        .await;
        let id = created["id"].as_str().expect("issue id").to_owned();

        let (status, patched) =
            patch_issue(&app, LOCAL_TENANT_ID, &id, json!({ "label_ids": null })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(patched["labels"], json!([]));
        assert_eq!(patched["revision"], json!(1));

        let (status, patched) =
            patch_issue(&app, LOCAL_TENANT_ID, &id, json!({ "label_ids": [bug] })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(label_names(&patched), ["bug"]);

        // An unchanged label set is a no-op and does not bump the revision.
        let (status, patched) =
            patch_issue(&app, LOCAL_TENANT_ID, &id, json!({ "label_ids": [bug] })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(patched["revision"], json!(2));

        let (status, _) = patch_issue(&app, LOCAL_TENANT_ID, &id, json!({ "label_ids": [] })).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn issue_write_rejects_unknown_and_cross_tenant_labels() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state.clone());

        let theirs = make_label(&app, TENANT2, "theirs", "#123456").await;

        for body in [
            json!({ "title": "Unknown", "label_ids": [Uuid::now_v7().to_string()] }),
            json!({ "title": "Invalid", "label_ids": ["not-a-uuid"] }),
            json!({ "title": "Cross", "label_ids": [theirs] }),
        ] {
            let (status, error) = create_issue(&app, LOCAL_TENANT_ID, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(error["error"]["code"], "validation_failed");
            assert!(error["error"]["fields"]["label_ids"].is_string());
        }

        let (_, mine) = create_issue(&app, LOCAL_TENANT_ID, json!({ "title": "Mine" })).await;
        let id = mine["id"].as_str().expect("issue id").to_owned();

        let (status, _) =
            patch_issue(&app, LOCAL_TENANT_ID, &id, json!({ "label_ids": [theirs] })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        let links = query_scalar::<_, i64>("SELECT COUNT(*) FROM issue_label")
            .fetch_one(&state.pool)
            .await
            .expect("links should be countable");
        assert_eq!(links, 0, "rejected writes must not create links");
    }

    #[tokio::test]
    async fn label_rename_and_delete_sync_to_issue_list() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let bug = make_label(&app, LOCAL_TENANT_ID, "bug", "#ef4444").await;
        create_issue(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Labeled", "label_ids": [bug] }),
        )
        .await;

        patch_label(&app, LOCAL_TENANT_ID, &bug, json!({ "name": "defect" })).await;

        let (_, list) = send(
            app.clone(),
            request(Method::GET, "/api/issues", LOCAL_TENANT_ID, None),
        )
        .await;
        assert_eq!(list["items"][0]["labels"][0]["name"], "defect");

        delete_label(&app, LOCAL_TENANT_ID, &bug).await;
        let (_, list) = send(
            app.clone(),
            request(Method::GET, "/api/issues", LOCAL_TENANT_ID, None),
        )
        .await;
        assert_eq!(list["items"][0]["labels"], json!([]));
    }

    #[tokio::test]
    async fn missing_tenant_header_is_rejected() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, payload) = send(
            app,
            request_raw(Method::GET, "/api/labels", None, None, Vec::new()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(payload["error"]["code"], "tenant_required");
    }

    #[tokio::test]
    async fn labels_survive_restart() {
        let (temp_dir, state) = state().await;
        let database_url = test_support::database_url(&temp_dir);
        let app = crate::router(state.clone());

        make_label(&app, LOCAL_TENANT_ID, "persisted", "#123456").await;
        state.pool.close().await;

        let restarted = test_support::state_at(&database_url).await;
        let app = crate::router(restarted);
        let (status, payload) = list_labels(&app, LOCAL_TENANT_ID).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["items"][0]["name"], "persisted");
    }
}
