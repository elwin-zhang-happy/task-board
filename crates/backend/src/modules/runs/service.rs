//! Run queue: persistence, scheduling, concurrency, cancellation, recovery.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde_json::json;
use sqlx_sqlite::SqliteTransaction;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{
    runtime::Handle,
    sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore, watch},
};
use uuid::Uuid;

use crate::{
    modules::{
        agents::{cli, repo as agent_repo, repo::AgentRow},
        issues::{repo as issue_repo, service as issue_service},
        runs::{
            dto::{ListRunsQuery, Run, RunEventList, RunEventRecord, RunList, is_run_status},
            event_repo,
            executor::{
                HoldExecutor, ResumeTarget, RunContext, RunExecutor, RunFuture, RunOutcome,
                RunOutcomeKind,
            },
            repo::{self, FinishRun, NewRun, RunIssue, RunRow},
            stream::EventBus,
        },
    },
    platform::{
        db::{DatabasePool, WriteTransactionFuture},
        error::AppError,
        tenant::TenantId,
    },
};

/// How long a cancelled run may take to acknowledge before the queue stops
/// waiting for its executor.
const CANCEL_GRACE: Duration = Duration::from_secs(5);

/// Author name stored on system comments written by the queue.
const SYSTEM_AUTHOR: &str = "运行队列";

/// Default timeout used when the agent row stores an impossible value.
const FALLBACK_TIMEOUT_SECS: u64 = 1800;

/// Maximum agent concurrency accepted by configuration.
const MAX_CONCURRENCY: i64 = 4;

/// Per-agent semaphore plus the limit it was created with.
struct AgentSemaphore {
    semaphore: Arc<Semaphore>,
    limit: i64,
}

/// One run that the queue has promoted to `running`.
struct StartedRun {
    run: RunRow,
    issue_number: i64,
    issue_title: String,
}

/// Process-wide run scheduler.
///
/// The `run` table is the source of truth. The in-memory state here only
/// carries claims, cancellation signals, and semaphores; losing it does not
/// lose queued work, because [`RunService::recover`] and the worker rescan the
/// table.
pub struct RunService {
    pool: DatabasePool,
    write_lock: Arc<Mutex<()>>,
    executor: Arc<dyn RunExecutor>,
    events: EventBus,
    wake: Notify,
    started: AtomicBool,
    stopping: AtomicBool,
    claimed: Mutex<HashSet<String>>,
    cancellations: Mutex<HashMap<String, watch::Sender<bool>>>,
    semaphores: Mutex<HashMap<String, AgentSemaphore>>,
}

