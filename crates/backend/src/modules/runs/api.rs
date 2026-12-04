//! HTTP routes for runs.

use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    http::StatusCode,
    routing::{get, post},
};

use crate::{
    AppState,
    modules::runs::{
        dto::{
            FollowUpRun, ListRunEventsQuery, ListRunsQuery, Run, RunEventList, RunList, TriggerRun,
        },
        stream,
    },
    platform::{
        error::AppError,
        extract::{ApiJson, ApiQuery},
        tenant::TenantId,
    },
};

/// Returns the run routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/issues/{id}/run", post(trigger))
        .route("/api/runs", get(list))
        .route("/api/runs/{id}", get(get_one))
        .route("/api/runs/{id}/cancel", post(cancel))
        .route("/api/runs/{id}/follow-up", post(follow_up))
        .route("/api/runs/{id}/events", get(list_events))
        .route("/api/events/stream", get(stream::events_stream))
}

async fn trigger(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<TriggerRun>,
) -> Result<(StatusCode, Json<Run>), AppError> {
    let run = state.runs.trigger(tenant, &id, input.agent_id).await?;
    Ok((StatusCode::ACCEPTED, Json(run)))
}

async fn list(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    ApiQuery(query): ApiQuery<ListRunsQuery>,
) -> Result<Json<RunList>, AppError> {
    Ok(Json(state.runs.list(tenant, query).await?))
}

