//! HTTP routes for agents.

use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    http::StatusCode,
    routing::{get, post},
};

use crate::{
    AppState,
    modules::agents::{
        dto::{Agent, AgentList, CreateAgent, ProbeResult, TestResult, UpdateAgent},
        service,
    },
    platform::{error::AppError, extract::ApiJson, tenant::TenantId},
};

/// Returns the agent routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agents", get(list).post(create))
        .route(
            "/api/agents/{id}",
            axum::routing::patch(update).delete(delete),
        )
        .route("/api/agents/{id}/probe", post(probe))
        .route("/api/agents/{id}/test", post(test))
}

async fn list(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
) -> Result<Json<AgentList>, AppError> {
    Ok(Json(service::list(&state, tenant).await?))
}

async fn create(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    ApiJson(input): ApiJson<CreateAgent>,
) -> Result<(StatusCode, Json<Agent>), AppError> {
    let agent = service::create(&state, tenant, input).await?;
    Ok((StatusCode::CREATED, Json(agent)))
}

async fn update(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<UpdateAgent>,
) -> Result<Json<Agent>, AppError> {
    Ok(Json(service::update(&state, tenant, &id, input).await?))
}

async fn delete(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<Agent>, AppError> {
    Ok(Json(service::delete(&state, tenant, &id).await?))
}

async fn probe(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<ProbeResult>, AppError> {
    Ok(Json(service::probe(&state, tenant, &id).await?))
}

async fn test(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<TestResult>, AppError> {
    Ok(Json(service::test(&state, tenant, &id).await?))
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf};

    #[cfg(unix)]
    use std::path::Path as FsPath;

    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::query::query;
    use tempfile::TempDir;
    use uuid::Uuid;

    use super::*;
    use crate::{
        platform::tenant::LOCAL_TENANT_ID,
        test_support::{self, request, send, state},
    };

    const TENANT2: TenantId = TenantId(Uuid::from_u128(2));

    /// A temporary git working tree plus a directory for fake CLI scripts.
    struct Fixture {
        _temp_dir: TempDir,
        repo: PathBuf,
        bin_dir: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
            let repo = temp_dir.path().join("repo");
            fs::create_dir_all(repo.join(".git")).expect("git directory should be created");
            let bin_dir = temp_dir.path().join("bin");
            fs::create_dir_all(&bin_dir).expect("bin directory should be created");
            Self {
                _temp_dir: temp_dir,
                repo,
                bin_dir,
            }
        }

        fn canonical_repo(&self) -> PathBuf {
            fs::canonicalize(&self.repo).expect("repo should canonicalize")
        }

        #[cfg(unix)]
        fn script(&self, name: &str, body: &str) -> PathBuf {
            use std::os::unix::fs::PermissionsExt;

            let path = self.bin_dir.join(name);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("fake CLI should be written");
            let mut permissions = fs::metadata(&path)
                .expect("fake CLI should exist")
                .permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&path, permissions).expect("fake CLI should become executable");
            path
        }

        fn agent_body(&self, name: &str) -> Value {
            json!({
                "name": name,
                "repo_path": self.repo.to_str().expect("repo path is UTF-8"),
            })
        }
    }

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

    async fn create_agent(app: &Router, tenant: TenantId, body: Value) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::POST, "/api/agents", tenant, Some(body)),
        )
        .await
    }

    async fn make_agent(app: &Router, tenant: TenantId, body: Value) -> String {
        let (status, agent) = create_agent(app, tenant, body).await;
        assert_eq!(status, StatusCode::CREATED, "agent setup should succeed");
        agent["id"]
            .as_str()
            .expect("created agent should have an id")
            .to_owned()
    }

    async fn list_agents(app: &Router, tenant: TenantId) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::GET, "/api/agents", tenant, None),
        )
        .await
    }

    async fn patch_agent(
        app: &Router,
        tenant: TenantId,
        id: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::PATCH,
                &format!("/api/agents/{id}"),
                tenant,
                Some(body),
            ),
        )
        .await
    }

    async fn delete_agent(app: &Router, tenant: TenantId, id: &str) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::DELETE, &format!("/api/agents/{id}"), tenant, None),
        )
        .await
    }

    async fn probe_agent(app: &Router, tenant: TenantId, id: &str) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::POST,
                &format!("/api/agents/{id}/probe"),
                tenant,
                None,
            ),
        )
        .await
    }

    async fn test_agent(app: &Router, tenant: TenantId, id: &str) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::POST,
                &format!("/api/agents/{id}/test"),
                tenant,
                None,
            ),
        )
        .await
    }

    fn assert_field_error(payload: &Value, field: &str, code: &str) {
        assert_eq!(payload["error"]["code"], "validation_failed");
        assert_eq!(payload["error"]["fields"][field], code);
    }

    #[tokio::test]
    async fn creates_lists_and_updates_agents() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let repo = fixture.canonical_repo();
        let (status, created) = create_agent(
            &app,
            LOCAL_TENANT_ID,
            json!({
                "name": "  Coder  ",
                "runtime": "claude-code",
                "model": "sonnet",
                "repo_path": fixture.repo.to_str().expect("repo path"),
                "permission_mode": "plan",
                "max_turns": 12,
                "timeout_secs": 600,
                "concurrency": 2,
                "max_budget_usd": 3.5,
                "enabled": false,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(created["name"], "Coder");
        assert_eq!(created["runtime"], "claude-code");
        assert_eq!(created["model"], "sonnet");
        assert_eq!(
            created["repo_path"],
            json!(repo.to_str().expect("canonical repo path"))
        );
        assert_eq!(created["permission_mode"], "plan");
        assert_eq!(created["max_turns"], json!(12));
        assert_eq!(created["timeout_secs"], json!(600));
        assert_eq!(created["concurrency"], json!(2));
        assert_eq!(created["max_budget_usd"], json!(3.5));
        assert_eq!(created["enabled"], json!(false));
        let id = created["id"].as_str().expect("id").to_owned();
        assert!(Uuid::parse_str(&id).is_ok());

        let (status, list) = list_agents(&app, LOCAL_TENANT_ID).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list["total"], json!(1));
        assert_eq!(list["items"][0]["id"], json!(id));

        let (status, updated) = patch_agent(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({
                "name": "Reviewer",
                "model": null,
                "max_turns": null,
                "max_budget_usd": null,
                "enabled": true,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(updated["name"], "Reviewer");
        assert_eq!(updated["model"], Value::Null);
        assert_eq!(updated["max_turns"], Value::Null);
        assert_eq!(updated["max_budget_usd"], Value::Null);
        assert_eq!(updated["enabled"], json!(true));
        // Fields that were not patched stay as they were.
        assert_eq!(updated["permission_mode"], "plan");
        assert_eq!(updated["timeout_secs"], json!(600));
        assert_eq!(updated["created_at"], created["created_at"]);

        let (status, deleted) = delete_agent(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(deleted["name"], "Reviewer");
        assert_eq!(
            list_agents(&app, LOCAL_TENANT_ID).await.1["total"],
            json!(0)
        );

        let (status, _) = delete_agent(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn reports_cli_availability_from_the_saved_path() {
        let fixture = Fixture::new();
        let cli = fixture.script("claude", "echo version");
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let body = json!({
            "name": "Coder",
            "repo_path": fixture.repo.to_str().expect("repo path"),
            "cli_path": cli.to_str().expect("cli path"),
        });
        let (status, created) = create_agent(&app, LOCAL_TENANT_ID, body).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(created["cli_available"], json!(true));

        fs::remove_file(&cli).expect("fake CLI should be removable");
        let (_, list) = list_agents(&app, LOCAL_TENANT_ID).await;
        assert_eq!(list["items"][0]["cli_available"], json!(false));
    }

    #[tokio::test]
    async fn create_applies_defaults_and_accepts_limits() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let (status, agent) =
            create_agent(&app, LOCAL_TENANT_ID, fixture.agent_body("Default")).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(agent["runtime"], "claude-code");
        assert_eq!(agent["permission_mode"], "acceptEdits");
        assert_eq!(agent["timeout_secs"], json!(1800));
        assert_eq!(agent["concurrency"], json!(1));
        assert_eq!(agent["max_turns"], Value::Null);
        assert_eq!(agent["max_budget_usd"], Value::Null);
        assert_eq!(agent["enabled"], json!(true));

        let mut body = fixture.agent_body("Limited");
        body["max_turns"] = json!(1);
        body["max_budget_usd"] = json!(0.25);
        let (status, agent) = create_agent(&app, LOCAL_TENANT_ID, body).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(agent["max_turns"], json!(1));
        assert_eq!(agent["max_budget_usd"], json!(0.25));
    }

    #[tokio::test]
    async fn create_validates_every_field() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let repo = fixture.repo.to_str().expect("repo path").to_owned();
        let cases = [
            (json!({ "repo_path": repo }), "name", "required"),
            (
                json!({ "name": "   ", "repo_path": repo }),
                "name",
                "required",
            ),
            (
                json!({ "name": "a".repeat(81), "repo_path": repo }),
                "name",
                "too_long",
            ),
            (
                json!({ "name": "x", "runtime": "other", "repo_path": repo }),
                "runtime",
                "unsupported",
            ),
            (
                json!({ "name": "x", "repo_path": repo, "permission_mode": "bypassPermissions" }),
                "permission_mode",
                "invalid",
            ),
            (
                json!({ "name": "x", "repo_path": repo, "max_turns": 0 }),
                "max_turns",
                "invalid",
            ),
            (
                json!({ "name": "x", "repo_path": repo, "max_turns": 1001 }),
                "max_turns",
                "invalid",
            ),
            (
                json!({ "name": "x", "repo_path": repo, "timeout_secs": 0 }),
                "timeout_secs",
                "invalid",
            ),
            (
                json!({ "name": "x", "repo_path": repo, "concurrency": 0 }),
                "concurrency",
                "invalid",
            ),
            (
                json!({ "name": "x", "repo_path": repo, "concurrency": 5 }),
                "concurrency",
                "invalid",
            ),
            (
                json!({ "name": "x", "repo_path": repo, "max_budget_usd": 0 }),
                "max_budget_usd",
                "invalid",
            ),
            (
                json!({ "name": "x", "repo_path": repo, "max_budget_usd": -1 }),
                "max_budget_usd",
                "invalid",
            ),
            (json!({ "name": "x" }), "repo_path", "required"),
            (
                json!({ "name": "x", "repo_path": "/definitely/missing/lighthouse-task-board" }),
                "repo_path",
                "not_found",
            ),
            (
                json!({ "name": "x", "repo_path": fixture.bin_dir.to_str().expect("bin path") }),
                "repo_path",
                "not_a_git_repo",
            ),
            (
                json!({ "name": "x", "repo_path": repo, "cli_path": "/definitely/missing/claude" }),
                "cli_path",
                "not_found",
            ),
        ];

        for (body, field, code) in cases {
            let (status, error) = create_agent(&app, LOCAL_TENANT_ID, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_field_error(&error, field, code);
        }
    }

    #[tokio::test]
    async fn repo_path_must_be_a_git_working_tree() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let file = fixture.bin_dir.join("plain.txt");
        fs::write(&file, "not a directory").expect("file should be written");
        let (status, error) = create_agent(
            &app,
            LOCAL_TENANT_ID,
            json!({ "name": "x", "repo_path": file.to_str().expect("file path") }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "repo_path", "not_a_directory");
    }

    #[tokio::test]
    async fn patch_can_clear_the_cli_path() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let cli = fixture.bin_dir.join("claude-plain");
        fs::write(&cli, "#!/bin/sh\n").expect("fake CLI file should be written");
        let canonical = fs::canonicalize(&cli).expect("CLI path should canonicalize");

        let mut body = fixture.agent_body("Coder");
        body["cli_path"] = json!(cli.to_str().expect("cli path"));
        let (status, created) = create_agent(&app, LOCAL_TENANT_ID, body).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(
            created["cli_path"],
            json!(canonical.to_str().expect("canonical path"))
        );
        let id = created["id"].as_str().expect("id").to_owned();

        let (status, updated) =
            patch_agent(&app, LOCAL_TENANT_ID, &id, json!({ "cli_path": null })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(updated["cli_path"], Value::Null);
    }

    #[tokio::test]
    async fn patch_rejects_null_for_non_nullable_fields() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let id = make_agent(&app, LOCAL_TENANT_ID, fixture.agent_body("Coder")).await;

        for body in [
            json!({ "name": null }),
            json!({ "runtime": null }),
            json!({ "repo_path": null }),
            json!({ "permission_mode": null }),
            json!({ "timeout_secs": null }),
            json!({ "concurrency": null }),
            json!({ "enabled": null }),
        ] {
            let (status, error) = patch_agent(&app, LOCAL_TENANT_ID, &id, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(error["error"]["code"], "validation_failed");
        }

        for (body, field, code) in [
            (
                json!({ "permission_mode": "nope" }),
                "permission_mode",
                "invalid",
            ),
            (json!({ "concurrency": 9 }), "concurrency", "invalid"),
            (json!({ "max_turns": 0 }), "max_turns", "invalid"),
        ] {
            let (status, error) = patch_agent(&app, LOCAL_TENANT_ID, &id, body).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_field_error(&error, field, code);
        }

        let (status, error) = patch_agent(
            &app,
            LOCAL_TENANT_ID,
            &id,
            json!({ "repo_path": "/definitely/missing/lighthouse-task-board" }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_field_error(&error, "repo_path", "not_found");
    }

    #[tokio::test]
    async fn agents_are_tenant_scoped() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);

        let mine = make_agent(&app, LOCAL_TENANT_ID, fixture.agent_body("Mine")).await;
        let theirs = make_agent(&app, TENANT2, fixture.agent_body("Theirs")).await;

        let (_, payload) = list_agents(&app, LOCAL_TENANT_ID).await;
        assert_eq!(payload["total"], json!(1));
        assert_eq!(payload["items"][0]["name"], "Mine");

        let (status, _) = patch_agent(&app, TENANT2, &mine, json!({ "name": "Stolen" })).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = delete_agent(&app, TENANT2, &mine).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = probe_agent(&app, TENANT2, &mine).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = test_agent(&app, TENANT2, &mine).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (_, payload) = list_agents(&app, TENANT2).await;
        assert_eq!(payload["items"][0]["id"], json!(theirs));
    }

    #[tokio::test]
    async fn delete_rejects_an_agent_with_active_runs() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());
        let id = make_agent(&app, LOCAL_TENANT_ID, fixture.agent_body("Busy")).await;

        let (status, issue) = send(
            app.clone(),
            request(
                Method::POST,
                "/api/issues",
                LOCAL_TENANT_ID,
                Some(json!({ "title": "Active run" })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let issue_id = issue["id"]
            .as_str()
            .expect("created issue should have an id");

        query(
            "INSERT INTO run \
             (id, tenant_id, issue_id, agent_id, status, prompt, previous_status, \
              issue_revision, created_at, updated_at) \
             VALUES ('run-1', ?, ?, ?, 'queued', 'prompt', 'backlog', 0, ?, ?)",
        )
        .bind(LOCAL_TENANT_ID.to_string())
        .bind(issue_id)
        .bind(&id)
        .bind("2026-11-29T00:00:00Z")
        .bind("2026-11-29T00:00:00Z")
        .execute(&state.pool)
        .await
        .expect("queued run should be inserted");

        let (status, payload) = delete_agent(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(payload["error"]["code"], "agent_has_active_runs");

        query("UPDATE run SET status = 'succeeded' WHERE id = 'run-1'")
            .execute(&state.pool)
            .await
            .expect("run should be finished");
        let (status, payload) = delete_agent(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            payload["error"]["code"], "agent_has_runs",
            "history keeps the agent alive; the user should disable it"
        );

        query("DELETE FROM run WHERE id = 'run-1'")
            .execute(&state.pool)
            .await
            .expect("run history should be removable in the test");
        let (status, _) = delete_agent(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn probe_reports_the_installed_version() {
        let fixture = Fixture::new();
        let script = fixture.script(
            "claude-ok",
            "if [ \"$1\" = \"--version\" ]; then echo '2.1.332 (Claude Code)'; exit 0; fi\nexit 1",
        );
        let link = fixture.bin_dir.join("claude-link");
        std::os::unix::fs::symlink(&script, &link).expect("symlink should be created");
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let mut body = fixture.agent_body("Coder");
        body["cli_path"] = json!(link.to_str().expect("link path"));
        let (status, created) = create_agent(&app, LOCAL_TENANT_ID, body).await;
        assert_eq!(status, StatusCode::CREATED);
        // The symlink is resolved before the path is stored.
        assert!(
            created["cli_path"]
                .as_str()
                .expect("stored path")
                .ends_with("claude-ok")
        );
        let id = created["id"].as_str().expect("id").to_owned();

        let (status, result) = probe_agent(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["installed"], json!(true));
        assert_eq!(result["version"], "2.1.332");
        assert_eq!(result["error"], Value::Null);
        assert!(
            result["path"]
                .as_str()
                .expect("probe path")
                .ends_with("claude-ok")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn probe_reports_a_missing_binary_as_not_installed() {
        let fixture = Fixture::new();
        let script = fixture.script("claude-gone", "exit 0");
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let mut body = fixture.agent_body("Coder");
        body["cli_path"] = json!(script.to_str().expect("script path"));
        let id = make_agent(&app, LOCAL_TENANT_ID, body).await;

        fs::remove_file(&script).expect("fake CLI should be removed");

        let (status, result) = probe_agent(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["installed"], json!(false));
        assert_eq!(result["version"], Value::Null);
        assert_eq!(result["error"], "not_found");
        assert!(result["path"].as_str().is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn probe_reports_a_non_executable_file_as_not_installed() {
        let fixture = Fixture::new();
        let cli = fixture.bin_dir.join("claude-noexec");
        fs::write(&cli, "#!/bin/sh\nexit 0\n").expect("CLI file should be written");
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let mut body = fixture.agent_body("Coder");
        body["cli_path"] = json!(cli.to_str().expect("cli path"));
        let id = make_agent(&app, LOCAL_TENANT_ID, body).await;

        let (status, result) = probe_agent(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["installed"], json!(false));
        assert_eq!(result["error"], "not_found");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn probe_times_out_on_a_hung_binary() {
        let fixture = Fixture::new();
        let script = fixture.script("claude-hung", "exec sleep 30");
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let mut body = fixture.agent_body("Coder");
        body["cli_path"] = json!(script.to_str().expect("script path"));
        let id = make_agent(&app, LOCAL_TENANT_ID, body).await;

        let (status, result) = probe_agent(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["installed"], json!(false));
        assert_eq!(result["error"], "timeout");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_connection_returns_the_model_output_and_uses_the_upstream_flags() {
        let fixture = Fixture::new();
        let args_file = fixture.bin_dir.join("args.txt");
        let cwd_file = fixture.bin_dir.join("cwd.txt");
        let script = fixture.script(
            "claude-test",
            &format!(
                "if [ \"$1\" = \"--version\" ]; then echo '2.1.332'; exit 0; fi\n\
                 printf '%s' \"$*\" > '{}'\n\
                 printf '%s' \"$PWD\" > '{}'\n\
                 printf '%s' '[{{\"type\":\"system\",\"subtype\":\"init\"}},{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ok\",\"total_cost_usd\":0.0021,\"duration_ms\":42}}]'",
                args_file.display(),
                cwd_file.display()
            ),
        );
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let mut body = fixture.agent_body("Tester");
        body["cli_path"] = json!(script.to_str().expect("script path"));
        body["model"] = json!("sonnet");
        let id = make_agent(&app, LOCAL_TENANT_ID, body).await;

        let (status, result) = test_agent(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["ok"], json!(true));
        assert_eq!(result["output"], "ok");
        assert_eq!(result["cost_usd"], json!(0.0021));
        assert_eq!(result["duration_ms"], json!(42));
        assert_eq!(result["error"], Value::Null);

        let args = fs::read_to_string(&args_file).expect("args should be recorded");
        assert!(args.contains("--max-turns 1"), "unexpected args: {args}");
        assert!(
            args.contains("--max-budget-usd 0.01"),
            "unexpected args: {args}"
        );
        assert!(
            args.contains("--output-format json"),
            "unexpected args: {args}"
        );
        assert!(
            args.contains("--permission-mode plan"),
            "unexpected args: {args}"
        );
        assert!(args.contains("--model sonnet"), "unexpected args: {args}");

        let cwd = fs::read_to_string(&cwd_file).expect("cwd should be recorded");
        assert_eq!(FsPath::new(&cwd), fixture.canonical_repo());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_connection_reports_a_missing_cli() {
        let fixture = Fixture::new();
        let script = fixture.script("claude-test", "exit 0");
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);

        let mut body = fixture.agent_body("Tester");
        body["cli_path"] = json!(script.to_str().expect("script path"));
        let id = make_agent(&app, LOCAL_TENANT_ID, body).await;

        fs::remove_file(&script).expect("fake CLI should be removed");

        let (status, result) = test_agent(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["ok"], json!(false));
        assert_eq!(result["error"], "cli_not_found");
    }

    #[tokio::test]
    async fn agents_survive_restart() {
        let fixture = Fixture::new();
        let (temp_dir, state) = state().await;
        let database_url = test_support::database_url(&temp_dir);
        let app = crate::router(state.clone());

        make_agent(&app, LOCAL_TENANT_ID, fixture.agent_body("Persisted")).await;
        state.pool.close().await;

        let restarted = test_support::state_at(&database_url).await;
        let app = crate::router(restarted);
        let (status, payload) = list_agents(&app, LOCAL_TENANT_ID).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["items"][0]["name"], "Persisted");
    }
}
