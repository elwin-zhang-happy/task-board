//! HTTP routes for projects.

use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    http::StatusCode,
    routing::get,
};

use crate::{
    AppState,
    modules::projects::{
        dto::{CreateProject, Project, ProjectList, UpdateProject},
        service,
    },
    platform::{error::AppError, extract::ApiJson, tenant::TenantId},
};

/// Returns the project routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/projects", get(list).post(create))
        .route(
            "/api/projects/{id}",
            get(get_one).patch(update).delete(delete),
        )
}

async fn list(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
) -> Result<Json<ProjectList>, AppError> {
    Ok(Json(service::list(&state, tenant).await?))
}

async fn create(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    ApiJson(input): ApiJson<CreateProject>,
) -> Result<(StatusCode, Json<Project>), AppError> {
    let project = service::create(&state, tenant, input).await?;
    Ok((StatusCode::CREATED, Json(project)))
}

async fn get_one(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<Project>, AppError> {
    Ok(Json(service::get(&state, tenant, &id).await?))
}

async fn update(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<UpdateProject>,
) -> Result<Json<Project>, AppError> {
    Ok(Json(service::update(&state, tenant, &id, input).await?))
}

async fn delete(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<Project>, AppError> {
    Ok(Json(service::delete(&state, tenant, &id).await?))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::query::query;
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

    async fn create_project(app: &Router, tenant: TenantId, body: Value) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::POST, "/api/projects", tenant, Some(body)),
        )
        .await
    }

    async fn list_projects(app: &Router, tenant: TenantId) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::GET, "/api/projects", tenant, None),
        )
        .await
    }

    fn project_uri(id: &str) -> String {
        format!("/api/projects/{id}")
    }

    async fn patch_project(
        app: &Router,
        tenant: TenantId,
        id: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::PATCH, &project_uri(id), tenant, Some(body)),
        )
        .await
    }

    async fn delete_project(app: &Router, tenant: TenantId, id: &str) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::DELETE, &project_uri(id), tenant, None),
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

    fn assert_field_error(payload: &Value, field: &str, code: &str) {
        assert_eq!(payload["error"]["code"], "validation_failed");
        assert_eq!(payload["error"]["fields"][field], code);
    }

    fn names_of(payload: &Value) -> Vec<String> {
        payload["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|item| item["name"].as_str().expect("name").to_owned())
            .collect()
    }

    #[tokio::test]
    async fn lists_the_seeded_default_project() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, payload) = list_projects(&app, LOCAL_TENANT_ID).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["total"], json!(1));
        assert_eq!(names_of(&payload), ["默认项目"]);
        assert_eq!(payload["items"][0]["is_default"], json!(true));
        assert_eq!(
            payload["items"][0]["id"],
            format!("default-{LOCAL_TENANT_ID}")
        );
    }

    #[tokio::test]
    async fn creates_projects_with_palette_colors_and_unique_names() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, first) =
            create_project(&app, LOCAL_TENANT_ID, json!({ "name": "  Web  " })).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(first["name"], "Web");
        assert_eq!(first["is_default"], json!(false));
        assert_eq!(first["tenant_id"], LOCAL_TENANT_ID.to_string());
        assert!(Uuid::parse_str(first["id"].as_str().expect("id")).is_ok());
        assert!(first["color"].as_str().expect("color").starts_with('#'));

        let (status, second) = create_project(
            &app,
            LOCAL_TENANT_ID,
            json!({ "name": "App", "color": "#123456" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(second["color"], "#123456");

        let (status, error) = create_project(&app, LOCAL_TENANT_ID, json!({ "name": "Web" })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "name", "duplicate");

        let (_, payload) = list_projects(&app, LOCAL_TENANT_ID).await;
        assert_eq!(names_of(&payload), ["默认项目", "Web", "App"]);
    }

    #[tokio::test]
    async fn validates_name_and_color() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        for (body, field, code) in [
            (json!({}), "name", "required"),
            (json!({ "name": "   " }), "name", "required"),
            (json!({ "name": "a".repeat(61) }), "name", "too_long"),
            (json!({ "name": "ok", "color": "red" }), "color", "invalid"),
            (
                json!({ "name": "ok", "color": "#12345" }),
                "color",
                "invalid",
            ),
        ] {
            let (status, error) = create_project(&app, LOCAL_TENANT_ID, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_field_error(&error, field, code);
        }

        let (status, _) = create_project(
            &app,
            LOCAL_TENANT_ID,
            json!({ "name": "标".repeat(60), "color": "#ABCDEF" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn first_project_of_a_new_tenant_becomes_default() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        let (status, project) = create_project(&app, TENANT2, json!({ "name": "Only" })).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(project["is_default"], json!(true));
    }

    #[tokio::test]
    async fn patch_renames_recolors_and_rejects_duplicates() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, project) = create_project(
            &app,
            LOCAL_TENANT_ID,
            json!({ "name": "Web", "color": "#123456" }),
        )
        .await;
        let id = project["id"].as_str().expect("id").to_owned();
        create_project(&app, LOCAL_TENANT_ID, json!({ "name": "App" })).await;

        let (status, updated) =
            patch_project(&app, LOCAL_TENANT_ID, &id, json!({ "name": "Web 2" })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(updated["name"], "Web 2");
        assert_eq!(updated["color"], "#123456");

        let (status, updated) =
            patch_project(&app, LOCAL_TENANT_ID, &id, json!({ "color": "#654321" })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(updated["color"], "#654321");

        let (status, error) =
            patch_project(&app, LOCAL_TENANT_ID, &id, json!({ "name": "App" })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "name", "duplicate");

        for body in [
            json!({ "name": null }),
            json!({ "color": null }),
            json!({ "name": "" }),
            json!({ "color": "blue" }),
        ] {
            let (status, _) = patch_project(&app, LOCAL_TENANT_ID, &id, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        }

        // Saving unchanged values is a no-op, not a conflict.
        let (status, _) =
            patch_project(&app, LOCAL_TENANT_ID, &id, json!({ "name": "Web 2" })).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn delete_rejects_default_and_projects_in_use() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, error) =
            delete_project(&app, LOCAL_TENANT_ID, &format!("default-{LOCAL_TENANT_ID}")).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["error"]["code"], "project_default");

        let (_, project) = create_project(&app, LOCAL_TENANT_ID, json!({ "name": "Busy" })).await;
        let id = project["id"].as_str().expect("id").to_owned();
        let (status, issue) = create_issue(
            &app,
            LOCAL_TENANT_ID,
            json!({ "title": "Card", "project_id": id }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(issue["project_id"], json!(id));

        let (status, error) = delete_project(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(error["error"]["code"], "project_in_use");
    }

    #[tokio::test]
    async fn deletes_an_empty_project() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (_, project) = create_project(&app, LOCAL_TENANT_ID, json!({ "name": "Empty" })).await;
        let id = project["id"].as_str().expect("id").to_owned();

        let (status, deleted) = delete_project(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(deleted["name"], "Empty");

        let (status, _) = delete_project(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn projects_are_tenant_scoped() {
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        let (_, mine) = create_project(&app, LOCAL_TENANT_ID, json!({ "name": "Mine" })).await;
        let id = mine["id"].as_str().expect("id").to_owned();
        create_project(&app, TENANT2, json!({ "name": "Theirs" })).await;

        let (_, payload) = list_projects(&app, LOCAL_TENANT_ID).await;
        assert_eq!(names_of(&payload), ["默认项目", "Mine"]);

        let (status, _) = patch_project(&app, TENANT2, &id, json!({ "name": "Stolen" })).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = delete_project(&app, TENANT2, &id).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn projects_survive_restart() {
        let (temp_dir, state) = state().await;
        let database_url = test_support::database_url(&temp_dir);
        let app = crate::router(state.clone());

        create_project(&app, LOCAL_TENANT_ID, json!({ "name": "Persisted" })).await;
        state.pool.close().await;

        let restarted = test_support::state_at(&database_url).await;
        let app = crate::router(restarted);
        let (status, payload) = list_projects(&app, LOCAL_TENANT_ID).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names_of(&payload), ["默认项目", "Persisted"]);
    }

    #[tokio::test]
    async fn missing_tenant_header_is_rejected() {
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, payload) = send(
            app,
            request_raw(Method::GET, "/api/projects", None, None, Vec::new()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(payload["error"]["code"], "tenant_required");
    }
}