async fn get_one(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<Run>, AppError> {
    Ok(Json(state.runs.get(tenant, &id).await?))
}

async fn cancel(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
) -> Result<Json<Run>, AppError> {
    Ok(Json(state.runs.cancel(tenant, &id).await?))
}

async fn follow_up(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
    ApiJson(input): ApiJson<FollowUpRun>,
) -> Result<(StatusCode, Json<Run>), AppError> {
    let run = state.runs.follow_up(tenant, &id, input.message).await?;
    Ok((StatusCode::ACCEPTED, Json(run)))
}

async fn list_events(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
    Path(id): Path<String>,
    ApiQuery(query): ApiQuery<ListRunEventsQuery>,
) -> Result<Json<RunEventList>, AppError> {
    let after_seq = query.after_seq.unwrap_or(0);
    if after_seq < 0 {
        let mut fields = std::collections::BTreeMap::new();
        fields.insert("after_seq".to_owned(), "invalid".to_owned());
        return Err(AppError::Validation { fields });
    }

    Ok(Json(state.runs.events(tenant, &id, after_seq).await?))
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        fs,
        path::PathBuf,
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    use axum::{Router, http::Method};
    use serde_json::{Value, json};
    use sqlx::query::query;
    use tempfile::TempDir;
    use uuid::Uuid;

    use super::*;
    use crate::{
        AppState,
        modules::runs::executor::{
            RunArtifacts, RunContext, RunExecutor, RunFuture, RunOutcome, RunOutcomeKind,
        },
        platform::{
            auth::ApiToken,
            config::AppConfig,
            tenant::{LOCAL_TENANT_ID, TenantId},
        },
        test_support::{self, TOKEN, request, send, state},
    };

    const TENANT2: TenantId = TenantId(Uuid::from_u128(2));

    /// A temporary git working tree plus an executable fake CLI.
    struct Fixture {
        _temp_dir: TempDir,
        repo: PathBuf,
        cli: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            use std::os::unix::fs::PermissionsExt;

            let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
            let repo = temp_dir.path().join("repo");
            fs::create_dir_all(repo.join(".git")).expect("git directory should be created");

            let bin_dir = temp_dir.path().join("bin");
            fs::create_dir_all(&bin_dir).expect("bin directory should be created");
            let cli = bin_dir.join("claude");
            fs::write(&cli, "#!/bin/sh\necho '9.9.9 (fake)'\n")
                .expect("fake CLI should be written");
            let mut permissions = fs::metadata(&cli)
                .expect("fake CLI should exist")
                .permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&cli, permissions).expect("fake CLI should be executable");

            Self {
                _temp_dir: temp_dir,
                repo,
                cli,
            }
        }

        fn repo_path(&self) -> &str {
            self.repo.to_str().expect("repo path is UTF-8")
        }

        fn cli_path(&self) -> &str {
            self.cli.to_str().expect("CLI path is UTF-8")
        }
    }

    /// Executor that records which runs reached it and then holds them until
    /// they are cancelled.
    #[derive(Default)]
    struct RecordingExecutor {
        executed: Mutex<Vec<String>>,
        cancelled: Arc<Mutex<Vec<String>>>,
    }

    impl RunExecutor for RecordingExecutor {
        fn execute(&self, mut context: RunContext) -> RunFuture {
            self.executed
                .lock()
                .expect("execution log should lock")
                .push(context.run_id.clone());
            let cancelled = Arc::clone(&self.cancelled);
            let run_id = context.run_id.clone();

            Box::pin(async move {
                loop {
                    if *context.cancel.borrow() {
                        cancelled
                            .lock()
                            .expect("cancellation log should lock")
                            .push(run_id.clone());
                        return RunOutcome::cancelled();
                    }
                    if context.cancel.changed().await.is_err() {
                        cancelled
                            .lock()
                            .expect("cancellation log should lock")
                            .push(run_id.clone());
                        return RunOutcome::cancelled();
                    }
                }
            })
        }
    }

    struct SucceedingExecutor;

    impl RunExecutor for SucceedingExecutor {
        fn execute(&self, _context: RunContext) -> RunFuture {
            Box::pin(async { RunOutcome::succeeded() })
        }
    }

    struct FailingExecutor;

    impl RunExecutor for FailingExecutor {
        fn execute(&self, _context: RunContext) -> RunFuture {
            Box::pin(async { RunOutcome::failed("exit_nonzero", "the agent failed") })
        }
    }

    struct StderrFailingExecutor;

    impl RunExecutor for StderrFailingExecutor {
        fn execute(&self, _context: RunContext) -> RunFuture {
            Box::pin(async {
                let mut outcome = RunOutcome::failed("exit_nonzero", "the agent failed");
                outcome.stderr_tail =
                    vec!["error line one".to_owned(), "error line two".to_owned()];
                outcome
            })
        }
    }

    /// Reports a branch, commit, and changed files for the finalize comment.
    struct SucceedingArtifactsExecutor;

    impl RunExecutor for SucceedingArtifactsExecutor {
        fn execute(&self, _context: RunContext) -> RunFuture {
            Box::pin(async {
                RunOutcome {
                    kind: RunOutcomeKind::Succeeded,
                    exit_code: Some(0),
                    error_code: None,
                    error_message: None,
                    stderr_tail: Vec::new(),
                    cost_usd: Some(0.01),
                    session_id: Some("sess-comment".to_owned()),
                    worktree_path: Some("/tmp/run-worktree".to_owned()),
                    branch: Some("agent/TASK-42-test".to_owned()),
                    artifacts: Some(RunArtifacts {
                        commit: Some("abc123".to_owned()),
                        patch_path: None,
                        changed_files: vec!["src/lib.rs".to_owned(), "README.md".to_owned()],
                        detail: "committed changes".to_owned(),
                    }),
                }
            })
        }
    }

    /// Reports details a real runtime would have collected before timing out.
    struct WorktreeOutcomeExecutor;

    impl RunExecutor for WorktreeOutcomeExecutor {
        fn execute(&self, mut context: RunContext) -> RunFuture {
            Box::pin(async move {
                loop {
                    if *context.cancel.borrow() {
                        break;
                    }
                    if context.cancel.changed().await.is_err() {
                        break;
                    }
                }
                RunOutcome {
                    kind: RunOutcomeKind::Cancelled,
                    exit_code: None,
                    error_code: Some("cancelled".to_owned()),
                    error_message: None,
                    stderr_tail: Vec::new(),
                    cost_usd: None,
                    session_id: None,
                    worktree_path: Some("/tmp/run-worktree".to_owned()),
                    branch: Some("agent/TASK-1-test".to_owned()),
                    artifacts: None,
                }
            })
        }
    }

    /// What every run after the first one does.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum FollowUpBehavior {
        Succeed,
        SucceedOmitted,
        Fail,
        Hold,
    }

    /// Executor that reports a resumable session on its first run, then
    /// behaves as configured, so a terminal parent exists before a follow-up
    /// is queued.
    struct SessionExecutor {
        behavior: FollowUpBehavior,
        calls: Mutex<usize>,
    }

    impl SessionExecutor {
        fn new(behavior: FollowUpBehavior) -> Self {
            Self {
                behavior,
                calls: Mutex::new(0),
            }
        }
    }

    impl RunExecutor for SessionExecutor {
        fn execute(&self, mut context: RunContext) -> RunFuture {
            let call = {
                let mut calls = self.calls.lock().expect("call log should lock");
                let call = *calls;
                *calls += 1;
                call
            };

            let succeeded = || RunOutcome {
                kind: RunOutcomeKind::Succeeded,
                exit_code: Some(0),
                error_code: None,
                error_message: None,
                stderr_tail: Vec::new(),
                cost_usd: None,
                session_id: Some("sess-parent".to_owned()),
                worktree_path: Some("/tmp/session-worktree".to_owned()),
                branch: Some("agent/TASK-1-sessione".to_owned()),
                artifacts: None,
            };

            if call == 0 {
                return Box::pin(async move { succeeded() });
            }

            match self.behavior {
                FollowUpBehavior::Succeed => Box::pin(async move { succeeded() }),
                FollowUpBehavior::SucceedOmitted => {
                    Box::pin(async move { RunOutcome::succeeded() })
                }
                FollowUpBehavior::Fail => {
                    Box::pin(
                        async move { RunOutcome::failed("exit_nonzero", "the follow-up failed") },
                    )
                }
                FollowUpBehavior::Hold => Box::pin(async move {
                    loop {
                        if *context.cancel.borrow() {
                            return RunOutcome::cancelled();
                        }
                        if context.cancel.changed().await.is_err() {
                            return RunOutcome::cancelled();
                        }
                    }
                }),
            }
        }
    }

    async fn add_tenant(state: &AppState, tenant: TenantId) {
        query(
            "INSERT OR IGNORE INTO tenant (id, name, created_at) \
             VALUES (?, 'Other', '2026-11-29T00:00:00Z')",
        )
        .bind(tenant.to_string())
        .execute(&state.pool)
        .await
        .expect("tenant should be inserted");
    }

    async fn create_issue(app: &Router, tenant: TenantId, title: &str) -> String {
        create_issue_in_status(app, tenant, title, None).await
    }

    async fn create_issue_in_status(
        app: &Router,
        tenant: TenantId,
        title: &str,
        status: Option<&str>,
    ) -> String {
        let mut body = json!({ "title": title });
        if let Some(status) = status {
            body["status"] = json!(status);
        }
        let (code, issue) = send(
            app.clone(),
            request(Method::POST, "/api/issues", tenant, Some(body)),
        )
        .await;
        assert_eq!(code, StatusCode::CREATED, "issue setup failed: {issue}");
        issue["id"]
            .as_str()
            .expect("created issue should have an id")
            .to_owned()
    }

    async fn create_agent(
        app: &Router,
        tenant: TenantId,
        fixture: &Fixture,
        concurrency: i64,
        timeout_secs: i64,
    ) -> String {
        let body = json!({
            "name": "Runner",
            "repo_path": fixture.repo_path(),
            "cli_path": fixture.cli_path(),
            "concurrency": concurrency,
            "timeout_secs": timeout_secs,
        });
        let (code, agent) = send(
            app.clone(),
            request(Method::POST, "/api/agents", tenant, Some(body)),
        )
        .await;
        assert_eq!(code, StatusCode::CREATED, "agent setup failed: {agent}");
        agent["id"]
            .as_str()
            .expect("created agent should have an id")
            .to_owned()
    }

    async fn trigger(
        app: &Router,
        tenant: TenantId,
        issue_id: &str,
        agent_id: &str,
    ) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::POST,
                &format!("/api/issues/{issue_id}/run"),
                tenant,
                Some(json!({ "agent_id": agent_id })),
            ),
        )
        .await
    }

    async fn list_runs(app: &Router, tenant: TenantId, query: &str) -> (StatusCode, Value) {
        let uri = if query.is_empty() {
            "/api/runs".to_owned()
        } else {
            format!("/api/runs?{query}")
        };
        send(app.clone(), request(Method::GET, &uri, tenant, None)).await
    }

    async fn get_run(app: &Router, tenant: TenantId, id: &str) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(Method::GET, &format!("/api/runs/{id}"), tenant, None),
        )
        .await
    }

    async fn cancel_run(app: &Router, tenant: TenantId, id: &str) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::POST,
                &format!("/api/runs/{id}/cancel"),
                tenant,
                None,
            ),
        )
        .await
    }

    async fn follow_up(
        app: &Router,
        tenant: TenantId,
        parent_run_id: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::POST,
                &format!("/api/runs/{parent_run_id}/follow-up"),
                tenant,
                body,
            ),
        )
        .await
    }

    async fn issue_status(app: &Router, tenant: TenantId, id: &str) -> String {
        let (code, issue) = send(
            app.clone(),
            request(Method::GET, &format!("/api/issues/{id}"), tenant, None),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "issue lookup failed: {issue}");
        issue["status"]
            .as_str()
            .expect("issue should have a status")
            .to_owned()
    }

    async fn move_issue(app: &Router, tenant: TenantId, id: &str, status: &str) -> StatusCode {
        let (code, payload) = send(
            app.clone(),
            request(
                Method::POST,
                &format!("/api/issues/{id}/move"),
                tenant,
                Some(json!({ "status": status })),
            ),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "move failed: {payload}");
        code
    }

    async fn list_comments(app: &Router, tenant: TenantId, issue_id: &str) -> Value {
        let (code, payload) = send(
            app.clone(),
            request(
                Method::GET,
                &format!("/api/issues/{issue_id}/comments"),
                tenant,
                None,
            ),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "comment lookup failed: {payload}");
        payload
    }

    async fn wait_for_run(app: &Router, tenant: TenantId, run_id: &str, wanted: &[&str]) -> Value {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let (code, run) = get_run(app, tenant, run_id).await;
            assert_eq!(code, StatusCode::OK, "run lookup failed: {run}");
            if wanted.contains(&run["status"].as_str().unwrap_or_default()) {
                return run;
            }
            assert!(
                Instant::now() < deadline,
                "run {run_id} did not reach {wanted:?}; last: {run}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn wait_for_counts(
        app: &Router,
        tenant: TenantId,
        running: usize,
        queued: usize,
    ) -> Value {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let (code, list) = list_runs(app, tenant, "").await;
            assert_eq!(code, StatusCode::OK);
            let items = list["items"].as_array().expect("items should be an array");
            let running_now = items
                .iter()
                .filter(|item| item["status"] == "running")
                .count();
            let queued_now = items
                .iter()
                .filter(|item| item["status"] == "queued")
                .count();
            if running_now == running && queued_now == queued {
                return list;
            }
            assert!(
                Instant::now() < deadline,
                "wanted running={running} queued={queued}, got running={running_now} queued={queued_now}: {list}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn run_id(payload: &Value) -> String {
        payload["id"]
            .as_str()
            .expect("run should have an id")
            .to_owned()
    }

    #[tokio::test]
    async fn concurrent_triggers_create_exactly_one_active_run() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let issue = create_issue(&app, LOCAL_TENANT_ID, "Race").await;
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;

        let mut tasks = Vec::new();
        for _ in 0..3 {
            let app = app.clone();
            let issue = issue.clone();
            let agent = agent.clone();
            tasks.push(tokio::spawn(async move {
                trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await.0
            }));
        }

        let mut accepted = 0;
        let mut conflicts = 0;
        for task in tasks {
            match task.await.expect("trigger task should finish") {
                StatusCode::ACCEPTED => accepted += 1,
                StatusCode::CONFLICT => conflicts += 1,
                other => panic!("unexpected trigger status {other}"),
            }
        }
        assert_eq!(accepted, 1, "only one trigger may queue a run");
        assert_eq!(conflicts, 2, "the other triggers must report a conflict");

        let (code, list) = list_runs(&app, LOCAL_TENANT_ID, "").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(list["total"], 1);
    }

    #[tokio::test]
    async fn queued_runs_do_not_touch_the_issue_until_they_start() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;

        let issue_a = create_issue(&app, LOCAL_TENANT_ID, "A").await;
        let issue_b = create_issue(&app, LOCAL_TENANT_ID, "B").await;
        let issue_c = create_issue(&app, LOCAL_TENANT_ID, "C").await;

        let (code, run_a) = trigger(&app, LOCAL_TENANT_ID, &issue_a, &agent).await;
        assert_eq!(code, StatusCode::ACCEPTED, "trigger A failed: {run_a}");
        let run_a_id = run_id(&run_a);
        wait_for_run(&app, LOCAL_TENANT_ID, &run_a_id, &["running"]).await;
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue_a).await,
            "in_progress"
        );

        let (code, run_b) = trigger(&app, LOCAL_TENANT_ID, &issue_b, &agent).await;
        assert_eq!(code, StatusCode::ACCEPTED, "trigger B failed: {run_b}");
        let run_b_id = run_id(&run_b);
        let (code, run_c) = trigger(&app, LOCAL_TENANT_ID, &issue_c, &agent).await;
        assert_eq!(code, StatusCode::ACCEPTED, "trigger C failed: {run_c}");
        let run_c_id = run_id(&run_c);

        assert_eq!(run_b["status"], "queued");
        assert_eq!(run_c["status"], "queued");
        assert_eq!(run_b["queue_position"], json!(1));
        assert_eq!(run_c["queue_position"], json!(2));

        let (_, queued_list) = list_runs(&app, LOCAL_TENANT_ID, "status=queued").await;
        let positions = queued_list["items"]
            .as_array()
            .expect("queued runs should be an array")
            .iter()
            .map(|run| {
                (
                    run["id"].as_str().expect("id").to_owned(),
                    run["queue_position"].clone(),
                )
            })
            .collect::<Vec<_>>();
        assert!(
            positions.contains(&(run_b_id.clone(), json!(1))),
            "{positions:?}"
        );
        assert!(
            positions.contains(&(run_c_id.clone(), json!(2))),
            "{positions:?}"
        );

        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue_b).await,
            "backlog",
            "a queued run must not change the issue"
        );
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue_c).await,
            "backlog"
        );

        // Cancelling a queued run removes it without touching the issue.
        let (code, cancelled) = cancel_run(&app, LOCAL_TENANT_ID, &run_c_id).await;
        assert_eq!(code, StatusCode::OK, "cancel queued failed: {cancelled}");
        assert_eq!(cancelled["status"], "cancelled");
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue_c).await,
            "backlog"
        );

        // Freeing A's permit starts B, in FIFO order.
        let (code, _) = cancel_run(&app, LOCAL_TENANT_ID, &run_a_id).await;
        assert_eq!(code, StatusCode::OK);
        wait_for_run(&app, LOCAL_TENANT_ID, &run_a_id, &["cancelled"]).await;
        let started_b = wait_for_run(&app, LOCAL_TENANT_ID, &run_b_id, &["running"]).await;
        assert_eq!(started_b["previous_status"], "backlog");
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue_b).await,
            "in_progress",
            "the issue enters in_progress only when the run starts"
        );
    }

    #[tokio::test]
    async fn changing_the_issue_while_queued_fails_with_issue_changed() {
        let fixture = Fixture::new();
        let executor = Arc::new(RecordingExecutor::default());
        let (_temp_dir, state) = test_support::state_with_executor(executor.clone()).await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;

        let issue_a = create_issue(&app, LOCAL_TENANT_ID, "A").await;
        let issue_b = create_issue_in_status(&app, LOCAL_TENANT_ID, "B", Some("todo")).await;

        let (_, run_a) = trigger(&app, LOCAL_TENANT_ID, &issue_a, &agent).await;
        let run_a_id = run_id(&run_a);
        wait_for_run(&app, LOCAL_TENANT_ID, &run_a_id, &["running"]).await;

        let (_, run_b) = trigger(&app, LOCAL_TENANT_ID, &issue_b, &agent).await;
        let run_b_id = run_id(&run_b);
        assert_eq!(run_b["status"], "queued");

        move_issue(&app, LOCAL_TENANT_ID, &issue_b, "done").await;

        let (code, _) = cancel_run(&app, LOCAL_TENANT_ID, &run_a_id).await;
        assert_eq!(code, StatusCode::OK);

        let failed = wait_for_run(&app, LOCAL_TENANT_ID, &run_b_id, &["failed"]).await;
        assert_eq!(failed["error_code"], "issue_changed");
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue_b).await,
            "done",
            "the user's status change must win"
        );
        assert!(
            !executor
                .executed
                .lock()
                .expect("execution log should lock")
                .contains(&run_b_id),
            "an issue_changed run must never reach the executor"
        );

        let comments = list_comments(&app, LOCAL_TENANT_ID, &issue_b).await;
        assert!(
            comments["items"]
                .as_array()
                .expect("comments should be an array")
                .iter()
                .any(|comment| comment["author_type"] == "system"
                    && comment["body"]
                        .as_str()
                        .is_some_and(|body| body.contains("排队期间"))),
            "the failed start must explain itself: {comments}"
        );
    }

    #[tokio::test]
    async fn per_agent_concurrency_queues_the_overflow() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 2, 1800).await;

        let mut run_ids = Vec::new();
        for index in 0..3 {
            let issue = create_issue(&app, LOCAL_TENANT_ID, &format!("Task {index}")).await;
            let (code, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
            assert_eq!(code, StatusCode::ACCEPTED, "trigger failed: {run}");
            run_ids.push(run_id(&run));
        }

        let list = wait_for_counts(&app, LOCAL_TENANT_ID, 2, 1).await;
        let running = list["items"]
            .as_array()
            .expect("items should be an array")
            .iter()
            .find(|item| item["status"] == "running")
            .map(run_id)
            .expect("two runs should be running");

        let (code, _) = cancel_run(&app, LOCAL_TENANT_ID, &running).await;
        assert_eq!(code, StatusCode::OK);

        // One permit frees up and the queued run takes it.
        wait_for_counts(&app, LOCAL_TENANT_ID, 2, 0).await;
    }

    #[tokio::test]
    async fn queued_runs_start_in_fifo_order() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;

        let mut runs = Vec::new();
        for title in ["A", "B", "C"] {
            let issue = create_issue(&app, LOCAL_TENANT_ID, title).await;
            let (code, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
            assert_eq!(code, StatusCode::ACCEPTED, "trigger failed: {run}");
            runs.push(run_id(&run));
        }

        wait_for_counts(&app, LOCAL_TENANT_ID, 1, 2).await;

        let (_, _) = cancel_run(&app, LOCAL_TENANT_ID, &runs[0]).await;
        wait_for_run(&app, LOCAL_TENANT_ID, &runs[0], &["cancelled"]).await;
        wait_for_advance(&app, &state, &runs[1], "running").await;
        let still_queued = wait_for_run(&app, LOCAL_TENANT_ID, &runs[2], &["queued"]).await;
        assert_eq!(still_queued["status"], "queued");

        let (_, _) = cancel_run(&app, LOCAL_TENANT_ID, &runs[1]).await;
        wait_for_run(&app, LOCAL_TENANT_ID, &runs[1], &["cancelled"]).await;
        wait_for_advance(&app, &state, &runs[2], "running").await;
    }

    /// Polls one run and includes the scheduler's in-memory state if it does
    /// not advance, which makes queue stalls diagnosable.
    async fn wait_for_advance(app: &Router, state: &AppState, run_id: &str, wanted: &str) {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let (_, run) = get_run(app, LOCAL_TENANT_ID, run_id).await;
            if run["status"] == wanted {
                return;
            }
            if Instant::now() >= deadline {
                panic!(
                    "run {run_id} stayed {} instead of {wanted}; {}; run={run}",
                    run["status"],
                    state.runs.debug_state().await
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn cancelling_a_running_run_restores_the_previous_status() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;

        let issue = create_issue_in_status(&app, LOCAL_TENANT_ID, "Cancel me", Some("todo")).await;
        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let run_id = run_id(&run);
        wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["running"]).await;
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue).await,
            "in_progress"
        );

        let (code, _) = cancel_run(&app, LOCAL_TENANT_ID, &run_id).await;
        assert_eq!(code, StatusCode::OK);

        let cancelled = wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["cancelled"]).await;
        assert!(
            cancelled["cancel_requested_at"].is_string(),
            "the running run must record the cancellation request: {cancelled}"
        );
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue).await,
            "todo",
            "cancelling restores the status captured at trigger time"
        );
        let comments = list_comments(&app, LOCAL_TENANT_ID, &issue).await;
        assert!(
            comments["items"]
                .as_array()
                .expect("comments should be an array")
                .iter()
                .any(|comment| comment["author_type"] == "agent"
                    && comment["body"]
                        .as_str()
                        .is_some_and(|body| body.contains("运行已取消"))),
            "cancel must leave an agent note: {comments}"
        );
    }

    #[tokio::test]
    async fn cancel_does_not_overwrite_a_user_status_change() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;

        let issue = create_issue_in_status(&app, LOCAL_TENANT_ID, "Stay done", Some("todo")).await;
        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let run_id = run_id(&run);
        wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["running"]).await;

        move_issue(&app, LOCAL_TENANT_ID, &issue, "done").await;
        let (code, _) = cancel_run(&app, LOCAL_TENANT_ID, &run_id).await;
        assert_eq!(code, StatusCode::OK);

        wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["cancelled"]).await;
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue).await,
            "done",
            "finalize must not overwrite the user's move"
        );

        let comments = list_comments(&app, LOCAL_TENANT_ID, &issue).await;
        assert!(
            comments["items"]
                .as_array()
                .expect("comments should be an array")
                .iter()
                .any(|comment| comment["author_type"] == "system"
                    && comment["body"]
                        .as_str()
                        .is_some_and(|body| body.contains("未覆盖当前状态"))),
            "the skipped restore must be explained: {comments}"
        );
    }

    #[tokio::test]
    async fn timeout_fails_the_run_and_restores_the_issue() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1).await;

        let issue = create_issue_in_status(&app, LOCAL_TENANT_ID, "Slow", Some("todo")).await;
        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let run_id = run_id(&run);

        let failed = wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["failed"]).await;
        assert_eq!(failed["error_code"], "timeout");
        assert!(failed["ended_at"].is_string());
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue).await,
            "todo",
            "a timeout behaves like a cancel for the issue state"
        );
    }

    #[tokio::test]
    async fn timeout_keeps_the_runtime_worktree_and_branch() {
        let fixture = Fixture::new();
        let (_temp_dir, state) =
            test_support::state_with_executor(Arc::new(WorktreeOutcomeExecutor)).await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1).await;

        let issue = create_issue_in_status(&app, LOCAL_TENANT_ID, "Slow", Some("todo")).await;
        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let run_id = run_id(&run);

        let failed = wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["failed"]).await;
        assert_eq!(failed["error_code"], "timeout");
        assert_eq!(failed["worktree_path"], "/tmp/run-worktree");
        assert_eq!(failed["branch"], "agent/TASK-1-test");
    }

    #[tokio::test]
    async fn successful_run_moves_the_issue_to_review() {
        let fixture = Fixture::new();
        let (_temp_dir, state) =
            test_support::state_with_executor(Arc::new(SucceedingExecutor)).await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;

        let issue = create_issue_in_status(&app, LOCAL_TENANT_ID, "Ship it", Some("todo")).await;
        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let run_id = run_id(&run);

        let succeeded = wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["succeeded"]).await;
        assert_eq!(succeeded["exit_code"], 0);
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue).await,
            "in_review"
        );
        let comments = list_comments(&app, LOCAL_TENANT_ID, &issue).await;
        assert!(
            comments["items"]
                .as_array()
                .expect("comments should be an array")
                .iter()
                .any(|comment| comment["author_type"] == "agent"
                    && comment["body"]
                        .as_str()
                        .is_some_and(|body| body.contains("运行成功"))),
            "success must leave an agent summary: {comments}"
        );
    }

    #[tokio::test]
    async fn success_comment_reports_branch_commit_and_changed_files() {
        let fixture = Fixture::new();
        let (_temp_dir, state) =
            test_support::state_with_executor(Arc::new(SucceedingArtifactsExecutor)).await;
        let mut updates = state.events().subscribe();
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue_in_status(&app, LOCAL_TENANT_ID, "Ship it", Some("todo")).await;

        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let run_id = run_id(&run);
        wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["succeeded"]).await;

        let comments = list_comments(&app, LOCAL_TENANT_ID, &issue).await;
        let summary = comments["items"]
            .as_array()
            .expect("comments should be an array")
            .iter()
            .filter(|comment| comment["author_type"] == "agent")
            .filter_map(|comment| comment["body"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(summary.contains("运行成功"), "{summary}");
        assert!(summary.contains("agent/TASK-42-test"), "{summary}");
        assert!(summary.contains("abc123"), "{summary}");
        assert!(summary.contains("src/lib.rs"), "{summary}");
        assert!(summary.contains("$0.0100"), "{summary}");
        assert_ne!(issue_status(&app, LOCAL_TENANT_ID, &issue).await, "done");

        let mut names = Vec::new();
        while let Ok(Ok(event)) =
            tokio::time::timeout(Duration::from_millis(100), updates.recv()).await
        {
            names.push(event.name);
            if names.len() >= 20 {
                break;
            }
        }
        assert!(names.contains(&"run.updated".to_owned()), "{names:?}");
        assert!(names.contains(&"issue.updated".to_owned()), "{names:?}");
    }

    #[tokio::test]
    async fn failed_run_blocks_the_issue() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = test_support::state_with_executor(Arc::new(FailingExecutor)).await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;

        let issue = create_issue_in_status(&app, LOCAL_TENANT_ID, "Break it", Some("todo")).await;
        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let run_id = run_id(&run);

        let failed = wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["failed"]).await;
        assert_eq!(failed["error_code"], "exit_nonzero");
        assert_eq!(issue_status(&app, LOCAL_TENANT_ID, &issue).await, "blocked");
        let comments = list_comments(&app, LOCAL_TENANT_ID, &issue).await;
        let summary = comments["items"]
            .as_array()
            .expect("comments should be an array")
            .iter()
            .filter(|comment| comment["author_type"] == "agent")
            .filter_map(|comment| comment["body"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(summary.contains("运行失败（exit_nonzero）"), "{summary}");
        assert!(summary.contains("the agent failed"), "{summary}");
        assert_ne!(issue_status(&app, LOCAL_TENANT_ID, &issue).await, "done");
    }

    #[tokio::test]
    async fn failed_comment_includes_the_stderr_tail() {
        let fixture = Fixture::new();
        let (_temp_dir, state) =
            test_support::state_with_executor(Arc::new(StderrFailingExecutor)).await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;

        let issue = create_issue_in_status(&app, LOCAL_TENANT_ID, "Break it", Some("todo")).await;
        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        wait_for_run(&app, LOCAL_TENANT_ID, &run_id(&run), &["failed"]).await;

        let comments = list_comments(&app, LOCAL_TENANT_ID, &issue).await;
        let summary = comments["items"]
            .as_array()
            .expect("comments should be an array")
            .iter()
            .filter(|comment| comment["author_type"] == "agent")
            .filter_map(|comment| comment["body"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(summary.contains("stderr 尾部（2 行）"), "{summary}");
        assert!(summary.contains("error line one"), "{summary}");
        assert!(summary.contains("error line two"), "{summary}");
    }

    #[tokio::test]
    async fn lists_and_filters_run_history() {
        let fixture = Fixture::new();
        let (_temp_dir, state) =
            test_support::state_with_executor(Arc::new(SucceedingExecutor)).await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 2, 1800).await;

        let issue_a = create_issue(&app, LOCAL_TENANT_ID, "A").await;
        let issue_b = create_issue(&app, LOCAL_TENANT_ID, "B").await;
        let (_, run_a) = trigger(&app, LOCAL_TENANT_ID, &issue_a, &agent).await;
        let (_, run_b) = trigger(&app, LOCAL_TENANT_ID, &issue_b, &agent).await;
        wait_for_run(&app, LOCAL_TENANT_ID, &run_id(&run_a), &["succeeded"]).await;
        wait_for_run(&app, LOCAL_TENANT_ID, &run_id(&run_b), &["succeeded"]).await;

        let (code, all) = list_runs(&app, LOCAL_TENANT_ID, "").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(all["total"], 2);
        assert_eq!(
            all["items"][0]["id"], run_b["id"],
            "history is newest first"
        );

        let (code, by_issue) =
            list_runs(&app, LOCAL_TENANT_ID, &format!("issue_id={issue_a}")).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(by_issue["total"], 1);
        assert_eq!(by_issue["items"][0]["issue_id"], issue_a);

        let (code, by_status) = list_runs(&app, LOCAL_TENANT_ID, "status=succeeded").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(by_status["total"], 2);

        let (code, invalid) = list_runs(&app, LOCAL_TENANT_ID, "status=bogus").await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(invalid["error"]["fields"]["status"], "unknown");
    }

    #[tokio::test]
    async fn trigger_requires_an_available_cli() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let issue = create_issue(&app, LOCAL_TENANT_ID, "No CLI").await;
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;

        fs::remove_file(&fixture.cli).expect("fake CLI should be removable");

        let (code, payload) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert_eq!(payload["error"]["code"], "agent_cli_unavailable");

        let (_, list) = list_runs(&app, LOCAL_TENANT_ID, "").await;
        assert_eq!(list["total"], 0, "a rejected trigger must not queue a run");
    }

    #[tokio::test]
    async fn archived_issues_cannot_be_triggered() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let issue = create_issue(&app, LOCAL_TENANT_ID, "Archived").await;
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;

        let (code, _) = send(
            app.clone(),
            request(
                Method::DELETE,
                &format!("/api/issues/{issue}"),
                LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(code, StatusCode::OK);

        let (code, payload) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert_eq!(payload["error"]["code"], "issue_archived");
    }

    #[tokio::test]
    async fn follow_up_queues_a_run_that_inherits_the_parent_session() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = test_support::state_with_executor(Arc::new(SessionExecutor::new(
            FollowUpBehavior::Hold,
        )))
        .await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue_in_status(&app, LOCAL_TENANT_ID, "Resume", Some("todo")).await;

        let (_, parent) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let parent_id = run_id(&parent);
        let parent = wait_for_run(&app, LOCAL_TENANT_ID, &parent_id, &["succeeded"]).await;
        assert_eq!(parent["session_id"], "sess-parent");
        assert!(parent["parent_run_id"].is_null());

        let (code, follow) = follow_up(
            &app,
            LOCAL_TENANT_ID,
            &parent_id,
            Some(json!({ "message": "  把测试补上  " })),
        )
        .await;
        assert_eq!(code, StatusCode::ACCEPTED, "{follow}");
        assert_eq!(follow["status"], "queued");
        assert_eq!(follow["parent_run_id"], parent_id);
        assert_eq!(follow["issue_id"], issue);
        assert_eq!(follow["agent_id"], agent);
        assert_eq!(follow["session_id"], "sess-parent");
        assert_eq!(follow["worktree_path"], "/tmp/session-worktree");
        assert_eq!(follow["branch"], "agent/TASK-1-sessione");
        assert_eq!(follow["prompt"], "把测试补上");
        assert_eq!(follow["previous_status"], "in_review");

        let follow_id = run_id(&follow);
        wait_for_run(&app, LOCAL_TENANT_ID, &follow_id, &["running"]).await;
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue).await,
            "in_progress"
        );

        // While the follow-up is active, a fresh trigger must be rejected the
        // same way a second follow-up is.
        let (code, payload) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert_eq!(payload["error"]["code"], "run_already_active");
    }

    #[tokio::test]
    async fn follow_up_rejects_a_parent_that_is_not_terminal() {
        let fixture = Fixture::new();
        let (_temp_dir, state) =
            test_support::state_with_executor(Arc::new(RecordingExecutor::default())).await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue(&app, LOCAL_TENANT_ID, "Busy").await;
        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let run_id = run_id(&run);
        wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["running"]).await;

        let (code, payload) = follow_up(
            &app,
            LOCAL_TENANT_ID,
            &run_id,
            Some(json!({ "message": "继续" })),
        )
        .await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert_eq!(payload["error"]["code"], "parent_run_not_terminal");
    }

    #[tokio::test]
    async fn follow_up_rejects_a_parent_without_a_session() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = test_support::state_with_executor(Arc::new(FailingExecutor)).await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue(&app, LOCAL_TENANT_ID, "No session").await;
        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let run_id = run_id(&run);
        wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["failed"]).await;

        let (code, payload) = follow_up(
            &app,
            LOCAL_TENANT_ID,
            &run_id,
            Some(json!({ "message": "继续" })),
        )
        .await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert_eq!(payload["error"]["code"], "parent_run_missing_session");
    }

    #[tokio::test]
    async fn concurrent_follow_ups_queue_exactly_one_run() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = test_support::state_with_executor(Arc::new(SessionExecutor::new(
            FollowUpBehavior::Hold,
        )))
        .await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue_in_status(&app, LOCAL_TENANT_ID, "Race", Some("todo")).await;
        let (_, parent) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let parent_id = run_id(&parent);
        wait_for_run(&app, LOCAL_TENANT_ID, &parent_id, &["succeeded"]).await;

        let mut tasks = Vec::new();
        for _ in 0..3 {
            let app = app.clone();
            let parent_id = parent_id.clone();
            tasks.push(tokio::spawn(async move {
                follow_up(
                    &app,
                    LOCAL_TENANT_ID,
                    &parent_id,
                    Some(json!({ "message": "继续" })),
                )
                .await
                .0
            }));
        }

        let mut accepted = 0;
        let mut conflicts = 0;
        for task in tasks {
            match task.await.expect("follow-up task should finish") {
                StatusCode::ACCEPTED => accepted += 1,
                StatusCode::CONFLICT => conflicts += 1,
                other => panic!("unexpected follow-up status {other}"),
            }
        }
        assert_eq!(accepted, 1, "only one follow-up may queue a run");
        assert_eq!(conflicts, 2, "the other follow-ups must conflict");

        let (_, list) = list_runs(&app, LOCAL_TENANT_ID, "").await;
        assert_eq!(list["total"], 2, "parent plus one follow-up: {list}");
    }

    #[tokio::test]
    async fn follow_up_validates_the_message() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = test_support::state_with_executor(Arc::new(SessionExecutor::new(
            FollowUpBehavior::Hold,
        )))
        .await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue(&app, LOCAL_TENANT_ID, "Validate").await;
        let (_, parent) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let parent_id = run_id(&parent);
        wait_for_run(&app, LOCAL_TENANT_ID, &parent_id, &["succeeded"]).await;

        for body in [
            json!({}),
            json!({ "message": "" }),
            json!({ "message": "   " }),
            json!({ "message": "x".repeat(20_001) }),
        ] {
            let (code, payload) = follow_up(&app, LOCAL_TENANT_ID, &parent_id, Some(body)).await;
            assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{payload}");
            assert_eq!(payload["error"]["code"], "validation_failed");
            assert!(
                payload["error"]["fields"]["message"].is_string(),
                "{payload}"
            );
        }

        let (code, payload) = follow_up(&app, LOCAL_TENANT_ID, &parent_id, None).await;
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert_eq!(payload["error"]["code"], "bad_request");

        let (code, _) = send(
            app.clone(),
            test_support::request_raw(
                Method::POST,
                &format!("/api/runs/{parent_id}/follow-up"),
                Some(LOCAL_TENANT_ID),
                Some("application/json"),
                b"{not json".to_vec(),
            ),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST);

        let message = "字".repeat(20_000);
        let (code, payload) = follow_up(
            &app,
            LOCAL_TENANT_ID,
            &parent_id,
            Some(json!({ "message": message })),
        )
        .await;
        assert_eq!(code, StatusCode::ACCEPTED, "{payload}");
        assert_eq!(
            payload["prompt"]
                .as_str()
                .map(|prompt| prompt.chars().count()),
            Some(20_000)
        );
    }

    #[tokio::test]
    async fn follow_up_is_tenant_scoped_and_rejects_archived_issues() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = test_support::state_with_executor(Arc::new(SessionExecutor::new(
            FollowUpBehavior::Succeed,
        )))
        .await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue(&app, LOCAL_TENANT_ID, "Private").await;
        let (_, parent) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let parent_id = run_id(&parent);
        wait_for_run(&app, LOCAL_TENANT_ID, &parent_id, &["succeeded"]).await;

        let (code, _) = follow_up(
            &app,
            TENANT2,
            &parent_id,
            Some(json!({ "message": "继续" })),
        )
        .await;
        assert_eq!(code, StatusCode::NOT_FOUND);

        let (code, _) = follow_up(
            &app,
            LOCAL_TENANT_ID,
            "missing-run",
            Some(json!({ "message": "继续" })),
        )
        .await;
        assert_eq!(code, StatusCode::NOT_FOUND);

        let (code, _) = send(
            app.clone(),
            request(
                Method::DELETE,
                &format!("/api/issues/{issue}"),
                LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(code, StatusCode::OK);

        let (code, payload) = follow_up(
            &app,
            LOCAL_TENANT_ID,
            &parent_id,
            Some(json!({ "message": "继续" })),
        )
        .await;
        assert_eq!(code, StatusCode::CONFLICT);
        assert_eq!(payload["error"]["code"], "issue_archived");
    }

    #[tokio::test]
    async fn follow_up_keeps_prefilled_fields_when_the_outcome_omits_them() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = test_support::state_with_executor(Arc::new(SessionExecutor::new(
            FollowUpBehavior::SucceedOmitted,
        )))
        .await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue(&app, LOCAL_TENANT_ID, "Keep fields").await;
        let (_, parent) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let parent_id = run_id(&parent);
        wait_for_run(&app, LOCAL_TENANT_ID, &parent_id, &["succeeded"]).await;

        let (code, follow) = follow_up(
            &app,
            LOCAL_TENANT_ID,
            &parent_id,
            Some(json!({ "message": "继续" })),
        )
        .await;
        assert_eq!(code, StatusCode::ACCEPTED, "{follow}");
        let follow_id = run_id(&follow);
        let finished = wait_for_run(&app, LOCAL_TENANT_ID, &follow_id, &["succeeded"]).await;

        assert_eq!(finished["session_id"], "sess-parent");
        assert_eq!(finished["worktree_path"], "/tmp/session-worktree");
        assert_eq!(finished["branch"], "agent/TASK-1-sessione");
    }

    #[tokio::test]
    async fn follow_up_on_a_done_issue_returns_it_to_review() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = test_support::state_with_executor(Arc::new(SessionExecutor::new(
            FollowUpBehavior::Succeed,
        )))
        .await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue_in_status(&app, LOCAL_TENANT_ID, "Done card", Some("done")).await;
        let (_, parent) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let parent_id = run_id(&parent);
        wait_for_run(&app, LOCAL_TENANT_ID, &parent_id, &["succeeded"]).await;
        move_issue(&app, LOCAL_TENANT_ID, &issue, "done").await;

        let (code, follow) = follow_up(
            &app,
            LOCAL_TENANT_ID,
            &parent_id,
            Some(json!({ "message": "再检查一遍" })),
        )
        .await;
        assert_eq!(code, StatusCode::ACCEPTED, "{follow}");
        assert_eq!(follow["previous_status"], "done");

        let follow_id = run_id(&follow);
        wait_for_run(&app, LOCAL_TENANT_ID, &follow_id, &["succeeded"]).await;
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue).await,
            "in_review"
        );
    }

    #[tokio::test]
    async fn failed_follow_up_blocks_the_issue() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = test_support::state_with_executor(Arc::new(SessionExecutor::new(
            FollowUpBehavior::Fail,
        )))
        .await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue(&app, LOCAL_TENANT_ID, "Fails").await;
        let (_, parent) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let parent_id = run_id(&parent);
        wait_for_run(&app, LOCAL_TENANT_ID, &parent_id, &["succeeded"]).await;

        let (code, follow) = follow_up(
            &app,
            LOCAL_TENANT_ID,
            &parent_id,
            Some(json!({ "message": "继续" })),
        )
        .await;
        assert_eq!(code, StatusCode::ACCEPTED);
        let follow_id = run_id(&follow);
        let failed = wait_for_run(&app, LOCAL_TENANT_ID, &follow_id, &["failed"]).await;
        assert_eq!(failed["error_code"], "exit_nonzero");
        assert_eq!(issue_status(&app, LOCAL_TENANT_ID, &issue).await, "blocked");
    }

    #[tokio::test]
    async fn cancelled_follow_up_restores_the_previous_status() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = test_support::state_with_executor(Arc::new(SessionExecutor::new(
            FollowUpBehavior::Hold,
        )))
        .await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue(&app, LOCAL_TENANT_ID, "Cancel me").await;
        let (_, parent) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let parent_id = run_id(&parent);
        wait_for_run(&app, LOCAL_TENANT_ID, &parent_id, &["succeeded"]).await;
        move_issue(&app, LOCAL_TENANT_ID, &issue, "done").await;

        let (code, follow) = follow_up(
            &app,
            LOCAL_TENANT_ID,
            &parent_id,
            Some(json!({ "message": "继续" })),
        )
        .await;
        assert_eq!(code, StatusCode::ACCEPTED);
        let follow_id = run_id(&follow);
        wait_for_run(&app, LOCAL_TENANT_ID, &follow_id, &["running"]).await;

        let (code, _) = cancel_run(&app, LOCAL_TENANT_ID, &follow_id).await;
        assert_eq!(code, StatusCode::OK);
        wait_for_run(&app, LOCAL_TENANT_ID, &follow_id, &["cancelled"]).await;
        assert_eq!(issue_status(&app, LOCAL_TENANT_ID, &issue).await, "done");
    }

    #[tokio::test]
    async fn another_tenant_cannot_trigger_view_or_cancel() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state);
        let issue = create_issue(&app, LOCAL_TENANT_ID, "Private").await;
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let run_id = run_id(&run);
        wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["running"]).await;

        let (code, _) = trigger(&app, TENANT2, &issue, &agent).await;
        assert_eq!(code, StatusCode::NOT_FOUND);

        let (code, _) = get_run(&app, TENANT2, &run_id).await;
        assert_eq!(code, StatusCode::NOT_FOUND);

        let (code, _) = cancel_run(&app, TENANT2, &run_id).await;
        assert_eq!(code, StatusCode::NOT_FOUND);

        let (code, list) = list_runs(&app, TENANT2, "").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(list["total"], 0, "another tenant must not see the run");
    }

    #[tokio::test]
    async fn startup_recovery_interrupts_running_runs() {
        let fixture = Fixture::new();
        let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
        let database_url = test_support::database_url(&temp_dir);
        let state = test_support::state_at(&database_url).await;
        let app = crate::router(state.clone());

        let issue_blocked =
            create_issue_in_status(&app, LOCAL_TENANT_ID, "Running", Some("todo")).await;
        let issue_changed =
            create_issue_in_status(&app, LOCAL_TENANT_ID, "Changed", Some("todo")).await;
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;

        let now = "2026-11-29T00:00:00Z";
        query(
            "UPDATE issue SET status = 'in_progress', revision = revision + 1, updated_at = ? \
             WHERE tenant_id = ? AND id = ?",
        )
        .bind(now)
        .bind(LOCAL_TENANT_ID.to_string())
        .bind(&issue_blocked)
        .execute(&state.pool)
        .await
        .expect("issue should enter in_progress");

        // The second issue was moved by the user during the run; recovery must
        // leave it alone and explain why.
        query(
            "UPDATE issue SET status = 'done', revision = revision + 1, updated_at = ? \
             WHERE tenant_id = ? AND id = ?",
        )
        .bind(now)
        .bind(LOCAL_TENANT_ID.to_string())
        .bind(&issue_changed)
        .execute(&state.pool)
        .await
        .expect("issue should move to done");

        for (run_id, issue_id) in [
            ("run-interrupted", issue_blocked.as_str()),
            ("run-overwritten", issue_changed.as_str()),
        ] {
            query(
                "INSERT INTO run \
                 (id, tenant_id, issue_id, agent_id, status, prompt, previous_status, \
                  issue_revision, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, 'running', 'prompt', 'todo', 2, ?, ?)",
            )
            .bind(run_id)
            .bind(LOCAL_TENANT_ID.to_string())
            .bind(issue_id)
            .bind(&agent)
            .bind(now)
            .bind(now)
            .execute(&state.pool)
            .await
            .expect("running run should be inserted");
        }

        let restarted = AppState::initialize_with_token(
            AppConfig::new(
                database_url,
                "127.0.0.1:0".parse().expect("bind address should parse"),
            ),
            ApiToken::from_secret(TOKEN),
        )
        .await
        .expect("restarted state should initialize");
        let restarted_app = crate::router(restarted);

        let (_, interrupted) = get_run(&restarted_app, LOCAL_TENANT_ID, "run-interrupted").await;
        assert_eq!(interrupted["status"], "failed");
        assert_eq!(interrupted["error_code"], "interrupted");
        assert_eq!(
            issue_status(&restarted_app, LOCAL_TENANT_ID, &issue_blocked).await,
            "blocked",
            "an interrupted run blocks the issue"
        );

        let (_, overwritten) = get_run(&restarted_app, LOCAL_TENANT_ID, "run-overwritten").await;
        assert_eq!(overwritten["status"], "failed");
        assert_eq!(overwritten["error_code"], "interrupted");
        assert_eq!(
            issue_status(&restarted_app, LOCAL_TENANT_ID, &issue_changed).await,
            "done",
            "recovery must not overwrite the user's status"
        );

        let comments = list_comments(&restarted_app, LOCAL_TENANT_ID, &issue_changed).await;
        assert!(
            comments["items"]
                .as_array()
                .expect("comments should be an array")
                .iter()
                .any(|comment| comment["author_type"] == "system"
                    && comment["body"]
                        .as_str()
                        .is_some_and(|body| body.contains("上次运行被中断"))),
            "recovery must explain the skipped write-back: {comments}"
        );
    }

    #[tokio::test]
    async fn shutdown_stops_live_executors_and_marks_runs_interrupted() {
        let fixture = Fixture::new();
        let executor = Arc::new(RecordingExecutor::default());
        let (_temp_dir, state) = test_support::state_with_executor(executor.clone()).await;
        let app = crate::router(state.clone());
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue_in_status(&app, LOCAL_TENANT_ID, "Exit", Some("todo")).await;
        let (code, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        assert_eq!(code, StatusCode::ACCEPTED, "trigger failed: {run}");
        let id = run_id(&run);
        wait_for_run(&app, LOCAL_TENANT_ID, &id, &["running"]).await;

        state
            .runs
            .shutdown()
            .await
            .expect("shutdown should succeed");

        let (_, stopped) = get_run(&app, LOCAL_TENANT_ID, &id).await;
        assert_eq!(stopped["status"], "failed");
        assert_eq!(stopped["error_code"], "interrupted");
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue).await,
            "blocked",
            "an interrupted run blocks the issue"
        );
        assert!(
            executor
                .cancelled
                .lock()
                .expect("cancellation log should lock")
                .contains(&id),
            "shutdown must wake live executors so their process groups are killed"
        );
    }

    #[tokio::test]
    async fn cancel_is_idempotent() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state);
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue(&app, LOCAL_TENANT_ID, "Once").await;
        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let run_id = run_id(&run);
        wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["running"]).await;

        let (code, first) = cancel_run(&app, LOCAL_TENANT_ID, &run_id).await;
        assert_eq!(code, StatusCode::OK);
        let first_cancelled = wait_for_run(&app, LOCAL_TENANT_ID, &run_id, &["cancelled"]).await;

        let (code, second) = cancel_run(&app, LOCAL_TENANT_ID, &run_id).await;
        assert_eq!(code, StatusCode::OK, "second cancel failed: {second}");
        assert_eq!(second["status"], "cancelled");
        assert_eq!(
            second["cancel_requested_at"], first_cancelled["cancel_requested_at"],
            "a repeated cancel must keep the original request timestamp"
        );
        assert_eq!(second["ended_at"], first_cancelled["ended_at"]);
        assert_eq!(first["status"], "running");
    }

    #[tokio::test]
    async fn replays_run_events_after_a_cursor() {
        let fixture = Fixture::new();
        let (temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state.clone());
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue(&app, LOCAL_TENANT_ID, "Replay").await;
        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let id = run_id(&run);

        for (seq, kind, payload) in [
            (1_i64, "init", json!({ "session_id": "sess" })),
            (2, "assistant", json!({ "text": "hello" })),
            (3, "result", json!({ "is_error": false })),
        ] {
            query(
                "INSERT INTO run_event \
                 (tenant_id, run_id, seq, kind, payload, created_at) \
                 VALUES (?, ?, ?, ?, ?, '2026-11-29T00:00:00Z')",
            )
            .bind(LOCAL_TENANT_ID.to_string())
            .bind(&id)
            .bind(seq)
            .bind(kind)
            .bind(payload.to_string())
            .execute(&state.pool)
            .await
            .expect("event should be inserted");
        }

        let (code, replay) = send(
            app.clone(),
            request(
                Method::GET,
                &format!("/api/runs/{id}/events?after_seq=1"),
                LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "replay failed: {replay}");
        assert_eq!(replay["total"], 2);
        assert_eq!(replay["items"][0]["seq"], 2);
        assert_eq!(replay["items"][0]["kind"], "assistant");
        assert_eq!(replay["items"][0]["payload"]["text"], "hello");
        assert_eq!(replay["items"][1]["seq"], 3);

        let (code, error) = send(
            app.clone(),
            request(
                Method::GET,
                &format!("/api/runs/{id}/events?after_seq=-1"),
                LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{error}");

        let (code, cross_tenant) = send(
            app,
            request(
                Method::GET,
                &format!("/api/runs/{id}/events"),
                TENANT2,
                None,
            ),
        )
        .await;
        assert_eq!(code, StatusCode::NOT_FOUND, "{cross_tenant}");
        drop(temp_dir);
    }

    #[tokio::test]
    async fn replay_returns_only_the_newest_window_of_a_long_run() {
        let fixture = Fixture::new();
        let (_temp_dir, state) = state().await;
        let app = crate::router(state.clone());
        let agent = create_agent(&app, LOCAL_TENANT_ID, &fixture, 1, 1800).await;
        let issue = create_issue(&app, LOCAL_TENANT_ID, "Long replay").await;
        let (_, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent).await;
        let id = run_id(&run);

        let total = 2_005_i64;
        query(
            "WITH RECURSIVE seqs(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seqs WHERE n < ?) \
             INSERT INTO run_event \
             (tenant_id, run_id, seq, kind, payload, created_at) \
             SELECT ?, ?, n, 'assistant', '{}', '2026-11-29T00:00:00Z' FROM seqs",
        )
        .bind(total)
        .bind(LOCAL_TENANT_ID.to_string())
        .bind(&id)
        .execute(&state.pool)
        .await
        .expect("events should be inserted");

        let (code, replay) = send(
            app.clone(),
            request(
                Method::GET,
                &format!("/api/runs/{id}/events"),
                LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "replay failed: {replay}");
        let items = replay["items"]
            .as_array()
            .expect("items should be an array");
        assert_eq!(items.len(), 2_000, "replay must be bounded");
        assert_eq!(items[0]["seq"], 6, "the window starts at the newest rows");
        assert_eq!(items[items.len() - 1]["seq"], total);
    }

    #[tokio::test]
    async fn sse_streams_a_snapshot_and_filters_other_tenants() {
        use axum::http::header;
        use tokio_stream::StreamExt as _;
        use tower::ServiceExt;

        let (_temp_dir, state) = state().await;
        add_tenant(&state, TENANT2).await;
        let app = crate::router(state.clone());

        let response = app
            .clone()
            .oneshot(request(
                Method::GET,
                "/api/events/stream",
                LOCAL_TENANT_ID,
                None,
            ))
            .await
            .expect("SSE should respond");
        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        assert!(
            content_type.starts_with("text/event-stream"),
            "{content_type}"
        );

        let mut body = response.into_body().into_data_stream();
        let first = tokio::time::timeout(Duration::from_secs(1), body.next())
            .await
            .expect("snapshot should arrive")
            .expect("body should yield")
            .expect("chunk should be readable");
        let first = String::from_utf8_lossy(&first);
        assert!(first.contains("event: snapshot"), "{first}");
        assert!(first.contains("\"issues\""), "{first}");
        assert!(first.contains("\"runs\""), "{first}");

        state.events().publish(
            LOCAL_TENANT_ID,
            "run.updated",
            json!({ "run": { "id": "run-live" } }),
        );
        let live = tokio::time::timeout(Duration::from_secs(1), body.next())
            .await
            .expect("live event should arrive")
            .expect("body should yield")
            .expect("chunk should be readable");
        let live = String::from_utf8_lossy(&live);
        assert!(live.contains("event: run.updated"), "{live}");
        assert!(live.contains("run-live"), "{live}");

        let other = app
            .oneshot(request(Method::GET, "/api/events/stream", TENANT2, None))
            .await
            .expect("second SSE should respond");
        assert_eq!(other.status(), StatusCode::OK);
        let mut other_body = other.into_body().into_data_stream();
        let other_snapshot = tokio::time::timeout(Duration::from_secs(1), other_body.next())
            .await
            .expect("second snapshot should arrive")
            .expect("body should yield")
            .expect("chunk should be readable");
        assert!(
            String::from_utf8_lossy(&other_snapshot).contains("event: snapshot"),
            "second connection should start with a snapshot"
        );

        state.events().publish(
            LOCAL_TENANT_ID,
            "run.updated",
            json!({ "run": { "id": "run-private" } }),
        );
        let leaked = tokio::time::timeout(Duration::from_millis(200), other_body.next()).await;
        assert!(leaked.is_err(), "another tenant's event leaked: {leaked:?}");
    }

    #[tokio::test]
    async fn real_runtime_completes_a_run_through_the_queue() {
        use std::os::unix::fs::PermissionsExt;

        use crate::modules::runs::{
            ClaudeRuntime, CleanupPolicy, EventBus, RunEventStore, WorktreeManager,
        };

        fn git(repo: &std::path::Path, args: &[&str]) {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(args)
                .output()
                .expect("git should run");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        let temp = tempfile::tempdir().expect("temporary directory should be created");
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).expect("repo directory should be created");
        git(&repo, &["init", "-q"]);
        git(&repo, &["config", "user.email", "test@example.com"]);
        git(&repo, &["config", "user.name", "Test"]);
        fs::write(repo.join("README.md"), "hello\n").expect("seed file should be written");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);

        let cli = temp.path().join("claude");
        fs::write(
            &cli,
            "#!/bin/sh\n\
             printf 'agent output\\n' > agent-output.txt\n\
             printf '%s\\n' '{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"working\"}]}}'\n\
             printf '%s\\n' '{\"type\":\"result\",\"is_error\":false,\"result\":\"done\",\"total_cost_usd\":0.02}'\n",
        )
        .expect("fake CLI should be written");
        let mut permissions = fs::metadata(&cli).expect("fake CLI").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&cli, permissions).expect("fake CLI should be executable");

        let db_temp = tempfile::tempdir().expect("database directory should be created");
        let pool = crate::platform::db::initialize_database(&test_support::database_url(&db_temp))
            .await
            .expect("database should initialize");
        let events = EventBus::default();
        let sink = RunEventStore::new(pool.clone(), events.clone());
        let runtime = Arc::new(ClaudeRuntime::new(
            WorktreeManager::new(temp.path().join("data")),
            CleanupPolicy::Never,
            sink,
        ));
        let state = AppState::with_executor_and_events(
            AppConfig::default(),
            pool,
            ApiToken::from_secret(TOKEN),
            runtime,
            events,
        );
        let app = crate::router(state);

        let (code, agent) = send(
            app.clone(),
            request(
                Method::POST,
                "/api/agents",
                LOCAL_TENANT_ID,
                Some(json!({
                    "name": "Runner",
                    "repo_path": repo.to_str().expect("repo path"),
                    "cli_path": cli.to_str().expect("cli path"),
                    "concurrency": 1,
                    "timeout_secs": 30,
                })),
            ),
        )
        .await;
        assert_eq!(code, StatusCode::CREATED, "agent setup failed: {agent}");
        let agent_id = agent["id"].as_str().expect("agent id").to_owned();

        let issue = create_issue(&app, LOCAL_TENANT_ID, "Real runtime").await;
        let (code, run) = trigger(&app, LOCAL_TENANT_ID, &issue, &agent_id).await;
        assert_eq!(code, StatusCode::ACCEPTED, "trigger failed: {run}");
        let id = run_id(&run);

        let finished = wait_for_run(&app, LOCAL_TENANT_ID, &id, &["succeeded"]).await;
        assert_eq!(finished["cost_usd"], json!(0.02));
        let branch = finished["branch"].as_str().expect("branch").to_owned();
        assert!(branch.starts_with("agent/TASK-"));
        let worktree = PathBuf::from(finished["worktree_path"].as_str().expect("worktree path"));
        assert!(worktree.join("agent-output.txt").is_file());
        assert_eq!(
            issue_status(&app, LOCAL_TENANT_ID, &issue).await,
            "in_review"
        );
        git(
            &repo,
            &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
        );
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["status", "--porcelain"])
            .output()
            .expect("git status should run");
        assert!(status.stdout.is_empty(), "main repo must stay untouched");

        let mut event_items = Vec::new();
        for _ in 0..100 {
            let (code, list) = send(
                app.clone(),
                request(
                    Method::GET,
                    &format!("/api/runs/{id}/events?after_seq=0"),
                    LOCAL_TENANT_ID,
                    None,
                ),
            )
            .await;
            assert_eq!(code, StatusCode::OK, "event replay failed: {list}");
            event_items = list["items"]
                .as_array()
                .cloned()
                .expect("events should be an array");
            if event_items.iter().any(|event| event["kind"] == "result") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(event_items[0]["seq"], 1, "{event_items:?}");
        assert!(
            event_items.iter().any(|event| event["kind"] == "assistant"),
            "stdout events should be persisted: {event_items:?}"
        );
        assert!(
            event_items.iter().any(|event| event["kind"] == "result"),
            "the result event should be persisted: {event_items:?}"
        );

        let comments = list_comments(&app, LOCAL_TENANT_ID, &issue).await;
        assert!(
            comments["items"]
                .as_array()
                .expect("comments should be an array")
                .iter()
                .any(|comment| comment["author_type"] == "agent"
                    && comment["body"].as_str().is_some_and(|body| {
                        body.contains("运行成功") && body.contains(&branch)
                    })),
            "the success comment should mention the run branch: {comments}"
        );
        drop(db_temp);
    }
}
