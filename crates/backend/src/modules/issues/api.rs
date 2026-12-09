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
        dto::{
            BatchResult, BatchUpdateIssues, CreateIssue, Issue, IssueList, ListIssuesQuery,
            MoveIssue, MoveResult, UpdateIssue,
        },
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
        // Static routes must be registered before the `{id}` catch-all so
        // `/api/issues/batch` is never parsed as an issue identifier.
        .route("/api/issues/batch", axum::routing::post(batch_update))
        .route(
            "/api/issues/{id}",
            get(get_one).patch(update).delete(delete),
        )
        .route("/api/issues/{id}/move", axum::routing::post(move_one))
        .route("/api/issues/{id}/children", get(children))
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

/// Applies one patch to many issues, returning a per-issue outcome.
///
/// A partially failed batch still answers `200`: successful items are saved,
/// rejected items carry a reason, and the client can retry only those.
async fn batch_update(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    ApiJson(input): ApiJson<BatchUpdateIssues>,
) -> Result<Json<BatchResult>, AppError> {
    Ok(Json(service::batch_update(&state, tenant, input).await?))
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

async fn move_one(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<MoveIssue>,
) -> Result<Json<MoveResult>, AppError> {
    Ok(Json(service::move_issue(&state, tenant, &id, input).await?))
}

async fn children(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<IssueList>, AppError> {
    Ok(Json(service::children(&state, tenant, &id).await?))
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

    async fn add_label(state: &AppState, id: &str, name: &str) {
        query(
            "INSERT INTO label (id, tenant_id, name, color, created_at) \
             VALUES (?, ?, ?, '#ef4444', '2026-11-27T00:00:00Z')",
        )
        .bind(id)
        .bind(LOCAL_TENANT_ID.to_string())
        .bind(name)
        .execute(&state.pool)
        .await
        .expect("label should be inserted");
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

    async fn move_issue(
        app: &Router,
        tenant: TenantId,
        id: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::POST,
                &format!("{}/move", issue_uri(id)),
                tenant,
                Some(body),
            ),
        )
        .await
    }

    async fn batch_issues(app: &Router, tenant: TenantId, body: Value) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::POST, "/api/issues/batch", tenant, Some(body)),
        )
        .await
    }

    async fn children_of(app: &Router, tenant: TenantId, id: &str) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::GET,
                &format!("{}/children", issue_uri(id)),
                tenant,
                None,
            ),
        )
        .await
    }

    fn titles_of(payload: &Value) -> Vec<String> {
        payload["items"]
            .as_array()
            .expect("items should be an array")
            .iter()
            .map(|item| item["title"].as_str().expect("title").to_owned())
            .collect()
    }

    fn created_id(payload: &Value) -> String {
        payload["id"]
            .as_str()
            .expect("created issue should have an id")
            .to_owned()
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
    async fn publishes_issue_events_for_api_writes() {
        let (_temp_dir, state) = state().await;
        let mut updates = state.events().subscribe();
        let app = crate::router(state);

        let (status, issue) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Live" })).await;
        assert_eq!(status, StatusCode::CREATED);
        let id = created_id(&issue);
        let event = next_event(&mut updates, "issue.updated").await;
        assert_eq!(event.data["issue"]["id"], json!(id));
        assert_eq!(event.data["issue"]["title"], "Live");

        let (status, _) =
            patch_issue(&app, LOCAL_TENANT_ID, &id, json!({ "title": "Live again" })).await;
        assert_eq!(status, StatusCode::OK);
        let event = next_event(&mut updates, "issue.updated").await;
        assert_eq!(event.data["issue"]["title"], "Live again");

        let (status, _) = move_issue(&app, LOCAL_TENANT_ID, &id, json!({ "status": "todo" })).await;
        assert_eq!(status, StatusCode::OK);
        let event = next_event(&mut updates, "issue.updated").await;
        assert_eq!(event.data["issue"]["status"], "todo");

        let (status, batch) = batch_issues(
            &app,
            LOCAL_TENANT_ID,
            json!({ "issue_ids": [id], "patch": { "priority": "high" } }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(batch["updated"], json!(1));
        let event = next_event(&mut updates, "issue.updated").await;
        assert_eq!(event.data["issue"]["priority"], "high");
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
        assert_eq!(second["position"], json!(0.0));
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
        assert_eq!(backlog_two["position"], json!(0.0));
    }

    #[tokio::test]
    async fn unknown_list_query_parameter_is_rejected() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, body) = send(
            app,
            request(
                Method::GET,
                "/api/issues?q=login&querystring=login",
                LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"]["code"], "bad_request");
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
        assert_eq!(titles, ["C", "A", "B"]);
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
        assert_eq!(payload["items"][0]["labels"][0]["name"], "bug");
        assert_eq!(payload["items"][0]["labels"][0]["color"], "#ef4444");
    }

    #[tokio::test]
    async fn create_defaults_to_the_default_project_and_list_filters_by_project() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, default_issue) =
            create(&app, LOCAL_TENANT_ID, json!({ "title": "Default" })).await;
        assert_eq!(status, StatusCode::CREATED);
        let default_id = format!("default-{LOCAL_TENANT_ID}");
        assert_eq!(default_issue["project_id"], json!(default_id));
        assert_eq!(default_issue["project"]["name"], "默认项目");

        let (status, project) = send(
            app.clone(),
            request(
                Method::POST,
                "/api/projects",
                LOCAL_TENANT_ID,
                Some(json!({ "name": "Web" })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let project_id = project["id"].as_str().expect("project id").to_owned();

        let (status, explicit) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Web card", "project_id": project_id }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(explicit["project"]["name"], "Web");

        let (status, payload) =
            list_issues(&app, LOCAL_TENANT_ID, &format!("project_id={project_id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["total"], json!(1));
        assert_eq!(titles_of(&payload), ["Web card"]);

        let (_, payload) = list_issues(
            &app,
            LOCAL_TENANT_ID,
            &format!("project_id={default_id},{project_id}"),
        )
        .await;
        assert_eq!(payload["total"], json!(2));

        let (_, unknown) = list_issues(&app, LOCAL_TENANT_ID, "project_id=missing").await;
        assert_eq!(unknown["error"]["code"], "validation_failed");

        let explicit_id = explicit["id"].as_str().expect("issue id").to_owned();
        let (status, patched) = patch_issue(
            &app,
            LOCAL_TENANT_ID,
            &explicit_id,
            json!({ "project_id": default_id }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(patched["project_id"], json!(default_id));
        assert_eq!(patched["revision"], json!(1));

        for body in [
            json!({ "project_id": "missing" }),
            json!({ "project_id": null }),
        ] {
            let (status, error) = patch_issue(&app, LOCAL_TENANT_ID, &explicit_id, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert!(error["error"]["fields"]["project_id"].is_string());
        }

        let (status, error) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Unknown", "project_id": "missing" }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "project_id", "unknown");
    }

    #[tokio::test]
    async fn list_filters_by_multiple_statuses_and_priorities() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        for (title, status, priority) in [
            ("Backlog high", "backlog", "high"),
            ("Backlog low", "backlog", "low"),
            ("Todo high", "todo", "high"),
            ("Todo medium", "todo", "medium"),
            ("Done high", "done", "high"),
        ] {
            create(
                &app,
                LOCAL_TENANT_ID,
                json!({ "title": title, "status": status, "priority": priority }),
            )
            .await;
        }

        // Values within one filter match any listed value; filters combine
        // with AND.
        let (status, payload) = list_issues(
            &app,
            LOCAL_TENANT_ID,
            "status=backlog,todo&priority=high,medium",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["total"], json!(3));
        assert_eq!(
            titles_of(&payload),
            ["Backlog high", "Todo medium", "Todo high"]
        );

        // Surrounding whitespace and duplicate values are tolerated.
        let (_, payload) = list_issues(
            &app,
            LOCAL_TENANT_ID,
            "status=%20backlog%20,backlog&priority=low,none",
        )
        .await;
        assert_eq!(payload["total"], json!(1));
        assert_eq!(titles_of(&payload), ["Backlog low"]);

        // A comma-separated value that matches nothing yields an empty page.
        let (_, payload) = list_issues(&app, LOCAL_TENANT_ID, "status=cancelled").await;
        assert_eq!(payload["total"], json!(0));
        assert_eq!(payload["items"], json!([]));
    }

    #[tokio::test]
    async fn list_filters_by_multiple_labels() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());

        let (_, both) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Both" })).await;
        let (_, first_only) = create(&app, LOCAL_TENANT_ID, json!({ "title": "First" })).await;
        let (_, second_only) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Second" })).await;
        create(&app, LOCAL_TENANT_ID, json!({ "title": "None" })).await;

        let first = "01930000-0000-7000-8000-000000000001";
        let second = "01930000-0000-7000-8000-000000000002";
        for (id, name) in [(first, "bug"), (second, "feature")] {
            query(
                "INSERT INTO label (id, tenant_id, name, color, created_at) \
                 VALUES (?, ?, ?, '#ef4444', '2026-11-27T00:00:00Z')",
            )
            .bind(id)
            .bind(LOCAL_TENANT_ID.to_string())
            .bind(name)
            .execute(&state.pool)
            .await
            .expect("label should be inserted");
        }
        for (issue, labels) in [
            (&both, vec![first, second]),
            (&first_only, vec![first]),
            (&second_only, vec![second]),
        ] {
            for label in labels {
                query("INSERT INTO issue_label (tenant_id, issue_id, label_id) VALUES (?, ?, ?)")
                    .bind(LOCAL_TENANT_ID.to_string())
                    .bind(created_id(issue))
                    .bind(label)
                    .execute(&state.pool)
                    .await
                    .expect("issue label should be inserted");
            }
        }

        // Multiple labels match issues carrying any of them.
        let (status, payload) =
            list_issues(&app, LOCAL_TENANT_ID, &format!("label_id={first},{second}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["total"], json!(3));

        // Label and status filters combine with AND.
        query("UPDATE issue SET status = 'todo' WHERE id = ?")
            .bind(created_id(&first_only))
            .execute(&state.pool)
            .await
            .expect("issue status should be updated");
        let (_, payload) = list_issues(
            &app,
            LOCAL_TENANT_ID,
            &format!("label_id={first},{second}&status=todo"),
        )
        .await;
        assert_eq!(payload["total"], json!(1));
        assert_eq!(titles_of(&payload), ["First"]);
    }

    #[tokio::test]
    async fn list_combines_every_filter_with_and() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());

        let (_, match_all) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Login bug", "status": "todo", "priority": "high" }),
        )
        .await;
        create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Login polish", "status": "todo", "priority": "low" }),
        )
        .await;
        create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Docs bug", "status": "backlog", "priority": "high" }),
        )
        .await;

        let label_id = "01930000-0000-7000-8000-000000000003";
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
            .bind(created_id(&match_all))
            .bind(label_id)
            .execute(&state.pool)
            .await
            .expect("issue label should be inserted");

        let (status, payload) = list_issues(
            &app,
            LOCAL_TENANT_ID,
            &format!("status=todo&priority=high&label_id={label_id}&q=login"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["total"], json!(1));
        assert_eq!(titles_of(&payload), ["Login bug"]);
    }

    #[tokio::test]
    async fn list_rejects_invalid_multi_value_filters() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, error) = list_issues(&app, LOCAL_TENANT_ID, "status=todo,nope").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "status", "unknown");

        let (status, error) = list_issues(&app, LOCAL_TENANT_ID, "priority=high,critical").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "priority", "invalid");

        let label_id = "01930000-0000-7000-8000-000000000001";
        let (status, error) = list_issues(
            &app,
            LOCAL_TENANT_ID,
            &format!("label_id={label_id},not-a-uuid"),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "label_id", "invalid");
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

    // ---- move -----------------------------------------------------------

    #[tokio::test]
    async fn move_into_empty_column_uses_initial_position() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Move me" })).await;
        let id = created_id(&created);

        let (status, payload) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({ "status": "in_progress", "before_id": null, "after_id": null }),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["issue"]["status"], "in_progress");
        assert_eq!(payload["issue"]["position"], json!(1024.0));
        assert_eq!(payload["issue"]["revision"], json!(1));
        assert_eq!(payload["sibling_updates"], json!([]));
    }

    #[tokio::test]
    async fn move_orders_top_bottom_and_middle() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, anchor) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Anchor", "status": "todo" }),
        )
        .await;
        let anchor_id = created_id(&anchor);
        let (_, moved) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Moved" })).await;
        let moved_id = created_id(&moved);

        // Three cards already in the target column: the moved card can be
        // placed above `Anchor`, between `Anchor` and `After`, and below `After`.
        let (_, after) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "After", "status": "todo" }),
        )
        .await;
        let after_id = created_id(&after);

        // New issues are inserted at the top, so the column reads
        // [After, Anchor] when `moved` arrives from backlog.
        //
        // Top: `after_id` names the current first card.
        let (status, payload) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &moved_id,
            json!({ "status": "todo", "before_id": null, "after_id": after_id }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["issue"]["position"], json!(-1024.0));
        assert_eq!(payload["issue"]["revision"], json!(1));

        // Repeating the same move is a no-op: same position, same revision.
        let (status, payload) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &moved_id,
            json!({ "status": "todo", "before_id": null, "after_id": after_id }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["issue"]["position"], json!(-1024.0));
        assert_eq!(payload["issue"]["revision"], json!(1));

        let (_, list) = list_issues(&app, LOCAL_TENANT_ID, "status=todo").await;
        assert_eq!(titles_of(&list), ["Moved", "After", "Anchor"]);

        // Middle: `before_id` names the card above the slot.
        let (status, payload) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &moved_id,
            json!({ "status": "todo", "before_id": after_id, "after_id": anchor_id }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["issue"]["position"], json!(512.0));
        assert_eq!(payload["issue"]["revision"], json!(2));

        let (_, list) = list_issues(&app, LOCAL_TENANT_ID, "status=todo").await;
        assert_eq!(titles_of(&list), ["After", "Moved", "Anchor"]);

        // Bottom: `after_id` is null at the end of the column.
        let (status, payload) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &moved_id,
            json!({ "status": "todo", "before_id": anchor_id, "after_id": null }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["issue"]["position"], json!(2048.0));
        assert_eq!(payload["issue"]["revision"], json!(3));

        let (_, list) = list_issues(&app, LOCAL_TENANT_ID, "status=todo").await;
        assert_eq!(titles_of(&list), ["After", "Anchor", "Moved"]);
    }

    #[tokio::test]
    async fn move_reorders_within_the_same_column() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, first) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "First", "status": "todo" }),
        )
        .await;
        let first_id = created_id(&first);
        let (_, second) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Second", "status": "todo" }),
        )
        .await;
        let second_id = created_id(&second);
        let (_, third) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Third", "status": "todo" }),
        )
        .await;
        let third_id = created_id(&third);

        assert_eq!(
            titles_of(&list_issues(&app, LOCAL_TENANT_ID, "status=todo").await.1),
            ["Third", "Second", "First"]
        );

        // Moving a card to the top of its own column is a real move, not a
        // replay: the card sits below the slot, so it must be reordered.
        let (status, payload) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &second_id,
            json!({ "status": "todo", "before_id": null, "after_id": third_id }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "moving up should succeed");
        assert_eq!(payload["issue"]["position"], json!(-2048.0));
        assert_eq!(payload["issue"]["revision"], json!(1));

        // Moving the same card back down past the card now above it must also
        // change the order, mirroring a downward drag.
        let (status, payload) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &second_id,
            json!({ "status": "todo", "before_id": first_id, "after_id": null }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "moving down should succeed");
        assert_eq!(payload["issue"]["revision"], json!(2));

        let (_, list) = list_issues(&app, LOCAL_TENANT_ID, "status=todo").await;
        assert_eq!(titles_of(&list), ["Third", "First", "Second"]);

        // Repeating the last move is still a no-op: the card is where it was.
        let (status, payload) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &second_id,
            json!({ "status": "todo", "before_id": first_id, "after_id": null }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["issue"]["revision"], json!(2));
    }

    #[tokio::test]
    async fn repeated_inserts_at_one_slot_rebalance_and_keep_order() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, bottom) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Bottom", "status": "todo" }),
        )
        .await;
        let bottom_id = created_id(&bottom);
        let (_, top) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Top", "status": "todo" }),
        )
        .await;
        let top_id = created_id(&top);

        let mut inserted = Vec::new();
        let mut rebalanced = false;
        // Each insert lands directly under `Top`, bounded above by the previous
        // newest insert. The gap above it halves each time, so one of these
        // inserts must exhaust it and renumber the column.
        let mut above = top_id.clone();
        for index in 0..25 {
            let (_, created) = create(
                &app,
                LOCAL_TENANT_ID,
                json!({ "title": format!("Insert {index}") }),
            )
            .await;
            let id = created_id(&created);

            let (status, payload) = move_issue(
                &app,
                LOCAL_TENANT_ID,
                &id,
                json!({ "status": "todo", "before_id": above, "after_id": bottom_id }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "insert {index} should succeed");
            inserted.push(id.clone());
            above = id;

            if !payload["sibling_updates"]
                .as_array()
                .expect("sibling_updates should be an array")
                .is_empty()
            {
                assert!(
                    !rebalanced,
                    "only one insert should need a rebalance, not {index}"
                );
                rebalanced = true;
            }
        }
        assert!(
            rebalanced,
            "inserting 25 cards at one slot should exhaust the gap and rebalance"
        );

        let (_, list) = list_issues(&app, LOCAL_TENANT_ID, "status=todo").await;
        let titles = titles_of(&list);
        assert_eq!(titles.first().map(String::as_str), Some("Top"));
        assert_eq!(titles.last().map(String::as_str), Some("Bottom"));
        // Each insert was placed directly under `Top`, so `Insert 0` ends up
        // right below it and every later insert is pushed one slot further down.
        let expected: Vec<String> = std::iter::once("Top".to_owned())
            .chain(inserted.iter().map(|id| {
                list["items"]
                    .as_array()
                    .expect("items")
                    .iter()
                    .find(|item| item["id"] == json!(id))
                    .and_then(|item| item["title"].as_str())
                    .expect("inserted issue should be listed")
                    .to_owned()
            }))
            .chain(std::iter::once("Bottom".to_owned()))
            .collect();
        assert_eq!(titles, expected);

        // The positions stay strictly increasing so a restart preserves order.
        let positions = list["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|item| item["position"].as_f64().expect("position"))
            .collect::<Vec<_>>();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[tokio::test]
    async fn move_missing_issue_returns_not_found() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, error) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &Uuid::now_v7().to_string(),
            json!({ "status": "todo" }),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(error["error"]["code"], "not_found");
    }

    #[tokio::test]
    async fn move_cross_tenant_issue_returns_not_found() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Mine" })).await;
        let id = created_id(&created);

        let (status, error) = move_issue(&app, TENANT2, &id, json!({ "status": "todo" })).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(error["error"]["code"], "not_found");

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(fetched["status"], "backlog");
        assert_eq!(fetched["revision"], json!(0));
    }

    #[tokio::test]
    async fn move_anchor_from_another_tenant_returns_not_found() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        let (_, mine) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Mine", "status": "todo" }),
        )
        .await;
        let mine_id = created_id(&mine);
        let (_, theirs) = create(&app, TENANT2, json!({ "title": "Theirs" })).await;
        let theirs_id = created_id(&theirs);

        for field in ["before_id", "after_id"] {
            let mut body = json!({ "status": "todo", "before_id": null, "after_id": null });
            body[field] = json!(theirs_id);
            let (status, error) = move_issue(&app, LOCAL_TENANT_ID, &mine_id, body).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{field} should be hidden");
            assert_eq!(error["error"]["code"], "not_found");
        }

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &mine_id).await;
        assert_eq!(fetched["revision"], json!(0));
    }

    #[tokio::test]
    async fn move_self_or_duplicate_anchor_is_rejected() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Self" })).await;
        let id = created_id(&created);

        let (status, error) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({ "status": "todo", "before_id": id, "after_id": null }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "before_id", "self");

        let (status, error) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({ "status": "todo", "before_id": id, "after_id": id }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        // The self-check runs first, so the duplicate check never sees this pair.
        assert_field_error(&error, "before_id", "self");
        assert_field_error(&error, "after_id", "self");

        let (_, anchor) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Anchor", "status": "todo" }),
        )
        .await;
        let anchor_id = created_id(&anchor);
        let (status, error) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({ "status": "todo", "before_id": anchor_id, "after_id": anchor_id }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "before_id", "duplicate");
        assert_field_error(&error, "after_id", "duplicate");

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(fetched["revision"], json!(0));
    }

    #[tokio::test]
    async fn move_rejects_missing_or_unknown_status() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Status" })).await;
        let id = created_id(&created);

        let (status, error) = move_issue(&app, LOCAL_TENANT_ID, &id, json!({})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "status", "required");

        let (status, error) =
            move_issue(&app, LOCAL_TENANT_ID, &id, json!({ "status": "nope" })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "status", "unknown");
    }

    #[tokio::test]
    async fn move_is_idempotent_and_bumps_revision_once() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Retry" })).await;
        let id = created_id(&created);

        let body = json!({ "status": "done", "before_id": null, "after_id": null });
        let (status, first) = move_issue(&app, LOCAL_TENANT_ID, &id, body.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first["issue"]["revision"], json!(1));

        let (status, second) = move_issue(&app, LOCAL_TENANT_ID, &id, body).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(second["issue"], first["issue"]);
        assert_eq!(second["sibling_updates"], json!([]));
    }

    #[tokio::test]
    async fn move_conflicts_return_position_conflict() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, one) = create(&app, LOCAL_TENANT_ID, json!({ "title": "One" })).await;
        let one_id = created_id(&one);
        let (_, two) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Two" })).await;
        let two_id = created_id(&two);
        let (_, three) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Three" })).await;
        created_id(&three);
        let (_, four) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Four" })).await;
        let four_id = created_id(&four);

        // Non-adjacent anchors: `Three` sits between `Two` and `Four`.
        let (status, error) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &one_id,
            json!({ "status": "backlog", "before_id": two_id, "after_id": four_id }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["error"]["code"], "position_conflict");

        // An anchor that is not in the target column.
        let (status, error) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &one_id,
            json!({ "status": "todo", "before_id": two_id, "after_id": null }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["error"]["code"], "position_conflict");

        // Two null anchors do not describe the top of a non-empty column.
        let (status, error) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &one_id,
            json!({ "status": "backlog", "before_id": null, "after_id": null }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["error"]["code"], "position_conflict");

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &one_id).await;
        assert_eq!(fetched["revision"], json!(0));
        assert_eq!(fetched["position"], json!(1024.0));
    }

    #[tokio::test]
    async fn move_deleted_neighbour_returns_conflict() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, anchor) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Anchor", "status": "todo" }),
        )
        .await;
        let anchor_id = created_id(&anchor);
        let (_, moved) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Moved" })).await;
        let moved_id = created_id(&moved);

        let (status, _) = delete_issue(&app, LOCAL_TENANT_ID, &anchor_id).await;
        assert_eq!(status, StatusCode::OK);

        let (status, error) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &moved_id,
            json!({ "status": "todo", "before_id": anchor_id, "after_id": null }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["error"]["code"], "position_conflict");
    }

    #[tokio::test]
    async fn move_expected_guards_reject_stale_requests() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Guarded" })).await;
        let id = created_id(&created);

        let (status, error) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({ "status": "todo", "expected_revision": 5 }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["error"]["code"], "revision_conflict");

        let (status, error) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({ "status": "todo", "expected_status": "done" }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["error"]["code"], "revision_conflict");

        let (status, moved) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({ "status": "todo", "expected_revision": 0, "expected_status": "backlog" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(moved["issue"]["revision"], json!(1));
    }

    #[tokio::test]
    async fn move_rejects_archived_issue() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Archived" })).await;
        let id = created_id(&created);
        delete_issue(&app, LOCAL_TENANT_ID, &id).await;

        let (status, error) =
            move_issue(&app, LOCAL_TENANT_ID, &id, json!({ "status": "todo" })).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(error["error"]["code"], "not_found");
    }

    #[tokio::test]
    async fn move_isolated_per_tenant() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Mine", "status": "todo" }),
        )
        .await;
        let (_, theirs) = create(&app, TENANT2, json!({ "title": "Theirs" })).await;
        let theirs_id = created_id(&theirs);

        let (status, payload) = move_issue(
            &app,
            TENANT2,
            &theirs_id,
            json!({ "status": "backlog", "before_id": null, "after_id": null }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["issue"]["position"], json!(1024.0));

        // Same tenant, other column: the position starts at 1024 again and the
        // moved card does not disturb the first tenant's column.
        let (_, list) = list_issues(&app, LOCAL_TENANT_ID, "status=todo").await;
        assert_eq!(list["items"][0]["position"], json!(1024.0));
        assert_eq!(list["total"], json!(1));
    }

    #[tokio::test]
    async fn move_order_survives_restart() {
        let (temp_dir, state) = state().await;
        let database_url = test_support::database_url(&temp_dir);
        let app = crate::router(state.clone());
        let (_, anchor) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Anchor", "status": "todo" }),
        )
        .await;
        let anchor_id = created_id(&anchor);
        let (_, moved) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Moved" })).await;
        let moved_id = created_id(&moved);

        let (status, _) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &moved_id,
            json!({ "status": "todo", "before_id": null, "after_id": anchor_id }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        state.pool.close().await;

        let restarted = test_support::state_at(&database_url).await;
        let app = crate::router(restarted);
        let (_, list) = list_issues(&app, LOCAL_TENANT_ID, "status=todo").await;
        assert_eq!(titles_of(&list), ["Moved", "Anchor"]);
    }

    #[tokio::test]
    async fn concurrent_moves_of_different_cards_keep_the_column_consistent() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        // Four anchors occupy `todo`; two outside cards are moved concurrently
        // into two genuinely disjoint slots (A/B and C/D). Neither request
        // touches the other's anchors, so both must succeed.
        let mut anchors = Vec::new();
        for index in 0..4 {
            let (_, created) = create(
                &app,
                LOCAL_TENANT_ID,
                json!({ "title": format!("Anchor {index}"), "status": "todo" }),
            )
            .await;
            anchors.push(created_id(&created));
        }
        // New issues land on top, so the creation order is bottom-to-top.
        anchors.reverse();

        let mut movers = Vec::new();
        for index in 0..2 {
            let (_, created) = create(
                &app,
                LOCAL_TENANT_ID,
                json!({ "title": format!("Mover {index}") }),
            )
            .await;
            movers.push(created_id(&created));
        }

        let moves = [
            (movers[0].clone(), anchors[0].clone(), anchors[1].clone()),
            (movers[1].clone(), anchors[2].clone(), anchors[3].clone()),
        ];
        let mut tasks = Vec::new();
        for (id, before, after) in moves {
            let app = app.clone();
            tasks.push(tokio::spawn(async move {
                move_issue(
                    &app,
                    LOCAL_TENANT_ID,
                    &id,
                    json!({ "status": "todo", "before_id": before, "after_id": after }),
                )
                .await
                .0
            }));
        }

        for task in tasks {
            let status = task.await.expect("move task should finish");
            assert_eq!(status, StatusCode::OK, "disjoint slots should both succeed");
        }

        let (_, list) = list_issues(&app, LOCAL_TENANT_ID, "status=todo").await;
        assert_eq!(list["total"], json!(6));
        let positions = list["items"]
            .as_array()
            .expect("items should be an array")
            .iter()
            .map(|item| item["position"].as_f64().expect("position"))
            .collect::<Vec<_>>();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "positions must stay strictly ordered after concurrent moves"
        );
    }

    #[tokio::test]
    async fn concurrent_moves_into_one_slot_report_conflicts() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        // Eight cards race into the single slot between `Top` and `Bottom`.
        // Exactly one may win; the rest must report `409 position_conflict`
        // because their neighbours are no longer adjacent.
        let (_, bottom) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Bottom", "status": "todo" }),
        )
        .await;
        let bottom_id = created_id(&bottom);
        let (_, top) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Top", "status": "todo" }),
        )
        .await;
        let top_id = created_id(&top);

        let mut ids = Vec::new();
        for index in 0..8 {
            let (_, created) = create(
                &app,
                LOCAL_TENANT_ID,
                json!({ "title": format!("Racer {index}") }),
            )
            .await;
            ids.push(created_id(&created));
        }

        let mut tasks = Vec::new();
        for id in ids {
            let app = app.clone();
            let above = top_id.clone();
            let below = bottom_id.clone();
            tasks.push(tokio::spawn(async move {
                move_issue(
                    &app,
                    LOCAL_TENANT_ID,
                    &id,
                    json!({ "status": "todo", "before_id": above, "after_id": below }),
                )
                .await
            }));
        }

        let mut succeeded = 0;
        for task in tasks {
            let (status, payload) = task.await.expect("move task should finish");
            match status {
                StatusCode::OK => {
                    succeeded += 1;
                    assert_eq!(payload["issue"]["status"], "todo");
                }
                StatusCode::CONFLICT => {
                    assert_eq!(payload["error"]["code"], "position_conflict");
                }
                other => panic!("unexpected concurrent move status {other}"),
            }
        }
        assert_eq!(succeeded, 1, "only one racer may win the contested slot");

        let (_, list) = list_issues(&app, LOCAL_TENANT_ID, "status=todo").await;
        // The two anchors plus the single racer that won the slot; losers stay
        // in `backlog`.
        assert_eq!(list["total"], json!(3));
        let positions = list["items"]
            .as_array()
            .expect("items should be an array")
            .iter()
            .map(|item| item["position"].as_f64().expect("position"))
            .collect::<Vec<_>>();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "positions must stay strictly ordered after a contested slot"
        );
    }

    #[tokio::test]
    async fn move_rebalance_does_not_bump_sibling_revisions() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());

        let (_, bottom) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Bottom", "status": "todo" }),
        )
        .await;
        let bottom_id = created_id(&bottom);
        let (_, top) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Top", "status": "todo" }),
        )
        .await;
        let top_id = created_id(&top);

        // Force the gap below 1e-3, then insert there to trigger a rebalance.
        query("UPDATE issue SET position = 1024.0 WHERE id = ?")
            .bind(&top_id)
            .execute(&state.pool)
            .await
            .expect("top position should be narrowed");
        query("UPDATE issue SET position = 1024.0005 WHERE id = ?")
            .bind(&bottom_id)
            .execute(&state.pool)
            .await
            .expect("bottom position should be narrowed");

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Middle" })).await;
        let middle_id = created_id(&created);

        let (status, payload) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &middle_id,
            json!({ "status": "todo", "before_id": top_id, "after_id": bottom_id }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let siblings = payload["sibling_updates"]
            .as_array()
            .expect("sibling_updates should be an array");
        assert_eq!(
            siblings.len(),
            2,
            "both narrow anchors should be renumbered"
        );
        assert_eq!(payload["issue"]["position"], json!(1025.0));
        assert_eq!(payload["issue"]["revision"], json!(1));

        // Sibling cards keep revision 0: a rebalance is not a user edit.
        for id in [&top_id, &bottom_id] {
            let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, id).await;
            assert_eq!(fetched["revision"], json!(0));
        }

        let (_, list) = list_issues(&app, LOCAL_TENANT_ID, "status=todo").await;
        assert_eq!(titles_of(&list), ["Top", "Middle", "Bottom"]);
        assert_eq!(list["items"][0]["position"], json!(1.0));
        assert_eq!(list["items"][2]["position"], json!(2049.0));
    }

    #[tokio::test]
    async fn creates_nested_issue_and_lists_direct_children() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, parent) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Parent" })).await;
        let parent_id = created_id(&parent);
        assert!(parent["parent_id"].is_null());
        assert!(parent["parent"].is_null());
        assert_eq!(
            parent["subtask_progress"],
            json!({ "total": 0, "completed": 0 })
        );

        let (status, child) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Child", "parent_id": parent_id }),
        )
        .await;

        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(child["parent_id"], json!(parent_id));
        assert_eq!(child["parent"]["id"], json!(parent_id));
        assert_eq!(child["parent"]["number"], json!(1));
        assert_eq!(child["parent"]["title"], "Parent");
        assert!(child["parent"]["archived_at"].is_null());

        let (status, children) = children_of(&app, LOCAL_TENANT_ID, &parent_id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(children["total"], json!(1));
        assert_eq!(titles_of(&children), ["Child"]);

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &parent_id).await;
        assert_eq!(
            fetched["subtask_progress"],
            json!({ "total": 1, "completed": 0 })
        );
    }

    #[tokio::test]
    async fn children_endpoint_lists_only_one_level() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, parent) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Parent" })).await;
        let parent_id = created_id(&parent);
        let (_, child) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Child", "parent_id": parent_id }),
        )
        .await;
        let child_id = created_id(&child);
        let (_, grandchild) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Grandchild", "parent_id": child_id }),
        )
        .await;

        assert_eq!(
            grandchild["parent"]["title"], "Child",
            "the embedded parent names the direct parent only"
        );

        let (_, parent_children) = children_of(&app, LOCAL_TENANT_ID, &parent_id).await;
        assert_eq!(titles_of(&parent_children), ["Child"]);
        assert_eq!(parent_children["total"], json!(1));

        let (_, child_children) = children_of(&app, LOCAL_TENANT_ID, &child_id).await;
        assert_eq!(titles_of(&child_children), ["Grandchild"]);

        let (_, fetched_parent) = get_issue(&app, LOCAL_TENANT_ID, &parent_id).await;
        assert_eq!(
            fetched_parent["subtask_progress"],
            json!({ "total": 1, "completed": 0 }),
            "a finishing grandchild must not count towards the parent"
        );
    }

    #[tokio::test]
    async fn subtask_progress_counts_only_direct_children() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, parent) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Parent" })).await;
        let parent_id = created_id(&parent);
        let (_, child_one) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Child one", "parent_id": parent_id }),
        )
        .await;
        let child_one_id = created_id(&child_one);
        let (_, child_two) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Child two", "status": "todo", "parent_id": parent_id }),
        )
        .await;
        let child_two_id = created_id(&child_two);
        let (_, grandchild) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Grandchild", "status": "done", "parent_id": child_one_id }),
        )
        .await;
        let grandchild_id = created_id(&grandchild);

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &parent_id).await;
        assert_eq!(
            fetched["subtask_progress"],
            json!({ "total": 2, "completed": 0 }),
            "a done grandchild is not a direct child"
        );

        let (_, fetched_child) = get_issue(&app, LOCAL_TENANT_ID, &child_one_id).await;
        assert_eq!(
            fetched_child["subtask_progress"],
            json!({ "total": 1, "completed": 1 })
        );

        // Completing one direct child moves the parent to partial completion.
        // The `done` column already holds the grandchild, so the slot must name
        // the card above it.
        let (status, _) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &child_one_id,
            json!({ "status": "done", "before_id": grandchild_id }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &parent_id).await;
        assert_eq!(
            fetched["subtask_progress"],
            json!({ "total": 2, "completed": 1 })
        );

        // `cancelled` is a closed status and also counts as completed.
        let (status, _) = move_issue(
            &app,
            LOCAL_TENANT_ID,
            &child_two_id,
            json!({ "status": "cancelled" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &parent_id).await;
        assert_eq!(
            fetched["subtask_progress"],
            json!({ "total": 2, "completed": 2 })
        );
    }

    #[tokio::test]
    async fn archived_children_are_hidden_and_not_counted() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, parent) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Parent" })).await;
        let parent_id = created_id(&parent);
        let (_, child) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Child", "parent_id": parent_id }),
        )
        .await;
        let child_id = created_id(&child);

        let (status, _) = delete_issue(&app, LOCAL_TENANT_ID, &child_id).await;
        assert_eq!(status, StatusCode::OK);

        let (_, children) = children_of(&app, LOCAL_TENANT_ID, &parent_id).await;
        assert_eq!(children["total"], json!(0));

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &parent_id).await;
        assert_eq!(
            fetched["subtask_progress"],
            json!({ "total": 0, "completed": 0 })
        );
    }

    #[tokio::test]
    async fn rejects_self_parent_and_parent_cycles() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, a) = create(&app, LOCAL_TENANT_ID, json!({ "title": "A" })).await;
        let a_id = created_id(&a);
        let (_, b) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "B", "parent_id": a_id }),
        )
        .await;
        let b_id = created_id(&b);
        let (_, c) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "C", "parent_id": b_id }),
        )
        .await;
        let c_id = created_id(&c);

        let (status, error) =
            patch_issue(&app, LOCAL_TENANT_ID, &a_id, json!({ "parent_id": a_id })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "parent_id", "cycle");

        // A -> C would close the A -> B -> C chain.
        let (status, error) =
            patch_issue(&app, LOCAL_TENANT_ID, &a_id, json!({ "parent_id": c_id })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "parent_id", "cycle");

        // Detaching B breaks the chain, so A can move under C afterwards.
        let (status, detached) =
            patch_issue(&app, LOCAL_TENANT_ID, &b_id, json!({ "parent_id": null })).await;
        assert_eq!(status, StatusCode::OK);
        assert!(detached["parent_id"].is_null());
        assert!(detached["parent"].is_null());

        let (status, reparented) =
            patch_issue(&app, LOCAL_TENANT_ID, &a_id, json!({ "parent_id": c_id })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(reparented["parent_id"], json!(c_id));
        assert_eq!(reparented["parent"]["title"], "C");
    }

    #[tokio::test]
    async fn rejects_unknown_and_cross_tenant_parents() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        let (_, foreign) = create(&app, TENANT2, json!({ "title": "Foreign" })).await;
        let foreign_id = created_id(&foreign);

        let (status, error) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Child", "parent_id": foreign_id }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "parent_id", "unknown");

        let (status, error) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Child", "parent_id": "not-a-uuid" }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "parent_id", "invalid");

        let (_, child) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Child" })).await;
        let child_id = created_id(&child);
        let (status, error) = patch_issue(
            &app,
            LOCAL_TENANT_ID,
            &child_id,
            json!({ "parent_id": foreign_id }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "parent_id", "unknown");

        // The other tenant's issue is invisible to this tenant's children list.
        let (status, _) = children_of(&app, LOCAL_TENANT_ID, &foreign_id).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, _) = children_of(
            &app,
            LOCAL_TENANT_ID,
            "01930000-0000-7000-8000-000000000000",
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn archiving_parent_keeps_children_and_marks_parent_archived() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, parent) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Parent" })).await;
        let parent_id = created_id(&parent);
        let (_, child) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Child", "parent_id": parent_id }),
        )
        .await;
        let child_id = created_id(&child);

        let (status, archived) = delete_issue(&app, LOCAL_TENANT_ID, &parent_id).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!archived["archived_at"].is_null());

        let (status, fetched_child) = get_issue(&app, LOCAL_TENANT_ID, &child_id).await;
        assert_eq!(status, StatusCode::OK);
        assert!(fetched_child["archived_at"].is_null());
        assert_eq!(fetched_child["parent_id"], json!(parent_id));
        assert!(
            !fetched_child["parent"]["archived_at"].is_null(),
            "the child must report that its parent is archived"
        );

        let (status, children) = children_of(&app, LOCAL_TENANT_ID, &parent_id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(titles_of(&children), ["Child"]);
    }

    #[tokio::test]
    async fn patching_the_same_parent_is_a_noop() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, parent) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Parent" })).await;
        let parent_id = created_id(&parent);
        let (_, child) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Child", "parent_id": parent_id }),
        )
        .await;
        let child_id = created_id(&child);

        let (status, unchanged) = patch_issue(
            &app,
            LOCAL_TENANT_ID,
            &child_id,
            json!({ "parent_id": parent_id }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(unchanged["revision"], json!(0));
    }

    #[tokio::test]
    async fn batch_updates_status_priority_and_labels() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());

        let (_, first) = create(&app, LOCAL_TENANT_ID, json!({ "title": "A" })).await;
        let (_, second) = create(&app, LOCAL_TENANT_ID, json!({ "title": "B" })).await;
        let first_id = created_id(&first);
        let second_id = created_id(&second);

        let label_id = "01930000-0000-7000-8000-000000000010";
        add_label(&state, label_id, "bug").await;

        let (status, payload) = batch_issues(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "issue_ids": [first_id, second_id],
                "patch": {
                    "status": "todo",
                    "priority": "high",
                    "label_ids": [label_id]
                }
            }),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["updated"], json!(2));
        assert_eq!(payload["unchanged"], json!(0));
        assert_eq!(payload["skipped"], json!(0));
        assert_eq!(payload["results"][0]["outcome"], "updated");
        assert_eq!(payload["results"][0]["issue"]["labels"][0]["name"], "bug");

        for id in [&first_id, &second_id] {
            let (status, issue) = get_issue(&app, LOCAL_TENANT_ID, id).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(issue["status"], "todo");
            assert_eq!(issue["priority"], "high");
            assert_eq!(issue["labels"][0]["id"], json!(label_id));
        }

        // Both cards moved into the same column; the move logic must keep the
        // stored positions distinct.
        let (_, todo) = list_issues(&app, LOCAL_TENANT_ID, "status=todo").await;
        assert_eq!(todo["total"], json!(2));
        let positions = todo["items"]
            .as_array()
            .expect("items should be an array")
            .iter()
            .map(|item| item["position"].as_f64().expect("position"))
            .collect::<Vec<_>>();
        assert_eq!(positions.len(), 2);
        assert_ne!(positions[0], positions[1]);
    }

    #[tokio::test]
    async fn batch_reports_archived_cross_tenant_and_missing_issues() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        let (_, mine) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Mine" })).await;
        let mine_id = created_id(&mine);
        let (_, gone) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Gone" })).await;
        let gone_id = created_id(&gone);
        let (status, _) = delete_issue(&app, LOCAL_TENANT_ID, &gone_id).await;
        assert_eq!(status, StatusCode::OK);

        let (_, theirs) = create(&app, TENANT2, json!({ "title": "Theirs" })).await;
        let theirs_id = created_id(&theirs);
        let missing_id = "01930000-0000-7000-8000-0000000000ff";

        let (status, payload) = batch_issues(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "issue_ids": [mine_id, gone_id, theirs_id, missing_id],
                "patch": { "priority": "low" }
            }),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["updated"], json!(1));
        assert_eq!(payload["skipped"], json!(3));
        assert_eq!(payload["results"][0]["outcome"], "updated");
        assert_eq!(payload["results"][1]["outcome"], "skipped");
        assert_eq!(payload["results"][1]["code"], "archived");
        assert_eq!(payload["results"][2]["code"], "not_found");
        assert_eq!(payload["results"][3]["code"], "not_found");

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &mine_id).await;
        assert_eq!(fetched["priority"], "low");

        // The other tenant's issue was not touched.
        let (_, foreign) = get_issue(&app, TENANT2, &created_id(&theirs)).await;
        assert_eq!(foreign["priority"], "none");
        assert_eq!(foreign["revision"], json!(0));
    }

    #[tokio::test]
    async fn batch_with_no_eligible_issues_writes_nothing() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        let (_, theirs) = create(&app, TENANT2, json!({ "title": "Theirs" })).await;
        let theirs_id = created_id(&theirs);

        let (status, payload) = batch_issues(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "issue_ids": [theirs_id],
                "patch": { "priority": "urgent" }
            }),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["updated"], json!(0));
        assert_eq!(payload["skipped"], json!(1));
        assert_eq!(payload["results"][0]["code"], "not_found");

        let (_, foreign) = get_issue(&app, TENANT2, &created_id(&theirs)).await;
        assert_eq!(foreign["priority"], "none");
        assert_eq!(foreign["revision"], json!(0));
    }

    #[tokio::test]
    async fn batch_reports_unchanged_items_without_bumping_revision() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Same", "priority": "high" }),
        )
        .await;
        let id = created_id(&created);

        let (status, payload) = batch_issues(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "issue_ids": [id],
                "patch": { "priority": "high" }
            }),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["updated"], json!(0));
        assert_eq!(payload["unchanged"], json!(1));
        assert_eq!(payload["results"][0]["outcome"], "unchanged");

        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &created_id(&created)).await;
        assert_eq!(fetched["revision"], json!(0));
    }

    #[tokio::test]
    async fn batch_archive_updates_list_and_reports_already_archived() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, first) = create(&app, LOCAL_TENANT_ID, json!({ "title": "First" })).await;
        let (_, second) = create(&app, LOCAL_TENANT_ID, json!({ "title": "Second" })).await;
        let first_id = created_id(&first);
        let second_id = created_id(&second);

        let (status, payload) = batch_issues(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "issue_ids": [first_id, second_id],
                "patch": { "archive": true }
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["updated"], json!(2));

        let (_, active) = list_issues(&app, LOCAL_TENANT_ID, "").await;
        assert_eq!(active["total"], json!(0));
        let (_, all) = list_issues(&app, LOCAL_TENANT_ID, "include_archived=true").await;
        assert_eq!(all["total"], json!(2));

        let (_, archived) = get_issue(&app, LOCAL_TENANT_ID, &created_id(&first)).await;
        assert!(!archived["archived_at"].is_null());

        let (status, second_pass) = batch_issues(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "issue_ids": [created_id(&first)],
                "patch": { "archive": true }
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(second_pass["skipped"], json!(1));
        assert_eq!(second_pass["results"][0]["code"], "archived");
    }

    #[tokio::test]
    async fn batch_rejects_invalid_requests_before_writing() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, created) = create(&app, LOCAL_TENANT_ID, json!({ "title": "One" })).await;
        let id = created_id(&created);

        let (status, error) = batch_issues(
            &app,
            LOCAL_TENANT_ID,
            json!({ "issue_ids": [], "patch": { "priority": "low" } }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "issue_ids", "required");

        let too_many = (0..201)
            .map(|index| format!("01930000-0000-7000-8000-{index:012}"))
            .collect::<Vec<_>>();
        let (status, error) = batch_issues(
            &app,
            LOCAL_TENANT_ID,
            json!({ "issue_ids": too_many, "patch": { "priority": "low" } }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "issue_ids", "too_many");

        let (status, error) =
            batch_issues(&app, LOCAL_TENANT_ID, json!({ "issue_ids": [id] })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "patch", "required");

        let (status, error) = batch_issues(
            &app,
            LOCAL_TENANT_ID,
            json!({ "issue_ids": [id], "patch": { "priority": "blocker" } }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "priority", "invalid");

        let (status, error) = batch_issues(
            &app,
            LOCAL_TENANT_ID,
            json!({ "issue_ids": [id], "patch": { "status": "shipping" } }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "status", "unknown");

        let (status, error) = batch_issues(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "issue_ids": [id],
                "patch": {
                    "label_ids": ["01930000-0000-7000-8000-000000000099"]
                }
            }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "label_ids", "unknown");

        let (status, error) = batch_issues(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "issue_ids": [id],
                "patch": { "archive": true, "priority": "low" }
            }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "archive", "conflict");

        // Every rejection above was synchronous, so the issue is untouched.
        let (_, fetched) = get_issue(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(fetched["priority"], "none");
        assert_eq!(fetched["revision"], json!(0));
    }

    #[tokio::test]
    async fn list_sorts_by_whitelisted_columns() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        create(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "title": "Beta",
                "status": "todo",
                "priority": "medium",
                "due_date": "2026-12-02"
            }),
        )
        .await;
        create(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "title": "alpha",
                "status": "backlog",
                "priority": "urgent"
            }),
        )
        .await;
        create(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "title": "Gamma",
                "status": "done",
                "priority": "low",
                "due_date": "2026-12-01"
            }),
        )
        .await;

        for (query, expected) in [
            ("sort=title", ["alpha", "Beta", "Gamma"]),
            ("sort=title&order=desc", ["Gamma", "Beta", "alpha"]),
            ("sort=priority", ["alpha", "Beta", "Gamma"]),
            ("sort=status", ["alpha", "Beta", "Gamma"]),
            ("sort=status&order=desc", ["Gamma", "Beta", "alpha"]),
            ("sort=number&order=desc", ["Gamma", "alpha", "Beta"]),
            ("sort=due_date", ["Gamma", "Beta", "alpha"]),
            ("sort=due_date&order=desc", ["Beta", "Gamma", "alpha"]),
        ] {
            let (status, payload) = list_issues(&app, LOCAL_TENANT_ID, query).await;
            assert_eq!(status, StatusCode::OK, "{query}");
            assert_eq!(titles_of(&payload), expected, "{query}");
        }
    }

    #[tokio::test]
    async fn list_rejects_unknown_sort_and_order_values() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        create(&app, LOCAL_TENANT_ID, json!({ "title": "One" })).await;

        let (status, error) = list_issues(
            &app,
            LOCAL_TENANT_ID,
            "sort=title%3B%20DROP%20TABLE%20issue",
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "sort", "invalid");

        let (status, error) = list_issues(&app, LOCAL_TENANT_ID, "sort=labels").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "sort", "invalid");

        let (status, error) = list_issues(&app, LOCAL_TENANT_ID, "sort=title&order=sideways").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "order", "invalid");

        // The table survived the injection attempt.
        let (status, payload) = list_issues(&app, LOCAL_TENANT_ID, "").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["total"], json!(1));
    }
}