impl fmt::Debug for RunService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RunService")
            .field("executor", &"RunExecutor")
            .field("started", &self.started.load(Ordering::Relaxed))
            .field("stopping", &self.stopping.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl RunService {
    /// Creates the scheduler. The worker starts lazily on the first trigger,
    /// which keeps `AppState::with_token` callable outside a runtime.
    pub fn new(
        pool: DatabasePool,
        write_lock: Arc<Mutex<()>>,
        executor: Arc<dyn RunExecutor>,
        events: EventBus,
    ) -> Arc<Self> {
        Arc::new(Self {
            pool,
            write_lock,
            executor,
            events,
            wake: Notify::new(),
            started: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            claimed: Mutex::new(HashSet::new()),
            cancellations: Mutex::new(HashMap::new()),
            semaphores: Mutex::new(HashMap::new()),
        })
    }

    /// Creates the scheduler with the placeholder executor used until V1.1-03.
    pub fn with_hold_executor(pool: DatabasePool, write_lock: Arc<Mutex<()>>) -> Arc<Self> {
        Self::new(
            pool,
            write_lock,
            Arc::new(HoldExecutor),
            EventBus::default(),
        )
    }

    /// Starts the worker loop once per process.
    pub fn start(self: &Arc<Self>) {
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }

        let Ok(handle) = Handle::try_current() else {
            // No runtime yet; a later trigger will try again.
            self.started.store(false, Ordering::SeqCst);
            return;
        };

        let service = Arc::clone(self);
        handle.spawn(async move { service.worker().await });
        self.wake.notify_one();
    }

    /// Queues one run for an issue.
    pub async fn trigger(
        self: &Arc<Self>,
        tenant: TenantId,
        issue_id: &str,
        agent_id: Option<String>,
    ) -> Result<Run, AppError> {
        let agent_id = validate_agent_id(agent_id)?;
        let issue_id = issue_id.to_owned();

        let run = self
            .with_write_tx(|tx| {
                Box::pin(async move {
                    let conn = &mut **tx;

                    let Some(issue) = repo::get_active_issue(conn, tenant, &issue_id).await? else {
                        let archived = repo::get_issue_any(conn, tenant, &issue_id)
                            .await?
                            .is_some();
                        return Err(if archived {
                            AppError::Conflict {
                                code: "issue_archived",
                                message: "Archived issues cannot be run",
                            }
                        } else {
                            AppError::NotFound { resource: "issue" }
                        });
                    };

                    let Some(agent) = agent_repo::get_in(conn, tenant, &agent_id).await? else {
                        return Err(AppError::NotFound { resource: "agent" });
                    };
                    if !agent.enabled {
                        return Err(AppError::Conflict {
                            code: "agent_disabled",
                            message: "Agent is disabled",
                        });
                    }

                    // A run must never be queued for a missing CLI: the user
                    // would only see a fake queue entry, and the probe result
                    // would be bypassed.
                    let cli_available = match agent.cli_path.as_deref() {
                        Some(path) => cli::existing_binary(&cli::expand_path(path))
                            .await
                            .is_some(),
                        None => false,
                    };
                    if !cli_available {
                        return Err(AppError::Conflict {
                            code: "agent_cli_unavailable",
                            message: "Agent CLI is not available; probe it in settings and retry",
                        });
                    }

                    if repo::active_for_issue(conn, tenant, &issue_id).await? {
                        return Err(AppError::Conflict {
                            code: "run_already_active",
                            message: "This issue already has an active run",
                        });
                    }

                    let now = now_rfc3339()?;
                    let id = Uuid::now_v7().to_string();
                    let prompt = build_prompt(&issue);
                    let new = NewRun {
                        id: &id,
                        issue_id: &issue_id,
                        agent_id: &agent_id,
                        session_id: None,
                        worktree_path: None,
                        branch: None,
                        parent_run_id: None,
                        prompt: &prompt,
                        previous_status: &issue.status,
                        issue_revision: issue.revision,
                        now: &now,
                    };

                    match repo::insert(conn, tenant, &new).await {
                        Ok(()) => {}
                        Err(error) if is_unique_violation(&error) => {
                            return Err(AppError::Conflict {
                                code: "run_already_active",
                                message: "This issue already has an active run",
                            });
                        }
                        Err(error) => return Err(error.into()),
                    }

                    load_created_run(conn, tenant, &id).await
                })
            })
            .await?;

        // Publish before waking the worker so a queued snapshot cannot arrive
        // after the running one.
        self.publish_run(tenant, &run);
        self.start();
        self.wake.notify_one();
        Ok(run)
    }

    /// Queues a follow-up run that resumes a finished run's Claude session.
    ///
    /// The new run copies the parent's agent, session, worktree, and branch;
    /// everything else (queueing, concurrency, cancellation, recovery) reuses
    /// the normal trigger path.
    pub async fn follow_up(
        self: &Arc<Self>,
        tenant: TenantId,
        parent_run_id: &str,
        message: Option<String>,
    ) -> Result<Run, AppError> {
        let parent_run_id = parent_run_id.to_owned();

        let run = self
            .with_write_tx(|tx| {
                Box::pin(async move {
                    let conn = &mut **tx;
                    let message = validate_follow_up_message(message)?;

                    let Some(parent) = repo::get_in(conn, tenant, &parent_run_id).await? else {
                        return Err(AppError::NotFound { resource: "run" });
                    };
                    if !matches!(parent.status.as_str(), "succeeded" | "failed" | "cancelled") {
                        return Err(AppError::Conflict {
                            code: "parent_run_not_terminal",
                            message: "The parent run has not finished yet",
                        });
                    }

                    let (Some(session_id), Some(worktree_path), Some(branch)) = (
                        parent.session_id.as_deref(),
                        parent.worktree_path.as_deref(),
                        parent.branch.as_deref(),
                    ) else {
                        return Err(AppError::Conflict {
                            code: "parent_run_missing_session",
                            message: "The parent run has no session to resume",
                        });
                    };

                    let Some(issue) =
                        repo::get_active_issue(conn, tenant, &parent.issue_id).await?
                    else {
                        let archived = repo::get_issue_any(conn, tenant, &parent.issue_id)
                            .await?
                            .is_some();
                        return Err(if archived {
                            AppError::Conflict {
                                code: "issue_archived",
                                message: "Archived issues cannot be run",
                            }
                        } else {
                            AppError::NotFound { resource: "issue" }
                        });
                    };

                    let Some(agent) = agent_repo::get_in(conn, tenant, &parent.agent_id).await?
                    else {
                        return Err(AppError::NotFound { resource: "agent" });
                    };
                    if !agent.enabled {
                        return Err(AppError::Conflict {
                            code: "agent_disabled",
                            message: "Agent is disabled",
                        });
                    }
                    let cli_available = match agent.cli_path.as_deref() {
                        Some(path) => cli::existing_binary(&cli::expand_path(path))
                            .await
                            .is_some(),
                        None => false,
                    };
                    if !cli_available {
                        return Err(AppError::Conflict {
                            code: "agent_cli_unavailable",
                            message: "Agent CLI is not available; probe it in settings and retry",
                        });
                    }

                    if repo::active_for_issue(conn, tenant, &issue.id).await? {
                        return Err(AppError::Conflict {
                            code: "run_already_active",
                            message: "This issue already has an active run",
                        });
                    }

                    let now = now_rfc3339()?;
                    let id = Uuid::now_v7().to_string();
                    let new = NewRun {
                        id: &id,
                        issue_id: &issue.id,
                        agent_id: &parent.agent_id,
                        session_id: Some(session_id),
                        worktree_path: Some(worktree_path),
                        branch: Some(branch),
                        parent_run_id: Some(&parent.id),
                        prompt: &message,
                        previous_status: &issue.status,
                        issue_revision: issue.revision,
                        now: &now,
                    };

                    match repo::insert(conn, tenant, &new).await {
                        Ok(()) => {}
                        Err(error) if is_unique_violation(&error) => {
                            return Err(AppError::Conflict {
                                code: "run_already_active",
                                message: "This issue already has an active run",
                            });
                        }
                        Err(error) => return Err(error.into()),
                    }

                    load_created_run(conn, tenant, &id).await
                })
            })
            .await?;

        self.publish_run(tenant, &run);
        self.start();
        self.wake.notify_one();
        Ok(run)
    }

    /// Lists runs of the tenant, newest first.
    pub async fn list(&self, tenant: TenantId, query: ListRunsQuery) -> Result<RunList, AppError> {
        let issue_id = query
            .issue_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let statuses = unique_statuses(query.status.unwrap_or_default())?;

        let rows = repo::list(&self.pool, tenant, issue_id, &statuses).await?;
        let mut items = rows.into_iter().map(repo::row_to_run).collect::<Vec<_>>();
        self.fill_queue_positions(tenant, &mut items).await?;
        let total = i64::try_from(items.len())
            .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;

        Ok(RunList { items, total })
    }

    /// Adds the per-agent queue position to every queued run in `items`.
    async fn fill_queue_positions(
        &self,
        tenant: TenantId,
        items: &mut [Run],
    ) -> Result<(), AppError> {
        if !items.iter().any(|run| run.status == "queued") {
            return Ok(());
        }

        let queued = repo::list_queued_for_tenant(&self.pool, tenant).await?;
        let mut per_agent: HashMap<String, i64> = HashMap::new();
        let mut positions: HashMap<String, i64> = HashMap::new();
        for row in queued {
            let next = per_agent.entry(row.agent_id.clone()).or_insert(0);
            *next += 1;
            positions.insert(row.id, *next);
        }
        for item in items {
            item.queue_position = positions.get(&item.id).copied();
        }
        Ok(())
    }

    /// Loads one run, scoped to the tenant.
    pub async fn get(&self, tenant: TenantId, id: &str) -> Result<Run, AppError> {
        let mut run = repo::get(&self.pool, tenant, id)
            .await?
            .map(repo::row_to_run)
            .ok_or(AppError::NotFound { resource: "run" })?;
        if run.status == "queued" {
            run.queue_position = Some(
                repo::queued_ahead(&self.pool, tenant, &run.agent_id, &run.created_at, &run.id)
                    .await?
                    + 1,
            );
        }
        Ok(run)
    }

    /// Replays persisted events after `after_seq`, scoped to the tenant.
    pub async fn events(
        &self,
        tenant: TenantId,
        run_id: &str,
        after_seq: i64,
    ) -> Result<RunEventList, AppError> {
        if repo::get(&self.pool, tenant, run_id).await?.is_none() {
            return Err(AppError::NotFound { resource: "run" });
        }

        let rows = event_repo::list_after(
            &self.pool,
            tenant,
            run_id,
            after_seq,
            event_repo::REPLAY_LIMIT,
        )
        .await?;
        let items = rows
            .into_iter()
            .map(|row| RunEventRecord {
                run_id: row.run_id,
                seq: row.seq,
                kind: row.kind,
                payload: serde_json::from_str::<serde_json::Value>(&row.payload)
                    .unwrap_or_else(|_| serde_json::Value::String(row.payload.clone())),
                created_at: row.created_at,
            })
            .collect::<Vec<_>>();
        let total = i64::try_from(items.len())
            .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;

        Ok(RunEventList { items, total })
    }

    /// Cancels a run. Terminal runs are returned unchanged (idempotent).
    pub async fn cancel(self: &Arc<Self>, tenant: TenantId, id: &str) -> Result<Run, AppError> {
        let id = id.to_owned();
        let (run, running) = self
            .with_write_tx(|tx| {
                let id = id.clone();
                Box::pin(async move {
                    let conn = &mut **tx;
                    let Some(current) = repo::get_in(conn, tenant, &id).await? else {
                        return Err(AppError::NotFound { resource: "run" });
                    };
                    let now = now_rfc3339()?;

                    match current.status.as_str() {
                        "queued" => {
                            let row = match repo::cancel_queued(conn, tenant, &id, &now).await? {
                                Some(row) => row,
                                None => {
                                    repo::get_in(conn, tenant, &id).await?.ok_or_else(|| {
                                        AppError::Unexpected(anyhow::anyhow!("queued run vanished"))
                                    })?
                                }
                            };
                            Ok((repo::row_to_run(row), false))
                        }
                        "running" => {
                            let row = repo::request_cancel(conn, tenant, &id, &now)
                                .await?
                                .ok_or_else(|| {
                                    AppError::Unexpected(anyhow::anyhow!(
                                        "running run vanished during cancel"
                                    ))
                                })?;
                            Ok((repo::row_to_run(row), true))
                        }
                        _ => Ok((repo::row_to_run(current), false)),
                    }
                })
            })
            .await?;

        // Publish the cancellation request before the executor can publish the
        // terminal state, so SSE clients never see updates out of order.
        self.publish_run(tenant, &run);

        if running {
            self.start();
            if !self.signal_cancel(&id).await {
                // A running row without a live task is normally reconciled by
                // startup recovery. Cancel it here anyway so the API is not
                // stuck waiting for a restart.
                self.finalize_cancel_orphan(tenant, &id).await?;
            }
            self.wake.notify_one();
        }

        Ok(run)
    }

    /// Reconciles runs left `running` by a previous process, then resumes the
    /// queue. Called once during backend startup.
    pub async fn recover(self: &Arc<Self>) -> Result<(), AppError> {
        self.reconcile_running().await?;
        self.start();
        self.wake.notify_one();
        Ok(())
    }

    /// Marks active runs interrupted, stops their process groups, and stops the
    /// worker. Called on exit.
    ///
    /// Rows are reconciled first so the runners' own `finalize` calls become
    /// no-ops: an application exit must record `failed(interrupted)`, not a
    /// user cancellation. Cancellation is then signalled anyway, because the
    /// child process group belongs to this process and would otherwise keep
    /// running (and spending money) after the app quits.
    pub async fn shutdown(self: &Arc<Self>) -> Result<(), AppError> {
        self.stopping.store(true, Ordering::SeqCst);
        self.reconcile_running().await?;

        let run_ids = self
            .cancellations
            .lock()
            .await
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for run_id in &run_ids {
            self.signal_cancel(run_id).await;
        }

        // Give each runner a bounded chance to kill its group and clear its
        // claim. The host bounds this call too, but returning early would leave
        // the last few processes behind.
        let deadline = tokio::time::Instant::now() + CANCEL_GRACE;
        loop {
            let remaining = self.claimed.lock().await.len();
            if remaining == 0 {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!(
                    remaining,
                    "runs did not stop within the shutdown grace period"
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        Ok(())
    }

    async fn worker(self: Arc<Self>) {
        loop {
            self.wake.notified().await;
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }

            loop {
                match self.dispatch().await {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(error) => {
                        tracing::error!(%error, "run queue dispatch failed");
                        break;
                    }
                }
            }
        }
    }

    /// Starts as many queued runs as the per-agent limits allow.
    ///
    /// Returns whether at least one run was claimed; the worker loops while
    /// this is true so a released permit is filled immediately.
    async fn dispatch(self: &Arc<Self>) -> Result<bool, AppError> {
        // Exit recovery must not race with a new run being promoted.
        if self.stopping.load(Ordering::SeqCst) {
            return Ok(false);
        }

        let queued = repo::list_queued(&self.pool).await?;
        let mut progressed = false;
        // An agent whose earliest queued run cannot start must not let a later
        // run jump the queue when a permit frees up mid-scan.
        let mut blocked_agents = HashSet::new();

        for row in queued {
            let tenant = parse_tenant(&row.tenant_id)?;
            let agent_key = format!("{tenant}:{}", row.agent_id);
            if blocked_agents.contains(&agent_key) {
                continue;
            }

            if self.claimed.lock().await.contains(&row.id) {
                continue;
            }

            let Some(agent) = agent_repo::get(&self.pool, tenant, &row.agent_id).await? else {
                self.fail_queued(
                    tenant,
                    &row,
                    "agent_missing",
                    "the configured agent no longer exists",
                )
                .await?;
                progressed = true;
                continue;
            };

            // Disabling an agent is reversible, so leave its queued runs in
            // place rather than failing them. New triggers are already
            // rejected by the service.
            if !agent.enabled {
                blocked_agents.insert(agent_key);
                continue;
            }

            let semaphore = self
                .agent_semaphore(tenant, &row.agent_id, agent.concurrency)
                .await;
            let Ok(permit) = semaphore.try_acquire_owned() else {
                blocked_agents.insert(agent_key);
                continue;
            };

            let mut claimed = self.claimed.lock().await;
            if !claimed.insert(row.id.clone()) {
                continue;
            }
            drop(claimed);

            let (cancel_tx, cancel_rx) = watch::channel(false);
            self.cancellations
                .lock()
                .await
                .insert(row.id.clone(), cancel_tx);

            progressed = true;
            self.spawn_run(row, tenant, agent, permit, cancel_rx);
        }

        Ok(progressed)
    }

    fn spawn_run(
        self: &Arc<Self>,
        row: RunRow,
        tenant: TenantId,
        agent: AgentRow,
        permit: OwnedSemaphorePermit,
        cancel_rx: watch::Receiver<bool>,
    ) {
        let Ok(handle) = Handle::try_current() else {
            tracing::error!(run_id = %row.id, "no tokio runtime to run the queue");
            return;
        };

        let service = Arc::clone(self);
        let run_id = row.id.clone();
        handle.spawn(async move {
            let _guard = RunnerGuard::new(Arc::clone(&service), run_id.clone());
            let _permit = permit;

            if let Err(error) = service.run_one(row, tenant, agent, cancel_rx).await {
                tracing::error!(%error, run_id = %run_id, "run task failed");
                let _ = service
                    .finalize(
                        tenant,
                        &run_id,
                        RunOutcome::failed("internal", "run task failed"),
                    )
                    .await;
            }
        });
    }

    async fn run_one(
        &self,
        row: RunRow,
        tenant: TenantId,
        agent: AgentRow,
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<(), AppError> {
        let Some(started) = self.promote(&row, tenant, &agent).await? else {
            // The run may have failed while still queued; publish its terminal
            // row so SSE clients do not keep a stale queued badge.
            self.publish_run_by_id(tenant, &row.id).await;
            return Ok(());
        };

        let published = repo::row_to_run(started.run.clone());
        self.publish_run(tenant, &published);
        self.publish_issue(tenant, &started.run.issue_id).await;

        let outcome = self.execute(&started, tenant, &agent, cancel_rx).await;
        self.finalize(tenant, &started.run.id, outcome).await?;
        Ok(())
    }

    /// Promotes a queued run: re-read the issue, move it to `in_progress` with
    /// a status CAS, then mark the run `running`.
    ///
    /// Any change to the issue while it was queued fails the run with
    /// `issue_changed`, writes an explanatory comment, and never starts an
    /// executor.
    async fn promote(
        &self,
        row: &RunRow,
        tenant: TenantId,
        agent: &AgentRow,
    ) -> Result<Option<StartedRun>, AppError> {
        let cli_available = match agent.cli_path.as_deref() {
            Some(path) => cli::existing_binary(&cli::expand_path(path))
                .await
                .is_some(),
            None => false,
        };
        if !cli_available {
            let run_id = row.id.clone();
            self.with_write_tx(|tx| {
                Box::pin(async move {
                    let conn = &mut **tx;
                    let now = now_rfc3339()?;
                    if let Some(failed) = repo::fail_queued(
                        conn,
                        tenant,
                        &run_id,
                        "cli_not_found",
                        "agent CLI is not available",
                        &now,
                    )
                    .await?
                    {
                        insert_comment(
                            conn,
                            tenant,
                            &failed.issue_id,
                            "运行未启动：智能体 CLI 不可用，请在设置中重新探测后重试。",
                            &now,
                        )
                        .await?;
                    }
                    Ok(())
                })
            })
            .await?;
            return Ok(None);
        }

        let run_id = row.id.clone();
        self.with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let Some(run) = repo::get_in(conn, tenant, &run_id).await? else {
                    return Ok(None);
                };
                // Cancelled while waiting for a permit.
                if run.status != "queued" {
                    return Ok(None);
                }

                let now = now_rfc3339()?;
                let Some(issue) = repo::get_active_issue(conn, tenant, &run.issue_id).await? else {
                    let current_status = repo::get_issue_any(conn, tenant, &run.issue_id)
                        .await?
                        .map(|issue| issue.status);
                    let message = match current_status {
                        Some(status) => format!(
                            "运行未启动：任务已被归档（当前状态「{status}」），请恢复后重新触发。"
                        ),
                        None => "运行未启动：任务已不存在。".to_owned(),
                    };
                    if let Some(failed) = repo::fail_queued(
                        conn,
                        tenant,
                        &run_id,
                        "issue_changed",
                        &message,
                        &now,
                    )
                    .await?
                    {
                        insert_comment(conn, tenant, &failed.issue_id, &message, &now).await?;
                    }
                    return Ok(None);
                };

                let expected = run
                    .previous_status
                    .as_deref()
                    .unwrap_or(issue.status.as_str());
                if issue.status != expected {
                    let message = format!(
                        "运行未启动：排队期间任务状态已从「{expected}」变为「{}」，请确认后重新触发。",
                        issue.status
                    );
                    if let Some(failed) = repo::fail_queued(
                        conn,
                        tenant,
                        &run_id,
                        "issue_changed",
                        &message,
                        &now,
                    )
                    .await?
                    {
                        insert_comment(conn, tenant, &failed.issue_id, &message, &now).await?;
                    }
                    return Ok(None);
                }

                let Some(new_revision) =
                    repo::start_issue(conn, tenant, &run.issue_id, &issue.status, &now).await?
                else {
                    let message =
                        "运行未启动：任务状态在启动前发生了变化，请确认后重新触发。".to_owned();
                    if let Some(failed) = repo::fail_queued(
                        conn,
                        tenant,
                        &run_id,
                        "issue_changed",
                        &message,
                        &now,
                    )
                    .await?
                    {
                        insert_comment(conn, tenant, &failed.issue_id, &message, &now).await?;
                    }
                    return Ok(None);
                };

                let Some(started) =
                    repo::start_running(conn, tenant, &run_id, new_revision, &now).await?
                else {
                    // Defensive: put the issue back if the run disappeared
                    // between the two guarded updates.
                    repo::leave_in_progress(conn, tenant, &run.issue_id, &issue.status, &now)
                        .await?;
                    return Ok(None);
                };

                Ok(Some(StartedRun {
                    run: started,
                    issue_number: issue.number,
                    issue_title: issue.title,
                }))
            })
        })
        .await
    }

    /// Runs the executor with the agent timeout and watch-based cancellation.
    async fn execute(
        &self,
        started: &StartedRun,
        tenant: TenantId,
        agent: &AgentRow,
        cancel_rx: watch::Receiver<bool>,
    ) -> RunOutcome {
        let run = &started.run;
        let resume = match run.parent_run_id.as_deref() {
            None => None,
            Some(_) => {
                let (Some(session_id), Some(worktree_path), Some(branch)) = (
                    run.session_id.clone(),
                    run.worktree_path.clone(),
                    run.branch.clone(),
                ) else {
                    return RunOutcome::failed(
                        "resume_unavailable",
                        "the follow-up run is missing its session, worktree, or branch",
                    );
                };
                Some(ResumeTarget {
                    session_id,
                    worktree_path,
                    branch,
                })
            }
        };
        let context = RunContext {
            run_id: run.id.clone(),
            tenant_id: tenant,
            issue_id: run.issue_id.clone(),
            issue_number: started.issue_number,
            issue_title: started.issue_title.clone(),
            agent_id: run.agent_id.clone(),
            prompt: run.prompt.clone(),
            repo_path: agent.repo_path.clone(),
            cli_path: agent.cli_path.clone().unwrap_or_default(),
            permission_mode: agent.permission_mode.clone(),
            model: agent.model.clone(),
            max_turns: agent.max_turns,
            max_budget_usd: agent.max_budget_usd,
            resume,
            cancel: cancel_rx.clone(),
        };

        let timeout_secs = u64::try_from(agent.timeout_secs)
            .ok()
            .filter(|value| *value > 0)
            .unwrap_or(FALLBACK_TIMEOUT_SECS);
        let execution: RunFuture = self.executor.execute(context);
        let sleep = tokio::time::sleep(Duration::from_secs(timeout_secs));
        tokio::pin!(execution);
        tokio::pin!(sleep);

        tokio::select! {
            outcome = &mut execution => outcome,
            () = wait_for_cancel(cancel_rx) => {
                self.executor.cancel(&run.id).await;
                match tokio::time::timeout(CANCEL_GRACE, &mut execution).await {
                    Ok(outcome) => outcome,
                    Err(_) => RunOutcome::cancelled(),
                }
            }
            () = &mut sleep => {
                // Wake the executor through the same channel used by an
                // explicit cancel, then stop waiting after the grace period.
                let _ = self.signal_cancel(&run.id).await;
                match tokio::time::timeout(CANCEL_GRACE, &mut execution).await {
                    // Keep the runtime's worktree, branch, exit code, and cost
                    // so an interrupted run can still be inspected.
                    Ok(mut outcome) => {
                        outcome.kind = RunOutcomeKind::TimedOut;
                        outcome.error_code = Some("timeout".to_owned());
                        outcome.error_message =
                            Some("run exceeded the configured timeout".to_owned());
                        outcome
                    }
                    Err(_) => RunOutcome::timed_out(),
                }
            }
        }
    }

    /// Writes the terminal status and applies the issue transition.
    async fn finalize(
        &self,
        tenant: TenantId,
        run_id: &str,
        outcome: RunOutcome,
    ) -> Result<Option<Run>, AppError> {
        let run_id = run_id.to_owned();
        let finished = self
            .with_write_tx(|tx| {
                Box::pin(async move {
                    let conn = &mut **tx;
                    let Some(run) = repo::get_in(conn, tenant, &run_id).await? else {
                        return Ok(None);
                    };
                    if run.status != "running" {
                        return Ok(None);
                    }

                    let now = now_rfc3339()?;
                    let cancelled = run.cancel_requested_at.is_some()
                        || outcome.kind == RunOutcomeKind::Cancelled;
                    let (status, error_code, error_message, restore_status) = if cancelled {
                        (
                            "cancelled",
                            Some(
                                outcome
                                    .error_code
                                    .clone()
                                    .unwrap_or_else(|| "cancelled".to_owned()),
                            ),
                            Some(
                                outcome
                                    .error_message
                                    .clone()
                                    .unwrap_or_else(|| "run was cancelled".to_owned()),
                            ),
                            true,
                        )
                    } else {
                        match outcome.kind {
                            RunOutcomeKind::Succeeded => ("succeeded", None, None, false),
                            RunOutcomeKind::TimedOut => (
                                "failed",
                                Some("timeout".to_owned()),
                                Some("run exceeded the configured timeout".to_owned()),
                                true,
                            ),
                            RunOutcomeKind::Failed | RunOutcomeKind::Cancelled => (
                                "failed",
                                Some(
                                    outcome
                                        .error_code
                                        .clone()
                                        .unwrap_or_else(|| "exit_nonzero".to_owned()),
                                ),
                                outcome.error_message.clone(),
                                false,
                            ),
                        }
                    };

                    let finished = repo::finish(
                        conn,
                        tenant,
                        &run_id,
                        &FinishRun {
                            status,
                            exit_code: outcome.exit_code,
                            error_code: error_code.as_deref(),
                            error_message: error_message.as_deref(),
                            cost_usd: outcome.cost_usd,
                            session_id: outcome.session_id.as_deref(),
                            worktree_path: outcome.worktree_path.as_deref(),
                            branch: outcome.branch.as_deref(),
                            now: &now,
                        },
                    )
                    .await?;
                    let Some(finished) = finished else {
                        return Ok(None);
                    };

                    let transitioned = if restore_status {
                        match finished.previous_status.as_deref() {
                            Some(previous) if previous != "in_progress" => {
                                repo::leave_in_progress(
                                    conn,
                                    tenant,
                                    &finished.issue_id,
                                    previous,
                                    &now,
                                )
                                .await?
                            }
                            // The issue was already in progress before the run;
                            // there is no earlier state to restore.
                            Some(_) | None => true,
                        }
                    } else {
                        let target = if outcome.kind == RunOutcomeKind::Succeeded {
                            "in_review"
                        } else {
                            "blocked"
                        };
                        repo::leave_in_progress(conn, tenant, &finished.issue_id, target, &now)
                            .await?
                    };

                    if !transitioned {
                        insert_comment(
                            conn,
                            tenant,
                            &finished.issue_id,
                            "运行已结束，但任务状态已被修改或归档，未覆盖当前状态。",
                            &now,
                        )
                        .await?;
                    }

                    let agent_name = agent_repo::get_in(conn, tenant, &finished.agent_id)
                        .await?
                        .map(|agent| agent.name)
                        .unwrap_or_else(|| "智能体".to_owned());
                    let body = build_run_comment(&finished, &outcome, transitioned);
                    let metadata = run_comment_metadata(&finished, &outcome).to_string();
                    repo::insert_agent_comment(
                        conn,
                        tenant,
                        &Uuid::now_v7().to_string(),
                        &finished.issue_id,
                        &agent_name,
                        &body,
                        Some(&metadata),
                        &now,
                    )
                    .await?;

                    Ok(Some(repo::row_to_run(finished)))
                })
            })
            .await?;

        if let Some(run) = &finished {
            self.publish_run(tenant, run);
            self.publish_issue(tenant, &run.issue_id).await;
        }

        Ok(finished)
    }

    /// Fails a queued run that cannot start at all.
    async fn fail_queued(
        &self,
        tenant: TenantId,
        row: &RunRow,
        code: &'static str,
        message: &'static str,
    ) -> Result<(), AppError> {
        let run_id = row.id.clone();
        let issue_id = row.issue_id.clone();
        let published_run_id = run_id.clone();
        self.with_write_tx(|tx| {
            Box::pin(async move {
                let conn = &mut **tx;
                let now = now_rfc3339()?;
                if repo::fail_queued(conn, tenant, &run_id, code, message, &now)
                    .await?
                    .is_some()
                {
                    insert_comment(conn, tenant, &issue_id, message, &now).await?;
                }
                Ok(())
            })
        })
        .await?;

        self.publish_run_by_id(tenant, &published_run_id).await;
        Ok(())
    }

    /// Cancels a running row whose task is gone (for example, a row written by
    /// a previous process before recovery ran).
    async fn finalize_cancel_orphan(
        &self,
        tenant: TenantId,
        run_id: &str,
    ) -> Result<Option<Run>, AppError> {
        self.finalize(tenant, run_id, RunOutcome::cancelled()).await
    }

    /// Turns every `running` row into `failed(interrupted)` and blocks its
    /// issue when the issue is still `in_progress` and not archived.
    async fn reconcile_running(&self) -> Result<(), AppError> {
        let running = repo::list_running(&self.pool).await?;

        for row in running {
            let tenant = parse_tenant(&row.tenant_id)?;
            let run_id = row.id.clone();
            self.with_write_tx(|tx| {
                Box::pin(async move {
                    let conn = &mut **tx;
                    let now = now_rfc3339()?;
                    let Some(finished) = repo::finish(
                        conn,
                        tenant,
                        &run_id,
                        &FinishRun {
                            status: "failed",
                            exit_code: None,
                            error_code: Some("interrupted"),
                            error_message: Some("application exited while the run was active"),
                            cost_usd: None,
                            session_id: None,
                            worktree_path: None,
                            branch: None,
                            now: &now,
                        },
                    )
                    .await?
                    else {
                        return Ok(());
                    };

                    let transitioned =
                        repo::leave_in_progress(conn, tenant, &finished.issue_id, "blocked", &now)
                            .await?;
                    if !transitioned {
                        insert_comment(
                            conn,
                            tenant,
                            &finished.issue_id,
                            "上次运行被中断；任务状态已被修改或归档，未覆盖当前状态。",
                            &now,
                        )
                        .await?;
                    }
                    Ok(())
                })
            })
            .await?;
        }

        Ok(())
    }

    async fn signal_cancel(&self, run_id: &str) -> bool {
        let sender = self.cancellations.lock().await.get(run_id).cloned();
        match sender {
            Some(sender) => {
                let _ = sender.send(true);
                self.executor.cancel(run_id).await;
                true
            }
            None => false,
        }
    }

    /// Publishes a run snapshot to SSE subscribers.
    fn publish_run(&self, tenant: TenantId, run: &Run) {
        self.events
            .publish(tenant, "run.updated", json!({ "run": run }));
    }

    /// Loads and publishes one run by id, when it still exists.
    async fn publish_run_by_id(&self, tenant: TenantId, run_id: &str) {
        if let Ok(Some(row)) = repo::get(&self.pool, tenant, run_id).await {
            self.publish_run(tenant, &repo::row_to_run(row));
        }
    }

    /// Publishes the current full issue state to SSE subscribers.
    async fn publish_issue(&self, tenant: TenantId, issue_id: &str) {
        let Ok(Some(row)) = issue_repo::get(&self.pool, tenant, issue_id).await else {
            return;
        };
        let Ok(mut conn) = self.pool.acquire().await else {
            return;
        };
        match issue_service::hydrate_issues(&mut conn, tenant, vec![row]).await {
            Ok(mut issues) => {
                if let Some(issue) = issues.pop() {
                    self.events
                        .publish(tenant, "issue.updated", json!({ "issue": issue }));
                }
            }
            Err(error) => {
                tracing::warn!(%error, issue_id, "failed to load issue for SSE");
            }
        }
    }

    async fn agent_semaphore(
        &self,
        tenant: TenantId,
        agent_id: &str,
        concurrency: i64,
    ) -> Arc<Semaphore> {
        let key = format!("{tenant}:{agent_id}");
        let limit = concurrency.clamp(1, MAX_CONCURRENCY);
        let mut semaphores = self.semaphores.lock().await;
        let entry = semaphores.entry(key).or_insert_with(|| AgentSemaphore {
            semaphore: Arc::new(Semaphore::new(limit as usize)),
            limit,
        });

        // Configuration can raise the limit while the process is running. A
        // lower limit takes effect as in-flight runs finish; permits are never
        // revoked mid-run.
        if limit > entry.limit {
            entry.semaphore.add_permits((limit - entry.limit) as usize);
            entry.limit = limit;
        }

        Arc::clone(&entry.semaphore)
    }

    async fn with_write_tx<T, F>(&self, operation: F) -> Result<T, AppError>
    where
        F: for<'a> FnOnce(&'a mut SqliteTransaction<'static>) -> WriteTransactionFuture<'a, T>,
    {
        let _guard = self.write_lock.lock().await;
        crate::platform::db::with_write_tx(&self.pool, operation).await
    }

    /// Test-only snapshot of scheduler bookkeeping, used to diagnose why a
    /// queued run did not start.
    #[cfg(test)]
    pub async fn debug_state(&self) -> String {
        let claimed = self
            .claimed
            .lock()
            .await
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        let semaphores = self
            .semaphores
            .lock()
            .await
            .iter()
            .map(|(key, entry)| {
                format!(
                    "{key}: avail={} limit={}",
                    entry.semaphore.available_permits(),
                    entry.limit
                )
            })
            .collect::<Vec<_>>();
        format!("claimed={claimed:?} semaphores={semaphores:?}")
    }
}

