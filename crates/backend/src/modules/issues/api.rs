//! HTTP routes for issues.

use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    http::StatusCode,
    routing::get,
};

use crate::{
    AppState,
    modules::issues::{
        dto::{CreateIssue, Issue, IssueList, ListIssuesQuery, UpdateIssue},
        service,
    },
    platform::{
        error::AppError,
        extract::{ApiJson, ApiQuery},
        tenant::TenantId,
    },
};

/// Returns the issue routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/issues", get(list).post(create))
        .route(
            "/api/issues/{id}",
            get(get_one).patch(update).delete(delete),
        )
}

async fn list(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    ApiQuery(query): ApiQuery<ListIssuesQuery>,
) -> Result<Json<IssueList>, AppError> {
    Ok(Json(service::list(&state, tenant, query).await?))
}

async fn create(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    ApiJson(input): ApiJson<CreateIssue>,
) -> Result<(StatusCode, Json<Issue>), AppError> {
    let issue = service::create(&state, tenant, input).await?;
    Ok((StatusCode::CREATED, Json(issue)))
}

async fn get_one(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<Issue>, AppError> {
    Ok(Json(service::get(&state, tenant, &id).await?))
}

async fn update(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<UpdateIssue>,
) -> Result<Json<Issue>, AppError> {
    Ok(Json(service::update(&state, tenant, &id, input).await?))
}

async fn delete(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<Issue>, AppError> {
    Ok(Json(service::archive(&state, tenant, &id).await?))
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        body::Body,
        http::{Method, Request, StatusCode},
    };
    use serde_json::{Value, json};
    use sqlx::query::query;
    use uuid::Uuid;

    use super::*;
    use crate::{
        platform::tenant::{LOCAL_TENANT_ID, TENANT_HEADER},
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

    async fn create(app: &Router, tenant: TenantId, body: Value) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::POST, "/api/issues", tenant, Some(body)),
        )
        .await
    }

    fn issue_uri(id: &str) -> String {
        format!("/api/issues/{id}")
    }

    async fn get_issue(app: &Router, tenant: TenantId, id: &str) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::GET, &issue_uri(id), tenant, None),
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
            request(Method::PATCH, &issue_uri(id), tenant, Some(body)),
        )
        .await
    }

    async fn delete_issue(app: &Router, tenant: TenantId, id: &str) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::DELETE, &issue_uri(id), tenant, None),
        )
        .await
    }

    async fn list_issues(app: &Router, tenant: TenantId, query: &str) -> (StatusCode, Value) {
        let uri = if query.is_empty() {
            "/api/issues".to_owned()
        } else {
            format!("/api/issues?{query}")
        };
        send(app.clone(), request(Method::GET, &uri, tenant, None)).await
    }

    fn created_id(payload: &Value) -> String {
        payload["id"]
            .as_str()
            .expect("created issue should have an id")
            .to_owned()
    }

    fn assert_field_error(payload: &Value, field: &str, code: &str) {
        assert_eq!(payload["error"]["code"], "validation_failed");
        assert_eq!(payload["error"]["message"], "Validation failed");
        assert_eq!(payload["error"]["fields"][field], code);
    }

    #[tokio::test]
    async fn creates_issue_with_defaults() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, issue) = create(&app, LOCAL_TENANT_ID, json!({ "title": "First" })).await;

        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(issue["number"], json!(1));
        assert_eq!(issue["revision"], json!(0));
        assert_eq!(issue["status"], "backlog");
        assert_eq!(issue["priority"], "none");
        assert_eq!(issue["description"], "");
        assert!(issue["due_date"].is_null());
        assert_eq!(issue["position"], json!(1024.0));
        assert_eq!(issue["labels"], json!([]));
        assert!(issue["archived_at"].is_null());
        assert_eq!(issue["tenant_id"], LOCAL_TENANT_ID.to_string());
        assert_eq!(issue["title"], "First");
        assert_eq!(issue["created_at"], issue["updated_at"]);
        assert!(Uuid::parse_str(issue["id"].as_str().expect("id should be a string")).is_ok());
    }

    #[tokio::test]
    async fn trims_title_and_enforces_length_boundaries() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, issue) = create(&app, LOCAL_TENANT_ID, json!({ "title": "  Hello  " })).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(issue["title"], "Hello");

        let (status, _) = create(&app, LOCAL_TENANT_ID, json!({ "title": "a".repeat(200) })).await;
        assert_eq!(status, StatusCode::CREATED);

        let (status, error) =
            create(&app, LOCAL_TENANT_ID, json!({ "title": "a".repeat(201) })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "title", "too_long");

        // 200 multi-byte characters prove the limit counts characters, not bytes.
        let multibyte = "标".repeat(200);
        let (status, issue) = create(&app, LOCAL_TENANT_ID, json!({ "title": multibyte })).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(issue["title"].as_str().expect("title").chars().count(), 200);
    }

    #[tokio::test]
    async fn creates_second_issue_with_next_number_and_position() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, first) = create(&app, LOCAL_TENANT_ID, json!({ "title": "First" })).await;
        let (status, second) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Second" })).await;

        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(first["number"], json!(1));
        assert_eq!(second["number"], json!(2));
        assert_eq!(first["position"], json!(1024.0));
        assert_eq!(second["position"], json!(2048.0));
    }

    #[tokio::test]
    async fn positions_are_per_status() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, backlog_one) = create(&app, LOCAL_TENANT_ID, json!({ "title": "B1" })).await;
        let (_, todo_one) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "T1", "status": "todo" }),
        )
        .await;
        let (_, backlog_two) = create(&app, LOCAL_TENANT_ID, json!({ "title": "B2" })).await;

        assert_eq!(backlog_one["position"], json!(1024.0));
        assert_eq!(todo_one["position"], json!(1024.0));
        assert_eq!(backlog_two["position"], json!(2048.0));
    }

    #[tokio::test]
    async fn rejected_create_does_not_consume_number() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, _) = create(&app, LOCAL_TENANT_ID, json!({ "title": "" })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        let (status, issue) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Valid" })).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(issue["number"], json!(1));
    }

    #[tokio::test]
    async fn two_tenants_have_independent_numbering() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        for tenant in [LOCAL_TENANT_ID, TENANT2] {
            for index in 1..=3 {
                let (status, issue) =
                    create(&app, tenant, json!({ "title": format!("Issue {index}") })).await;
                assert_eq!(status, StatusCode::CREATED);
                assert_eq!(issue["number"], json!(index));
                assert_eq!(issue["tenant_id"], tenant.to_string());
            }
        }
    }

    #[tokio::test]
    async fn numbers_continue_after_archive() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, first) = create(&app, LOCAL_TENANT_ID, json!({ "title": "First" })).await;
        assert_eq!(first["number"], json!(1));
        let (status, _) = delete_issue(&app, LOCAL_TENANT_ID, &created_id(&first)).await;
        assert_eq!(status, StatusCode::OK);

        let (_, second) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Second" })).await;
        assert_eq!(second["number"], json!(2));
    }

    #[tokio::test]
    async fn create_accepts_explicit_fields() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, issue) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "title": "Detailed",
                "description": "A description",
                "status": "todo",
                "priority": "high",
                "due_date": "2028-02-29"
            }),
        )
        .await;

        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(issue["description"], "A description");
        assert_eq!(issue["status"], "todo");
        assert_eq!(issue["priority"], "high");
        assert_eq!(issue["due_date"], "2028-02-29");
    }

    #[tokio::test]
    async fn create_treats_explicit_nulls_as_defaults() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, issue) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "title": "Nulls",
                "description": null,
                "status": null,
                "priority": null,
                "due_date": null
            }),
        )
        .await;

        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(issue["description"], "");
        assert_eq!(issue["status"], "backlog");
        assert_eq!(issue["priority"], "none");
        assert!(issue["due_date"].is_null());
    }

    #[tokio::test]
    async fn create_rejects_missing_and_blank_title() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        for body in [
            json!({}),
            json!({ "title": null }),
            json!({ "title": "   " }),
            json!({ "title": "\t\n" }),
        ] {
            let (status, error) = create(&app, LOCAL_TENANT_ID, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_field_error(&error, "title", "required");
        }
    }

    #[tokio::test]
    async fn create_rejects_too_long_description() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, error) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Desc", "description": "a".repeat(20_001) }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "description", "too_long");

        let (status, _) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Desc", "description": "a".repeat(20_000) }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn create_rejects_invalid_due_date() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        for value in [
            "2026-02-30",
            "2026-02-29",
            "2026-13-01",
            "2026-00-10",
            "2026-1-01",
            "2026-01-01T00:00:00Z",
            "not-a-date",
        ] {
            let (status, error) = create(
                &app,
                LOCAL_TENANT_ID,
                json!({ "title": "Due", "due_date": value }),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_field_error(&error, "due_date", "invalid");
        }

        for value in ["2028-02-29", "2026-12-01"] {
            let (status, _) = create(
                &app,
                LOCAL_TENANT_ID,
                json!({ "title": "Due", "due_date": value }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);
        }
    }

    #[tokio::test]
    async fn create_rejects_invalid_priority_and_unknown_status() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        for value in ["critical", ""] {
            let (status, error) = create(
                &app,
                LOCAL_TENANT_ID,
                json!({ "title": "P", "priority": value }),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_field_error(&error, "priority", "invalid");
        }

        let (status, error) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "S", "status": "nope" }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "status", "unknown");
    }

    #[tokio::test]
    async fn create_aggregates_all_field_errors() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, error) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "title": "",
                "description": "a".repeat(20_001),
                "priority": "critical",
                "due_date": "bad",
                "status": "nope"
            }),
        )
        .await;

        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error["error"]["code"], "validation_failed");
        let fields = &error["error"]["fields"];
        assert_eq!(fields["title"], "required");
        assert_eq!(fields["description"], "too_long");
        assert_eq!(fields["priority"], "invalid");
        assert_eq!(fields["due_date"], "invalid");
        assert_eq!(fields["status"], "unknown");
    }

    #[tokio::test]
    async fn get_returns_issue_and_handles_missing() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Get me" })).await;
        let id = created_id(&created);

        let (status, fetched) = get_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(fetched, created);

        let (status, error) = get_issue(&app, LOCAL_TENANT_ID, &Uuid::now_v7().to_string()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(error["error"]["code"], "not_found");
    }

    #[tokio::test]
    async fn get_cross_tenant_returns_not_found() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Private" })).await;

        let (status, error) = get_issue(&app, TENANT2, &created_id(&created)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(error["error"]["code"], "not_found");
    }

    #[tokio::test]
    async fn get_returns_archived_issue() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Archive me" })).await;
        let id = created_id(&created);
        delete_issue(&app, LOCAL_TENANT_ID, &id).await;

        let (status, fetched) = get_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert!(fetched["archived_at"].is_string());
    }

    #[tokio::test]
    async fn list_orders_by_status_then_position() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        create(&app, LOCAL_TENANT_ID, json!({ "title": "A" })).await;
        create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "B", "status": "todo" }),
        )
        .await;
        create(&app, LOCAL_TENANT_ID, json!({ "title": "C" })).await;

        let (status, payload) = list_issues(&app, LOCAL_TENANT_ID, "").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["total"], json!(3));
        let titles = payload["items"]
            .as_array()
            .expect("items should be an array")
            .iter()
            .map(|item| item["title"].as_str().expect("title").to_owned())
            .collect::<Vec<_>>();
        assert_eq!(titles, ["A", "C", "B"]);
    }

    #[tokio::test]
    async fn list_excludes_archived_unless_requested() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        create(&app, LOCAL_TENANT_ID, json!({ "title": "Active 1" })).await;
        let (_, to_archive) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Archived" })).await;
        create(&app, LOCAL_TENANT_ID, json!({ "title": "Active 2" })).await;
        delete_issue(&app, LOCAL_TENANT_ID, &created_id(&to_archive)).await;

        let (_, default_list) = list_issues(&app, LOCAL_TENANT_ID, "").await;
        assert_eq!(default_list["total"], json!(2));

        let (_, with_archived) = list_issues(&app, LOCAL_TENANT_ID, "include_archived=true").await;
        assert_eq!(with_archived["total"], json!(3));
    }

    #[tokio::test]
    async fn list_filters_by_status_and_priority() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Backlog high", "priority": "high" }),
        )
        .await;
        create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Backlog low", "priority": "low" }),
        )
        .await;
        create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Todo high", "status": "todo", "priority": "high" }),
        )
        .await;

        let (_, payload) = list_issues(&app, LOCAL_TENANT_ID, "status=todo").await;
        assert_eq!(payload["total"], json!(1));
        assert_eq!(payload["items"][0]["title"], "Todo high");

        let (_, payload) = list_issues(&app, LOCAL_TENANT_ID, "priority=high").await;
        assert_eq!(payload["total"], json!(2));

        let (_, payload) = list_issues(&app, LOCAL_TENANT_ID, "status=backlog&priority=high").await;
        assert_eq!(payload["total"], json!(1));
        assert_eq!(payload["items"][0]["title"], "Backlog high");
    }

    #[tokio::test]
    async fn list_searches_title_and_description() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        create(&app, LOCAL_TENANT_ID, json!({ "title": "Alpha project" })).await;
        create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Beta", "description": "alpha inside" }),
        )
        .await;
        create(&app, LOCAL_TENANT_ID, json!({ "title": "Gamma" })).await;

        let (_, payload) = list_issues(&app, LOCAL_TENANT_ID, "q=ALPHA").await;
        assert_eq!(payload["total"], json!(2));

        // Surrounding whitespace is trimmed before matching.
        let (_, payload) = list_issues(&app, LOCAL_TENANT_ID, "q=%20alpha%20").await;
        assert_eq!(payload["total"], json!(2));

        let (_, payload) = list_issues(&app, LOCAL_TENANT_ID, "q=gamma").await;
        assert_eq!(payload["total"], json!(1));
    }

    #[tokio::test]
    async fn list_filters_by_label_id() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());

        let (_, labeled) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Labeled" })).await;
        create(&app, LOCAL_TENANT_ID, json!({ "title": "Plain" })).await;

        let label_id = "01930000-0000-7000-8000-000000000001";
        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
             VALUES (?, ?, 'bug', '#ef4444', '2026-11-27T00:00:00Z')",
        )
        .bind(label_id)
        .bind(LOCAL_TENANT_ID.to_string())
        .execute(&state.pool)
        .await
        .expect("label should be inserted");
        query("INSERT INTO issue_label (tenant_id, issue_id, label_id) VALUES (?, ?, ?)")
            .bind(LOCAL_TENANT_ID.to_string())
            .bind(created_id(&labeled))
            .bind(label_id)
            .execute(&state.pool)
            .await
            .expect("issue label should be inserted");

        let (status, payload) =
            list_issues(&app, LOCAL_TENANT_ID, &format!("label_id={label_id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["total"], json!(1));
        assert_eq!(payload["items"][0]["title"], "Labeled");
        assert_eq!(payload["items"][0]["labels"], json!([]));
    }

    #[tokio::test]
    async fn list_pagination_keeps_total() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        create(&app, LOCAL_TENANT_ID, json!({ "title": "One" })).await;
        create(&app, LOCAL_TENANT_ID, json!({ "title": "Two" })).await;
        create(&app, LOCAL_TENANT_ID, json!({ "title": "Three" })).await;

        let (status, payload) = list_issues(&app, LOCAL_TENANT_ID, "limit=1&offset=1").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["total"], json!(3));
        let items = payload["items"]
            .as_array()
            .expect("items should be an array");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["title"], "Two");

        let (_, payload) = list_issues(&app, LOCAL_TENANT_ID, "offset=10").await;
        assert_eq!(payload["total"], json!(3));
        assert_eq!(payload["items"], json!([]));
    }

    #[tokio::test]
    async fn list_is_tenant_scoped() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        create(&app, LOCAL_TENANT_ID, json!({ "title": "Mine" })).await;
        create(&app, TENANT2, json!({ "title": "Theirs" })).await;

        let (_, payload) = list_issues(&app, LOCAL_TENANT_ID, "").await;
        assert_eq!(payload["total"], json!(1));
        assert_eq!(payload["items"][0]["title"], "Mine");
    }

    #[tokio::test]
    async fn list_rejects_invalid_filters() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, error) = list_issues(&app, LOCAL_TENANT_ID, "status=nope").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "status", "unknown");

        let (status, error) = list_issues(&app, LOCAL_TENANT_ID, "priority=critical").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "priority", "invalid");

        let (status, error) = list_issues(&app, LOCAL_TENANT_ID, "label_id=not-a-uuid").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "label_id", "invalid");

        let long_query = format!("q={}", "a".repeat(201));
        let (status, error) = list_issues(&app, LOCAL_TENANT_ID, &long_query).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "q", "too_long");
    }

    #[tokio::test]
    async fn patch_updates_only_provided_fields() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "title": "Original",
                "description": "keep me",
                "priority": "low",
                "due_date": "2026-12-01"
            }),
        )
        .await;
        let id = created_id(&created);

        let (status, patched) = patch_issue(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({ "title": "Updated", "priority": "high" }),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(patched["title"], "Updated");
        assert_eq!(patched["priority"], "high");
        assert_eq!(patched["description"], "keep me");
        assert_eq!(patched["due_date"], "2026-12-01");
        assert_eq!(patched["revision"], json!(1));
        assert_eq!(patched["created_at"], created["created_at"]);
    }

    #[tokio::test]
    async fn patch_clears_due_date_with_null() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Due", "due_date": "2026-12-01" }),
        )
        .await;
        let id = created_id(&created);

        let (status, patched) =
            patch_issue(&app, LOCAL_TENANT_ID, &id, json!({ "due_date": null })).await;

        assert_eq!(status, StatusCode::OK);
        assert!(patched["due_date"].is_null());
        assert_eq!(patched["revision"], json!(1));
    }

    #[tokio::test]
    async fn patch_rejects_status_string_and_null() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Status" })).await;
        let id = created_id(&created);

        for body in [json!({ "status": "done" }), json!({ "status": null })] {
            let (status, error) = patch_issue(&app, LOCAL_TENANT_ID, &id, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_field_error(&error, "status", "not_allowed");
        }

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(fetched["status"], "backlog");
        assert_eq!(fetched["revision"], json!(0));
    }

    #[tokio::test]
    async fn patch_rejects_null_title_description_priority() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Nulls" })).await;
        let id = created_id(&created);

        let cases = [
            (json!({ "title": null }), "title", "required"),
            (
                json!({ "description": null }),
                "description",
                "not_nullable",
            ),
            (json!({ "priority": null }), "priority", "not_nullable"),
        ];
        for (body, field, code) in cases {
            let (status, error) = patch_issue(&app, LOCAL_TENANT_ID, &id, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_field_error(&error, field, code);
        }

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(fetched["revision"], json!(0));
    }

    #[tokio::test]
    async fn patch_validates_fields() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Validate" })).await;
        let id = created_id(&created);

        let (status, error) = patch_issue(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({
                "title": "a".repeat(201),
                "description": "a".repeat(20_001),
                "priority": "critical",
                "due_date": "bad"
            }),
        )
        .await;

        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let fields = &error["error"]["fields"];
        assert_eq!(fields["title"], "too_long");
        assert_eq!(fields["description"], "too_long");
        assert_eq!(fields["priority"], "invalid");
        assert_eq!(fields["due_date"], "invalid");
    }

    #[tokio::test]
    async fn patch_with_status_writes_nothing() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Stable" })).await;
        let id = created_id(&created);

        let (status, _) = patch_issue(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({ "title": "Changed", "status": "done" }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(fetched["title"], "Stable");
        assert_eq!(fetched["revision"], json!(0));
    }

    #[tokio::test]
    async fn patch_expected_revision_mismatch() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Revision" })).await;
        let id = created_id(&created);

        let (status, error) = patch_issue(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({ "title": "New", "expected_revision": 1 }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["error"]["code"], "revision_conflict");
        assert_eq!(
            error["error"]["message"],
            "Issue was modified by another request"
        );

        let (status, patched) = patch_issue(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({ "title": "New", "expected_revision": 0 }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(patched["revision"], json!(1));
    }

    #[tokio::test]
    async fn patch_with_no_data_fields_does_not_bump_revision() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Noop" })).await;
        let id = created_id(&created);

        let (status, patched) = patch_issue(&app, LOCAL_TENANT_ID, &id, json!({})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(patched["revision"], json!(0));
        assert_eq!(patched["updated_at"], created["updated_at"]);
    }

    #[tokio::test]
    async fn patch_with_unchanged_values_does_not_bump_revision() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Same" })).await;
        let id = created_id(&created);

        let (status, patched) =
            patch_issue(&app, LOCAL_TENANT_ID, &id, json!({ "title": "Same" })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(patched["revision"], json!(0));
        assert_eq!(patched["updated_at"], created["updated_at"]);

        let (status, patched) =
            patch_issue(&app, LOCAL_TENANT_ID, &id, json!({ "due_date": null })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(patched["revision"], json!(0));
    }

    #[tokio::test]
    async fn patch_unknown_cross_tenant_and_archived_return_not_found() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        let (status, error) = patch_issue(
            &app,
            LOCAL_TENANT_ID,
            &Uuid::now_v7().to_string(),
            json!({ "title": "Missing" }),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(error["error"]["code"], "not_found");

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Mine" })).await;
        let id = created_id(&created);

        let (status, _) = patch_issue(&app, TENANT2, &id, json!({ "title": "Stolen" })).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        delete_issue(&app, LOCAL_TENANT_ID, &id).await;
        let (status, _) =
            patch_issue(&app, LOCAL_TENANT_ID, &id, json!({ "title": "Archived" })).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn archives_issue_and_increments_revision() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Archive" })).await;

        let (status, archived) = delete_issue(&app, LOCAL_TENANT_ID, &created_id(&created)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(archived["archived_at"].is_string());
        assert_eq!(archived["revision"], json!(1));
    }

    #[tokio::test]
    async fn archive_is_idempotent() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Archive twice" })).await;
        let id = created_id(&created);

        let (_, first) = delete_issue(&app, LOCAL_TENANT_ID, &id).await;
        let (status, second) = delete_issue(&app, LOCAL_TENANT_ID, &id).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(second["archived_at"], first["archived_at"]);
        assert_eq!(second["revision"], first["revision"]);
    }

    #[tokio::test]
    async fn archived_issue_excluded_from_list_but_get_returns_it() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Gone" })).await;
        let id = created_id(&created);
        delete_issue(&app, LOCAL_TENANT_ID, &id).await;

        let (_, list) = list_issues(&app, LOCAL_TENANT_ID, "").await;
        assert_eq!(list["total"], json!(0));

        let (status, _) = get_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn archive_survives_restart() {
        let (temp_dir, state) = state().await;
        let database_url = test_support::database_url(&temp_dir);
        let app = crate::router(state.clone());

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Persisted" })).await;
        let id = created_id(&created);
        let (status, _) = delete_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);

        state.pool.close().await;

        let restarted = test_support::state_at(&database_url).await;
        let app = crate::router(restarted);

        let (_, list) = list_issues(&app, LOCAL_TENANT_ID, "").await;
        assert_eq!(list["total"], json!(0));

        let (status, fetched) = get_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert!(fetched["archived_at"].is_string());

        let (_, with_archived) = list_issues(&app, LOCAL_TENANT_ID, "include_archived=true").await;
        assert_eq!(with_archived["total"], json!(1));
    }

    #[tokio::test]
    async fn archive_unknown_and_cross_tenant_return_not_found() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        let (status, _) = delete_issue(&app, LOCAL_TENANT_ID, &Uuid::now_v7().to_string()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Mine" })).await;
        let id = created_id(&created);
        let (status, _) = delete_issue(&app, TENANT2, &id).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert!(fetched["archived_at"].is_null());
    }

    #[tokio::test]
    async fn archive_after_patch_uses_current_revision() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Chain" })).await;
        let id = created_id(&created);

        let (_, patched) =
            patch_issue(&app, LOCAL_TENANT_ID, &id, json!({ "title": "Patched" })).await;
        assert_eq!(patched["revision"], json!(1));

        let (status, archived) = delete_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(archived["revision"], json!(2));
    }

    #[tokio::test]
    async fn missing_tenant_header_returns_tenant_required() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let request = request_raw(Method::GET, "/api/issues", None, None, Vec::new());
        let (status, error) = send(app, request).await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error["error"]["code"], "tenant_required");
    }

    #[tokio::test]
    async fn missing_bearer_token_returns_unauthorized() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let request = Request::builder()
            .method(Method::GET)
            .uri("/api/issues")
            .header(TENANT_HEADER, LOCAL_TENANT_ID.to_string())
            .body(Body::empty())
            .expect("request should be valid");
        let (status, error) = send(app, request).await;

        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(error["error"]["code"], "unauthorized");
    }

    #[tokio::test]
    async fn malformed_json_returns_bad_request_with_request_id() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let request = request_raw(
            Method::POST,
            "/api/issues",
            Some(LOCAL_TENANT_ID),
            Some("application/json"),
            b"{not json".to_vec(),
        );
        let (status, error) = send(app, request).await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error["error"]["code"], "bad_request");
        assert!(
            error["error"]["request_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
        );
    }

    #[tokio::test]
    async fn oversized_body_returns_bad_request_with_request_id() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let body = serde_json::to_vec(&json!({ "title": "a".repeat(1_048_577) }))
            .expect("body should serialize");
        assert!(body.len() > 1_048_576);

        let request = request_raw(
            Method::POST,
            "/api/issues",
            Some(LOCAL_TENANT_ID),
            Some("application/json"),
            body,
        );
        let (status, error) = send(app, request).await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error["error"]["code"], "bad_request");
        assert!(
            error["error"]["request_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
        );
    }
}