/// Removes the in-memory claim and cancellation slot when a runner ends,
/// including when it panics.
struct RunnerGuard {
    service: Arc<RunService>,
    run_id: String,
}

impl RunnerGuard {
    fn new(service: Arc<RunService>, run_id: String) -> Self {
        Self { service, run_id }
    }
}

impl Drop for RunnerGuard {
    fn drop(&mut self) {
        let service = Arc::clone(&self.service);
        let run_id = self.run_id.clone();
        if let Ok(handle) = Handle::try_current() {
            handle.spawn(async move {
                service.claimed.lock().await.remove(&run_id);
                service.cancellations.lock().await.remove(&run_id);
                service.wake.notify_one();
            });
        }
    }
}

/// Waits until the cancellation sender flips to `true`.
async fn wait_for_cancel(mut receiver: watch::Receiver<bool>) {
    loop {
        if *receiver.borrow() {
            return;
        }
        if receiver.changed().await.is_err() {
            // Sender gone: the runner is already finishing. Return so the
            // select arm can cancel the execution future.
            return;
        }
    }
}

fn build_prompt(issue: &RunIssue) -> String {
    let description = issue.description.trim();
    if description.is_empty() {
        issue.title.clone()
    } else {
        format!("{}\n\n{}", issue.title, description)
    }
}

/// Reads a just-created run and fills its per-agent queue position.
async fn load_created_run(
    conn: &mut sqlx_sqlite::SqliteConnection,
    tenant: TenantId,
    id: &str,
) -> Result<Run, AppError> {
    let row = repo::get_in(conn, tenant, id)
        .await?
        .ok_or_else(|| AppError::Unexpected(anyhow::anyhow!("created run is missing")))?;
    let mut run = repo::row_to_run(row);
    run.queue_position = Some(
        repo::queued_ahead_in(conn, tenant, &run.agent_id, &run.created_at, &run.id).await? + 1,
    );
    Ok(run)
}

fn validate_agent_id(raw: Option<String>) -> Result<String, AppError> {
    let value = raw.unwrap_or_default();
    let trimmed = value.trim();
    if trimmed.is_empty() {
        let mut fields = BTreeMap::new();
        fields.insert("agent_id".to_owned(), "required".to_owned());
        return Err(AppError::Validation { fields });
    }
    Ok(trimmed.to_owned())
}

/// Longest follow-up message accepted, in characters.
const FOLLOW_UP_MESSAGE_MAX_CHARS: usize = 20_000;

fn validate_follow_up_message(raw: Option<String>) -> Result<String, AppError> {
    let value = raw.unwrap_or_default();
    let trimmed = value.trim();
    if trimmed.is_empty() {
        let mut fields = BTreeMap::new();
        fields.insert("message".to_owned(), "required".to_owned());
        return Err(AppError::Validation { fields });
    }
    if trimmed.chars().count() > FOLLOW_UP_MESSAGE_MAX_CHARS {
        let mut fields = BTreeMap::new();
        fields.insert("message".to_owned(), "too_long".to_owned());
        return Err(AppError::Validation { fields });
    }
    Ok(trimmed.to_owned())
}

fn unique_statuses(raw: Vec<String>) -> Result<Vec<String>, AppError> {
    let mut statuses = Vec::new();
    for status in raw {
        if !is_run_status(&status) {
            let mut fields = BTreeMap::new();
            fields.insert("status".to_owned(), "unknown".to_owned());
            return Err(AppError::Validation { fields });
        }
        if !statuses.contains(&status) {
            statuses.push(status);
        }
    }
    Ok(statuses)
}

fn parse_tenant(raw: &str) -> Result<TenantId, AppError> {
    raw.parse::<TenantId>()
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .is_some_and(sqlx::error::DatabaseError::is_unique_violation)
}

fn now_rfc3339() -> Result<String, AppError> {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))
}

/// Inserts a system comment about a run into the issue timeline.
async fn insert_comment(
    conn: &mut sqlx_sqlite::SqliteConnection,
    tenant: TenantId,
    issue_id: &str,
    body: &str,
    now: &str,
) -> Result<(), AppError> {
    repo::insert_comment(
        conn,
        tenant,
        &Uuid::now_v7().to_string(),
        issue_id,
        SYSTEM_AUTHOR,
        body,
        now,
    )
    .await?;
    Ok(())
}

/// Builds the agent comment written when a run reaches a terminal status.
fn build_run_comment(run: &RunRow, outcome: &RunOutcome, transitioned: bool) -> String {
    let mut lines = Vec::new();

    match outcome.kind {
        RunOutcomeKind::Succeeded => {
            lines.push("运行成功。".to_owned());
            if let Some(branch) = run.branch.as_deref() {
                lines.push(format!("- 分支：{branch}"));
            }
            if let Some(artifacts) = outcome.artifacts.as_ref() {
                match (artifacts.commit.as_deref(), artifacts.patch_path.as_deref()) {
                    (Some(commit), _) => lines.push(format!("- 改动：已提交 `{commit}`")),
                    (None, Some(patch)) => {
                        lines.push(format!("- 改动：补丁已保存到 `{patch}`"));
                    }
                    (None, None) => lines.push("- 改动：无".to_owned()),
                }
                if !artifacts.changed_files.is_empty() {
                    lines.push(format!(
                        "- 变更文件：{}",
                        summarize_files(&artifacts.changed_files)
                    ));
                }
            }
            if let Some(cost) = run.cost_usd {
                lines.push(format!("- 费用：${cost:.4}"));
            }
        }
        RunOutcomeKind::Failed | RunOutcomeKind::TimedOut => {
            lines.push(format!(
                "运行失败（{}）。",
                run.error_code.as_deref().unwrap_or("exit_nonzero")
            ));
            if let Some(message) = run
                .error_message
                .as_deref()
                .map(str::trim)
                .filter(|message| !message.is_empty())
            {
                lines.push(message.to_owned());
            }
            if !outcome.stderr_tail.is_empty() {
                lines.push(format!(
                    "- stderr 尾部（{} 行）：",
                    outcome.stderr_tail.len()
                ));
                lines.extend(outcome.stderr_tail.iter().cloned());
            }
            if let Some(branch) = run.branch.as_deref() {
                lines.push(format!("- 分支：{branch}"));
            }
            if let Some(worktree) = run.worktree_path.as_deref() {
                lines.push(format!("- worktree：{worktree}"));
            }
        }
        RunOutcomeKind::Cancelled => {
            lines.push("运行已取消。".to_owned());
            if let Some(branch) = run.branch.as_deref() {
                lines.push(format!("- 分支：{branch}"));
            }
        }
    }

    if !transitioned {
        lines.push("任务状态已被修改或归档，未覆盖当前状态。".to_owned());
    }

    truncate_comment(&lines.join("\n"))
}

fn run_comment_metadata(run: &RunRow, outcome: &RunOutcome) -> serde_json::Value {
    let artifacts = outcome.artifacts.as_ref();
    json!({
        "run_id": run.id.clone(),
        "status": run.status.clone(),
        "error_code": run.error_code.clone(),
        "branch": run.branch.clone(),
        "worktree_path": run.worktree_path.clone(),
        "cost_usd": run.cost_usd,
        "commit": artifacts.and_then(|artifacts| artifacts.commit.clone()),
        "patch_path": artifacts.and_then(|artifacts| artifacts.patch_path.clone()),
        "changed_files": artifacts
            .map(|artifacts| {
                artifacts
                    .changed_files
                    .iter()
                    .take(200)
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
    })
}

fn summarize_files(files: &[String]) -> String {
    const MAX_FILES: usize = 20;
    let mut summary = files
        .iter()
        .take(MAX_FILES)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if files.len() > MAX_FILES {
        summary.push_str(&format!(" 等 {} 个", files.len()));
    }
    summary
}

fn truncate_comment(body: &str) -> String {
    const MAX_CHARS: usize = 20_000;
    if body.chars().count() <= MAX_CHARS {
        return body.to_owned();
    }
    let mut truncated: String = body.chars().take(MAX_CHARS - 1).collect();
    truncated.push('…');
    truncated
}
