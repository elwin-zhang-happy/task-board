//! The Claude Code CLI runtime.
//!
//! Each run gets an isolated worktree, a curated environment, and a process
//! group that can be terminated together with any grandchildren. stdout is
//! parsed as stream-json and handed to a [`RunEventSink`]; stderr is kept as a
//! 200-line ring for failure messages. Before a successful run's worktree may
//! be removed, its changes are committed or exported as a verified patch.

use std::{
    collections::VecDeque,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStderr, ChildStdout, Command},
    sync::watch,
};
use uuid::Uuid;

use crate::{
    modules::runs::{
        events::{RunEvent, RunEventSink},
        executor::{RunArtifacts, RunContext, RunExecutor, RunFuture, RunOutcome, RunOutcomeKind},
        redact,
        worktree::{
            CleanupPolicy, GcReport, PersistedChanges, Worktree, WorktreeManager, commit_message,
            create_private_dir, open_private_file, write_private_file,
        },
    },
    platform::tenant::TenantId,
};

/// Prompts larger than this travel over stdin instead of argv.
const PROMPT_STDIN_THRESHOLD: usize = 32 * 1024;

/// Longest wait for the CLI to exit after SIGTERM before SIGKILL.
const DEFAULT_KILL_GRACE: Duration = Duration::from_secs(4);

/// Lines of stderr retained for the failure message.
const STDERR_RING_LINES: usize = 200;

/// Longest single stderr line kept in memory.
const STDERR_LINE_LIMIT: usize = 8 * 1024;

/// Longest failure message stored on the run.
const ERROR_MESSAGE_LIMIT: usize = 4_000;

/// Bounded wait for output readers after the child exits.
const READER_JOIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Executes runs with the local `claude` CLI.
#[derive(Clone)]
pub struct ClaudeRuntime {
    worktrees: WorktreeManager,
    policy: CleanupPolicy,
    sink: Arc<dyn RunEventSink>,
    kill_grace: Duration,
}

impl std::fmt::Debug for ClaudeRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ClaudeRuntime")
            .field("worktrees", &self.worktrees)
            .field("policy", &self.policy)
            .field("kill_grace", &self.kill_grace)
            .finish_non_exhaustive()
    }
}

impl ClaudeRuntime {
    /// Builds a runtime rooted at the application data directory.
    pub fn new(
        worktrees: WorktreeManager,
        policy: CleanupPolicy,
        sink: Arc<dyn RunEventSink>,
    ) -> Self {
        Self {
            worktrees,
            policy,
            sink,
            kill_grace: DEFAULT_KILL_GRACE,
        }
    }

    /// Returns the worktree manager used by this runtime.
    pub fn worktrees(&self) -> &WorktreeManager {
        &self.worktrees
    }

    /// Collects worktrees that outlived the configured retention.
    pub async fn gc_worktrees(&self) -> Option<GcReport> {
        let days = self.policy.gc_age()?;
        let age = Duration::from_secs(u64::from(days).saturating_mul(86_400));
        Some(self.worktrees.gc(age).await)
    }

    #[cfg(all(test, unix))]
    fn with_kill_grace(mut self, grace: Duration) -> Self {
        self.kill_grace = grace;
        self
    }

    async fn run(&self, context: RunContext) -> RunOutcome {
        if *context.cancel.borrow() {
            return RunOutcome::cancelled();
        }

        let tenant = context.tenant_id;
        let worktree = match self.provision_worktree(&context).await {
            Ok(worktree) => worktree,
            Err((code, message)) => return RunOutcome::failed(code, message),
        };

        if *context.cancel.borrow() {
            return cancelled_with(&worktree, None, None, None);
        }

        let log = self.open_run_log(&context);
        let mode = match validate_permission_mode(&context.permission_mode) {
            Ok(mode) => mode,
            Err(message) => return RunOutcome::failed("spawn_failed", message),
        };
        let prompt = self.prompt_for(&context, &worktree);
        let delivery = PromptDelivery::for_len(prompt.len());
        let new_session_id = Uuid::now_v7().to_string();
        let session = match context.resume.as_ref() {
            Some(resume) => SessionMode::Resume(&resume.session_id),
            None => SessionMode::New(&new_session_id),
        };

        let mut command = self.command(&context, &worktree, mode, session, &prompt, delivery);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                tracing::warn!(run_id = %context.run_id, %error, "failed to start claude");
                return RunOutcome::failed(
                    "spawn_failed",
                    format!("failed to start claude: {error}"),
                );
            }
        };
        let guard = ProcessGroup::new(child.id());

        if delivery == PromptDelivery::Stdin
            && let Some(mut stdin) = child.stdin.take()
        {
            if let Err(error) = stdin.write_all(prompt.as_bytes()).await {
                tracing::warn!(run_id = %context.run_id, %error, "failed to write prompt to stdin");
            }
            let _ = stdin.shutdown().await;
        }

        let child_run = self.supervise_child(&context, child, guard, log).await;
        let exit_code = child_run.exit_code();
        let reported_session = child_run.stdout.session_id.clone();
        let session_id = match session {
            SessionMode::New(fallback) => reported_session
                .clone()
                .unwrap_or_else(|| fallback.to_owned()),
            // A resumed run must keep its parent's id even if the CLI did not
            // report one.
            SessionMode::Resume(expected) => expected.to_owned(),
        };

        if child_run.cancelled {
            self.write_metadata(
                &context,
                &worktree,
                RunMetadata {
                    exit_code,
                    cancelled: true,
                    error_code: Some("cancelled"),
                    session_id: &session_id,
                    cost_usd: child_run.stdout.cost_usd,
                    events: child_run.stdout.events,
                    ..RunMetadata::default()
                },
            )
            .await;
            return cancelled_with(
                &worktree,
                exit_code,
                child_run.stdout.cost_usd,
                Some(session_id),
            );
        }

        if let SessionMode::Resume(expected) = session
            && let Some(reported) = reported_session.as_deref()
            && reported != expected
        {
            let message = format!(
                "claude resumed session {reported} instead of {expected}; the session chain is broken"
            );
            self.write_metadata(
                &context,
                &worktree,
                RunMetadata {
                    exit_code,
                    error_code: Some("resume_mismatch"),
                    session_id: expected,
                    cost_usd: child_run.stdout.cost_usd,
                    events: child_run.stdout.events,
                    ..RunMetadata::default()
                },
            )
            .await;
            return RunOutcome {
                kind: RunOutcomeKind::Failed,
                exit_code,
                error_code: Some("resume_mismatch".to_owned()),
                error_message: Some(message),
                stderr_tail: child_run.stderr.tail.clone(),
                cost_usd: child_run.stdout.cost_usd,
                // Never write the unexpected id back to the run: the next
                // follow-up would silently continue the wrong session.
                session_id: None,
                worktree_path: Some(worktree.path.to_string_lossy().into_owned()),
                branch: Some(worktree.branch.clone()),
                artifacts: None,
            };
        }

        if let Some((code, message)) = classify_outcome(&child_run) {
            self.write_metadata(
                &context,
                &worktree,
                RunMetadata {
                    exit_code,
                    error_code: Some(code),
                    session_id: &session_id,
                    cost_usd: child_run.stdout.cost_usd,
                    events: child_run.stdout.events,
                    ..RunMetadata::default()
                },
            )
            .await;
            return RunOutcome {
                kind: RunOutcomeKind::Failed,
                exit_code,
                error_code: Some(code.to_owned()),
                error_message: Some(message),
                stderr_tail: child_run.stderr.tail.clone(),
                cost_usd: child_run.stdout.cost_usd,
                session_id: Some(session_id),
                worktree_path: Some(worktree.path.to_string_lossy().into_owned()),
                branch: Some(worktree.branch.clone()),
                artifacts: None,
            };
        }

        let message = commit_message(context.issue_number, &context.issue_title);
        let changes = self
            .worktrees
            .persist(&worktree, tenant, &context.run_id, &message)
            .await;
        self.write_metadata(
            &context,
            &worktree,
            RunMetadata {
                exit_code,
                changes: Some(&changes),
                error_code: (!changes.persisted).then_some("persist_failed"),
                session_id: &session_id,
                cost_usd: child_run.stdout.cost_usd,
                events: child_run.stdout.events,
                ..RunMetadata::default()
            },
        )
        .await;

        if !changes.persisted {
            return RunOutcome {
                kind: RunOutcomeKind::Failed,
                exit_code,
                error_code: Some("persist_failed".to_owned()),
                error_message: Some(format!(
                    "changes were not persisted, so the worktree was kept: {}",
                    changes.detail
                )),
                stderr_tail: Vec::new(),
                cost_usd: child_run.stdout.cost_usd,
                session_id: Some(session_id),
                worktree_path: Some(worktree.path.to_string_lossy().into_owned()),
                branch: Some(worktree.branch.clone()),
                artifacts: Some(artifacts_from(&changes)),
            };
        }

        if self.policy.deletes_on_success()
            && let Err(error) = self.worktrees.remove(&worktree).await
        {
            tracing::warn!(
                run_id = %context.run_id,
                %error,
                "failed to remove worktree after a successful run"
            );
        }

        RunOutcome {
            kind: RunOutcomeKind::Succeeded,
            exit_code: exit_code.or(Some(0)),
            error_code: None,
            error_message: None,
            stderr_tail: Vec::new(),
            cost_usd: child_run.stdout.cost_usd,
            session_id: Some(session_id),
            worktree_path: Some(worktree.path.to_string_lossy().into_owned()),
            branch: Some(worktree.branch.clone()),
            artifacts: Some(artifacts_from(&changes)),
        }
    }

    /// Creates the run's worktree, or restores the one a follow-up resumes.
    async fn provision_worktree(
        &self,
        context: &RunContext,
    ) -> Result<Worktree, (&'static str, String)> {
        let repo = PathBuf::from(&context.repo_path);
        let tenant = context.tenant_id;

        if let Some(resume) = context.resume.as_ref() {
            let path = PathBuf::from(&resume.worktree_path);
            return match self
                .worktrees
                .restore(&repo, tenant, &path, &resume.branch)
                .await
            {
                Ok(worktree) => Ok(worktree),
                Err(error) => {
                    tracing::warn!(
                        run_id = %context.run_id,
                        %error,
                        "failed to restore the session worktree"
                    );
                    Err(("resume_unavailable", error.to_string()))
                }
            };
        }

        match self
            .worktrees
            .create(&repo, tenant, &context.run_id, context.issue_number)
            .await
        {
            Ok(worktree) => Ok(worktree),
            Err(error) => {
                tracing::warn!(run_id = %context.run_id, %error, "failed to prepare a worktree");
                Err(("worktree_failed", error.to_string()))
            }
        }
    }

    /// Opens the run's output log; losing it degrades diagnostics, not the run.
    fn open_run_log(&self, context: &RunContext) -> Option<Arc<RunLog>> {
        match RunLog::create(self.worktrees.runs_dir(context.tenant_id, &context.run_id)) {
            Ok(log) => Some(Arc::new(log)),
            Err(error) => {
                tracing::warn!(run_id = %context.run_id, %error, "failed to create run log files");
                None
            }
        }
    }

    /// Picks the prompt variant this run sends.
    fn prompt_for(&self, context: &RunContext, worktree: &Worktree) -> String {
        if context.resume.is_some() {
            build_follow_up_prompt(context, &worktree.path)
        } else {
            build_prompt(context, &worktree.path)
        }
    }

    /// Waits for a child that is already running, racing its exit against
    /// cancellation, and collects both output streams.
    async fn supervise_child(
        &self,
        context: &RunContext,
        mut child: Child,
        mut guard: ProcessGroup,
        log: Option<Arc<RunLog>>,
    ) -> ChildRun {
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let stdout_task = tokio::spawn(read_stdout(
            stdout,
            Arc::clone(&self.sink),
            log.clone(),
            context.tenant_id,
            context.run_id.clone(),
        ));
        let stderr_task = tokio::spawn(read_stderr(
            stderr,
            Arc::clone(&self.sink),
            log,
            context.tenant_id,
            context.run_id.clone(),
        ));

        let mut cancel = context.cancel.clone();
        let mut cancelled = false;
        let mut status = None;
        tokio::select! {
            result = child.wait() => status = Some(result),
            () = cancellation_requested(&mut cancel) => cancelled = true,
        }

        if status.is_none() {
            status = Some(self.kill_and_wait(&mut child, &mut guard).await);
        }
        guard.disarm();

        ChildRun {
            status,
            cancelled,
            stdout: join_reader(stdout_task).await.unwrap_or_default(),
            stderr: join_reader(stderr_task).await.unwrap_or_default(),
        }
    }

    fn command(
        &self,
        context: &RunContext,
        worktree: &Worktree,
        mode: &str,
        session: SessionMode<'_>,
        prompt: &str,
        delivery: PromptDelivery,
    ) -> Command {
        let mut command = Command::new(&context.cli_path);
        command
            .arg("-p")
            .arg("--output-format")
            .arg("stream-json")
            .arg("--verbose")
            .arg("--permission-mode")
            .arg(mode);
        match session {
            SessionMode::New(id) => {
                command.arg("--session-id").arg(id);
            }
            SessionMode::Resume(id) => {
                command.arg("--resume").arg(id);
            }
        }
        command
            .current_dir(&worktree.path)
            .env("PWD", &worktree.path)
            .stdin(match delivery {
                PromptDelivery::Arg => Stdio::null(),
                PromptDelivery::Stdin => Stdio::piped(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if let Some(model) = context
            .model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty())
        {
            command.arg("--model").arg(model);
        }
        if let Some(turns) = context.max_turns.filter(|turns| *turns > 0) {
            command.arg("--max-turns").arg(turns.to_string());
        }
        if let Some(budget) = context.max_budget_usd.filter(|budget| *budget > 0.0) {
            command.arg("--max-budget-usd").arg(budget.to_string());
        }
        if delivery == PromptDelivery::Arg {
            command.arg(prompt);
        }

        apply_env_allowlist(&mut command);
        #[cfg(unix)]
        {
            command.process_group(0);
        }

        command
    }

    async fn kill_and_wait(
        &self,
        child: &mut Child,
        guard: &mut ProcessGroup,
    ) -> std::io::Result<std::process::ExitStatus> {
        guard.signal_terminate();
        match tokio::time::timeout(self.kill_grace, child.wait()).await {
            Ok(result) => {
                // The direct child may have exited while a grandchild ignored
                // SIGTERM; clear the rest of the group before returning.
                guard.signal_kill();
                result
            }
            Err(_) => {
                guard.signal_kill();
                match tokio::time::timeout(Duration::from_secs(2), child.wait()).await {
                    Ok(result) => result,
                    Err(_) => Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "claude did not exit after SIGKILL",
                    )),
                }
            }
        }
    }

    async fn write_metadata(
        &self,
        context: &RunContext,
        worktree: &Worktree,
        metadata: RunMetadata<'_>,
    ) {
        let dir = self.worktrees.runs_dir(context.tenant_id, &context.run_id);
        if let Err(error) = create_private_dir(&dir) {
            tracing::warn!(run_id = %context.run_id, %error, "failed to create the run directory");
            return;
        }

        let finished_at = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .ok();
        let value = json!({
            "run_id": context.run_id,
            "tenant_id": context.tenant_id.to_string(),
            "repo": worktree.repo.display().to_string(),
            "worktree": worktree.path.display().to_string(),
            "branch": worktree.branch,
            "base_head": worktree.base_head,
            "exit_code": metadata.exit_code,
            "cancelled": metadata.cancelled,
            "error_code": metadata.error_code,
            "session_id": metadata.session_id,
            "cost_usd": metadata.cost_usd,
            "events": metadata.events,
            "changes": metadata.changes,
            "finished_at": finished_at,
        });
        let bytes = serde_json::to_vec_pretty(&value).unwrap_or_default();
        if let Err(error) = write_private_file(&dir.join("run.json"), &bytes).await {
            tracing::warn!(run_id = %context.run_id, %error, "failed to write run metadata");
        }
    }
}

impl RunExecutor for ClaudeRuntime {
    fn execute(&self, context: RunContext) -> RunFuture {
        let runtime = self.clone();
        Box::pin(async move { runtime.run(context).await })
    }
}

/// Where the prompt travels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PromptDelivery {
    /// As the positional `-p` argument.
    Arg,
    /// Through stdin, for prompts past the argv size limit.
    Stdin,
}

impl PromptDelivery {
    fn for_len(len: usize) -> Self {
        if len > PROMPT_STDIN_THRESHOLD {
            Self::Stdin
        } else {
            Self::Arg
        }
    }
}

/// Which session the CLI is asked to use.
///
/// `--resume` and `--session-id` are mutually exclusive: a resumed run must
/// never be handed a new id, or the conversation silently forks.
#[derive(Clone, Copy, Debug)]
enum SessionMode<'a> {
    /// Start a new session with the generated id.
    New(&'a str),
    /// Continue the parent run's existing session.
    Resume(&'a str),
}

/// Builds the task prompt handed to the CLI.
fn build_prompt(context: &RunContext, worktree: &Path) -> String {
    format!(
        "你正在为任务看板执行任务 TASK-{}：{}\n\n\
         工作目录是一个独立的 git worktree：{}\n\n\
         # 任务\n{}\n\n\
         # 规则\n\
         - 只修改当前工作目录（worktree）内的文件，不要修改主工作区或其他目录。\n\
         - 不要执行 git push、不要切换分支、不要 rebase、不要修改远端。\n\
         - 运行器会在结束后保存你的改动，请不要自行 commit。\n\
         - 结束时用简短段落总结：改了什么、如何验证、还有什么未完成。\n",
        context.issue_number,
        context.issue_title,
        worktree.display(),
        context.prompt.trim()
    )
}

/// Builds a prompt that only carries the follow-up message, not the task again.
///
/// The resumed session already holds the original issue snapshot; repeating it
/// would spend context and invite the model to redo finished work.
fn build_follow_up_prompt(context: &RunContext, worktree: &Path) -> String {
    format!(
        "你正在为任务看板继续任务 TASK-{}：{}\n\n\
         工作目录沿用上一轮的 git worktree：{}\n\n\
         # 同一会话的跟进消息\n{}\n\n\
         # 规则\n\
         - 延续上一轮的上下文，只处理这条跟进消息。\n\
         - 只修改当前工作目录（worktree）内的文件，不要修改主工作区或其他目录。\n\
         - 不要执行 git push、不要切换分支、不要 rebase、不要修改远端。\n\
         - 运行器会在结束后保存你的改动，请不要自行 commit。\n\
         - 结束时用简短段落总结：改了什么、如何验证、还有什么未完成。\n",
        context.issue_number,
        context.issue_title,
        worktree.display(),
        context.prompt.trim()
    )
}

fn validate_permission_mode(mode: &str) -> Result<&str, String> {
    match mode {
        "plan" | "acceptEdits" | "dontAsk" => Ok(mode),
        other => Err(format!("unsupported permission mode: {other}")),
    }
}

fn cancelled_with(
    worktree: &Worktree,
    exit_code: Option<i64>,
    cost_usd: Option<f64>,
    session_id: Option<String>,
) -> RunOutcome {
    RunOutcome {
        kind: RunOutcomeKind::Cancelled,
        exit_code,
        error_code: Some("cancelled".to_owned()),
        error_message: Some("run was cancelled".to_owned()),
        stderr_tail: Vec::new(),
        cost_usd,
        session_id,
        worktree_path: Some(worktree.path.to_string_lossy().into_owned()),
        branch: Some(worktree.branch.clone()),
        artifacts: None,
    }
}

/// The run state written to `run.json`, gathered from the exit path.
#[derive(Default)]
struct RunMetadata<'a> {
    changes: Option<&'a PersistedChanges>,
    exit_code: Option<i64>,
    cancelled: bool,
    error_code: Option<&'a str>,
    session_id: &'a str,
    cost_usd: Option<f64>,
    events: usize,
}

fn artifacts_from(changes: &PersistedChanges) -> RunArtifacts {
    RunArtifacts {
        commit: changes.commit.clone(),
        patch_path: changes.patch_path.clone(),
        changed_files: changes.changed_files.clone(),
        detail: changes.detail.clone(),
    }
}

/// Removes every environment variable that is not explicitly allowed.
///
/// The CLI needs `ANTHROPIC_*` and `CLAUDE_*` for login and gateway settings,
/// so those prefixes pass through. `env_clear()` is deliberately avoided: a
/// curated list built from scratch drifts from the CLI's own configuration.
fn apply_env_allowlist(command: &mut Command) {
    for (key, _) in std::env::vars_os() {
        if !env_var_allowed(&key) {
            command.env_remove(&key);
        }
    }
}

fn env_var_allowed(key: &std::ffi::OsStr) -> bool {
    let Some(key) = key.to_str() else {
        return false;
    };
    let upper = key.to_ascii_uppercase();
    if upper.starts_with("CLAUDE_") || upper.starts_with("ANTHROPIC_") || upper.starts_with("LC_") {
        return true;
    }
    if matches!(key, "http_proxy" | "https_proxy" | "no_proxy" | "all_proxy") {
        return true;
    }
    const ALLOWED: [&str; 32] = [
        "PATH",
        "HOME",
        "LANG",
        "LANGUAGE",
        "TERM",
        "TMPDIR",
        "TMP",
        "TEMP",
        "TZ",
        "USER",
        "LOGNAME",
        "SHELL",
        "PWD",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "NODE_EXTRA_CA_CERTS",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "NO_PROXY",
        "ALL_PROXY",
        "TERM_PROGRAM",
    ];
    ALLOWED.contains(&upper.as_str())
}

/// Kills a whole process group, including grandchildren.
struct ProcessGroup {
    pid: Option<u32>,
    armed: bool,
}

impl ProcessGroup {
    fn new(pid: Option<u32>) -> Self {
        Self {
            pid,
            armed: pid.is_some(),
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }

    #[cfg(unix)]
    fn signal_terminate(&self) {
        self.signal(libc::SIGTERM);
    }

    #[cfg(unix)]
    fn signal_kill(&self) {
        self.signal(libc::SIGKILL);
    }

    #[cfg(unix)]
    fn signal(&self, signal: libc::c_int) {
        if let Some(pid) = self.pid {
            // SAFETY: `kill` is safe with a negative pid; an error only means
            // the group is already gone, which the caller does not care about.
            unsafe {
                libc::kill(-(pid as i32), signal);
            }
        }
    }

    #[cfg(not(unix))]
    fn signal_terminate(&self) {
        self.taskkill(false);
    }

    #[cfg(not(unix))]
    fn signal_kill(&self) {
        self.taskkill(true);
    }

    #[cfg(not(unix))]
    fn taskkill(&self, force: bool) {
        if let Some(pid) = self.pid {
            let mut command = std::process::Command::new("taskkill");
            command.args(["/PID", &pid.to_string(), "/T"]);
            if force {
                command.arg("/F");
            }
            let _ = command.status();
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if self.armed {
            self.signal_kill();
        }
    }
}

#[derive(Default)]
struct StdoutSummary {
    saw_result: bool,
    is_error: bool,
    result_message: Option<String>,
    cost_usd: Option<f64>,
    session_id: Option<String>,
    malformed: usize,
    events: usize,
}

#[derive(Default)]
struct StderrSummary {
    tail: Vec<String>,
    lines: usize,
}

/// What the child process produced, before the run is classified.
struct ChildRun {
    status: Option<std::io::Result<std::process::ExitStatus>>,
    cancelled: bool,
    stdout: StdoutSummary,
    stderr: StderrSummary,
}

impl ChildRun {
    fn exit_code(&self) -> Option<i64> {
        self.status
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .and_then(std::process::ExitStatus::code)
            .map(i64::from)
    }

    fn succeeded(&self) -> bool {
        self.status
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .is_some_and(std::process::ExitStatus::success)
    }
}

/// Picks the failure to report for a child that ran to completion.
fn classify_outcome(child: &ChildRun) -> Option<(&'static str, String)> {
    let stderr_text = child.stderr.tail.join("\n");
    if let Some(error) = child
        .status
        .as_ref()
        .and_then(|result| result.as_ref().err())
        .map(ToString::to_string)
    {
        return Some((
            "spawn_failed",
            format!("failed to wait for claude: {error}"),
        ));
    }
    if !child.succeeded() {
        return Some((
            classify_failure(child.stdout.result_message.as_deref(), &stderr_text),
            failure_message(
                child.stdout.result_message.as_deref(),
                &child.stderr.tail,
                "claude exited with a non-zero status",
            ),
        ));
    }
    if child.stdout.is_error {
        return Some((
            classify_failure(child.stdout.result_message.as_deref(), &stderr_text),
            failure_message(
                child.stdout.result_message.as_deref(),
                &child.stderr.tail,
                "claude reported an error",
            ),
        ));
    }
    if !child.stdout.saw_result {
        return Some((
            "parse_error",
            format!(
                "claude produced no result event{}",
                if child.stdout.malformed > 0 {
                    format!(" ({} malformed output lines)", child.stdout.malformed)
                } else {
                    String::new()
                }
            ),
        ));
    }
    None
}

async fn read_stdout(
    stdout: ChildStdout,
    sink: Arc<dyn RunEventSink>,
    log: Option<Arc<RunLog>>,
    tenant: TenantId,
    run_id: String,
) -> StdoutSummary {
    let mut summary = StdoutSummary::default();
    let mut lines = BufReader::new(stdout).lines();

    loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(%run_id, %error, "failed to read claude stdout");
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }

        let mut value: Value = match serde_json::from_str(&line) {
            Ok(value) => value,
            Err(_) => {
                summary.malformed += 1;
                let payload = json!({
                    "type": "raw",
                    "line": redact::redact_text_line(&line),
                });
                if let Some(log) = &log
                    && let Ok(serialized) = serde_json::to_string(&payload)
                {
                    log.write_stdout(&serialized);
                }
                sink.emit(
                    tenant,
                    &run_id,
                    RunEvent {
                        kind: "raw".to_owned(),
                        payload,
                    },
                );
                continue;
            }
        };
        redact::redact_value(&mut value);

        if let Some(id) = value.get("session_id").and_then(Value::as_str) {
            summary.session_id = Some(id.to_owned());
        }

        let kind = event_kind(&value);
        if kind == "result" {
            summary.saw_result = true;
            summary.is_error = value
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            summary.result_message = value
                .get("result")
                .and_then(Value::as_str)
                .or_else(|| value.get("error").and_then(Value::as_str))
                .map(str::to_owned);
            summary.cost_usd = value
                .get("total_cost_usd")
                .and_then(Value::as_f64)
                .or_else(|| value.get("cost_usd").and_then(Value::as_f64));
        }
        summary.events += 1;

        if let Some(log) = &log
            && let Ok(serialized) = serde_json::to_string(&value)
        {
            log.write_stdout(&serialized);
        }
        sink.emit(
            tenant,
            &run_id,
            RunEvent {
                kind: kind.to_owned(),
                payload: value,
            },
        );
    }

    summary
}

async fn read_stderr(
    stderr: ChildStderr,
    sink: Arc<dyn RunEventSink>,
    log: Option<Arc<RunLog>>,
    tenant: TenantId,
    run_id: String,
) -> StderrSummary {
    let mut ring: VecDeque<String> = VecDeque::with_capacity(STDERR_RING_LINES);
    let mut summary = StderrSummary::default();
    let mut lines = BufReader::new(stderr).lines();

    loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(%run_id, %error, "failed to read claude stderr");
                break;
            }
        };
        summary.lines += 1;
        let redacted = truncate_chars(&redact::redact_text_line(&line), STDERR_LINE_LIMIT);
        ring.push_back(redacted.clone());
        while ring.len() > STDERR_RING_LINES {
            ring.pop_front();
        }
        if let Some(log) = &log {
            log.write_stderr(&redacted);
        }
        sink.emit(
            tenant,
            &run_id,
            RunEvent {
                kind: "stderr".to_owned(),
                payload: json!({ "line": redacted }),
            },
        );
    }

    summary.tail = ring.into();
    summary
}

struct RunLog {
    stdout: Mutex<std::fs::File>,
    stderr: Mutex<std::fs::File>,
}

impl RunLog {
    fn create(dir: PathBuf) -> std::io::Result<Self> {
        create_private_dir(&dir)?;
        Ok(Self {
            stdout: Mutex::new(open_private_file(&dir.join("stdout.ndjson"))?),
            stderr: Mutex::new(open_private_file(&dir.join("stderr.log"))?),
        })
    }

    fn write_stdout(&self, line: &str) {
        if let Ok(mut file) = self.stdout.lock() {
            let _ = writeln!(file, "{line}");
            let _ = file.flush();
        }
    }

    fn write_stderr(&self, line: &str) {
        if let Ok(mut file) = self.stderr.lock() {
            let _ = writeln!(file, "{line}");
            let _ = file.flush();
        }
    }
}

fn event_kind(value: &Value) -> &str {
    match value.get("type").and_then(Value::as_str) {
        Some("system") => "init",
        Some("assistant") => "assistant",
        Some("user") => "tool_result",
        Some("stream_event") => "delta",
        Some("result") => "result",
        Some(other) => other,
        None => "unknown",
    }
}

fn classify_failure(result_message: Option<&str>, stderr: &str) -> &'static str {
    let haystack =
        format!("{} {}", result_message.unwrap_or_default(), stderr).to_ascii_lowercase();
    if haystack.contains("not logged in")
        || haystack.contains("authentication")
        || haystack.contains("unauthorized")
        || haystack.contains("invalid api key")
    {
        "not_authenticated"
    } else if haystack.contains("context window")
        || haystack.contains("context length")
        || haystack.contains("max tokens")
        || haystack.contains("context_exhausted")
    {
        "context_exhausted"
    } else {
        "exit_nonzero"
    }
}

fn failure_message(result_message: Option<&str>, stderr: &[String], fallback: &str) -> String {
    let mut parts = Vec::new();
    if let Some(message) = result_message
        .map(str::trim)
        .filter(|message| !message.is_empty())
    {
        parts.push(message.to_owned());
    }
    if !stderr.is_empty() {
        parts.push(format!("stderr:\n{}", stderr.join("\n")));
    }
    if parts.is_empty() {
        fallback.to_owned()
    } else {
        truncate_chars(&parts.join("\n\n"), ERROR_MESSAGE_LIMIT)
    }
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut truncated: String = text.chars().take(limit).collect();
    truncated.push('…');
    truncated
}

async fn cancellation_requested(receiver: &mut watch::Receiver<bool>) {
    loop {
        if *receiver.borrow() {
            return;
        }
        if receiver.changed().await.is_err() {
            // The scheduler dropped its sender only after finalizing the run,
            // so there is nothing left to cancel.
            std::future::pending::<()>().await;
        }
    }
}

async fn join_reader<T>(mut task: tokio::task::JoinHandle<T>) -> Option<T>
where
    T: Send + 'static,
{
    match tokio::time::timeout(READER_JOIN_TIMEOUT, &mut task).await {
        Ok(Ok(value)) => Some(value),
        Ok(Err(error)) => {
            tracing::warn!(%error, "run output reader failed");
            None
        }
        Err(_) => {
            task.abort();
            None
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{ffi::OsStr, fs, os::unix::fs::PermissionsExt, sync::Mutex};

    use tempfile::TempDir;

    use super::*;
    use crate::{
        modules::runs::executor::{ResumeTarget, RunContext},
        platform::tenant::LOCAL_TENANT_ID,
    };

    /// Fake CLI that records its cwd and arguments, then reports success.
    const SESSION_SCRIPT: &str = "#!/bin/sh\n\
        {\n\
          printf 'CALL\\n'\n\
          printf 'PWD=%s\\n' \"$PWD\"\n\
          printf 'ARGS=%s\\n' \"$*\"\n\
        } >> call.log\n\
        printf 'agent output\\n' > agent-output.txt\n\
        printf '%s\\n' '{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\",\"session_id\":\"sess-fixed\"}'\n";

    /// Fake CLI that reports a different session id than the resumed one.
    const MISMATCH_SCRIPT: &str = "#!/bin/sh\n\
        printf 'agent output\\n' > agent-output.txt\n\
        printf '%s\\n' '{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\",\"session_id\":\"sess-other\"}'\n";

    /// Fake CLI that keeps its stdin prompt for inspection.
    const STDIN_SCRIPT: &str = "#!/bin/sh\n\
        cat > prompt.txt\n\
        printf '%s\\n' '{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\",\"session_id\":\"sess-fixed\"}'\n";

    struct Fixture {
        _temp: TempDir,
        repo: PathBuf,
        cli: PathBuf,
        data: PathBuf,
    }

    impl Fixture {
        fn new(script: &str) -> Self {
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
            fs::write(&cli, script).expect("fake CLI should be written");
            let mut permissions = fs::metadata(&cli).expect("fake CLI").permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&cli, permissions).expect("fake CLI should be executable");

            Self {
                data: temp.path().join("data"),
                _temp: temp,
                repo,
                cli,
            }
        }

        fn runtime(&self, policy: CleanupPolicy) -> (ClaudeRuntime, Arc<RecordingSink>) {
            let sink = Arc::new(RecordingSink::default());
            let runtime =
                ClaudeRuntime::new(WorktreeManager::new(&self.data), policy, sink.clone())
                    .with_kill_grace(Duration::from_millis(300));
            (runtime, sink)
        }

        fn worktree_path(&self, run_id: &str) -> PathBuf {
            self.data
                .join("tenants")
                .join(LOCAL_TENANT_ID.to_string())
                .join("worktrees")
                .join(run_id)
        }

        fn context(&self, run_id: &str, prompt: &str, cancel: watch::Receiver<bool>) -> RunContext {
            RunContext {
                run_id: run_id.to_owned(),
                tenant_id: LOCAL_TENANT_ID,
                issue_id: "issue-1".to_owned(),
                issue_number: 42,
                issue_title: "实现登录".to_owned(),
                agent_id: "agent-1".to_owned(),
                prompt: prompt.to_owned(),
                repo_path: self.repo.to_string_lossy().into_owned(),
                cli_path: self.cli.to_string_lossy().into_owned(),
                permission_mode: "acceptEdits".to_owned(),
                model: None,
                max_turns: None,
                max_budget_usd: None,
                resume: None,
                cancel,
            }
        }
    }

    #[derive(Default)]
    struct RecordingSink {
        events: Mutex<Vec<(String, Value)>>,
    }

    impl RunEventSink for RecordingSink {
        fn emit(&self, _tenant: TenantId, _run_id: &str, event: RunEvent) {
            self.events
                .lock()
                .expect("event log should lock")
                .push((event.kind, event.payload));
        }
    }

    impl RecordingSink {
        fn kinds(&self) -> Vec<String> {
            self.events
                .lock()
                .expect("event log should lock")
                .iter()
                .map(|(kind, _)| kind.clone())
                .collect()
        }

        fn event_count(&self) -> usize {
            self.events.lock().expect("event log should lock").len()
        }
    }

    fn git(repo: &Path, args: &[&str]) -> std::process::Output {
        std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .expect("git should run")
    }

    fn git_ok(repo: &Path, args: &[&str]) -> String {
        let output = git(repo, args);
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn cancel_channel() -> (watch::Sender<bool>, watch::Receiver<bool>) {
        watch::channel(false)
    }

    async fn run_ok(runtime: &ClaudeRuntime, context: RunContext) -> RunOutcome {
        tokio::time::timeout(Duration::from_secs(20), runtime.execute(context))
            .await
            .expect("run should finish")
    }

    #[tokio::test]
    async fn success_commits_the_worktree_and_leaves_the_main_repo_clean() {
        let fixture = Fixture::new(
            "#!/bin/sh\n\
             printf '%s\\n' '{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"sess-42\"}'\n\
             printf '%s\\n' '{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"working\"}]}}'\n\
             printf 'agent output\\n' > agent-output.txt\n\
             printf '%s\\n' '{\"type\":\"result\",\"is_error\":false,\"result\":\"done\",\"total_cost_usd\":0.02}'\n",
        );
        let (runtime, sink) = fixture.runtime(CleanupPolicy::Never);
        let (_tx, rx) = cancel_channel();

        let outcome = run_ok(&runtime, fixture.context("run-success", "实现功能", rx)).await;

        assert_eq!(outcome.kind, RunOutcomeKind::Succeeded, "{outcome:?}");
        assert_eq!(outcome.exit_code, Some(0));
        assert_eq!(outcome.cost_usd, Some(0.02));
        assert_eq!(outcome.session_id.as_deref(), Some("sess-42"));
        let branch = outcome.branch.clone().expect("branch");
        assert_eq!(branch, "agent/TASK-42-runsucce");
        let worktree = PathBuf::from(outcome.worktree_path.clone().expect("worktree"));
        assert!(worktree.join("agent-output.txt").is_file());
        assert_eq!(git_ok(&worktree, &["status", "--porcelain"]), "");
        assert_eq!(git_ok(&fixture.repo, &["status", "--porcelain"]), "");
        assert!(git_ok(&worktree, &["log", "-1", "--pretty=%s"]).contains("TASK-42"));
        git_ok(
            &fixture.repo,
            &["rev-parse", "--verify", "refs/heads/agent/TASK-42-runsucce"],
        );

        let kinds = sink.kinds();
        assert!(kinds.contains(&"init".to_owned()));
        assert!(kinds.contains(&"assistant".to_owned()));
        assert!(kinds.contains(&"result".to_owned()));

        let runs_dir = fixture
            .data
            .join("tenants")
            .join(LOCAL_TENANT_ID.to_string())
            .join("runs/run-success");
        let metadata = fs::read_to_string(runs_dir.join("run.json")).expect("run metadata");
        let metadata: Value = serde_json::from_str(&metadata).expect("metadata should be JSON");
        assert!(metadata["changes"]["commit"].is_string());
        for file in ["stdout.ndjson", "stderr.log", "run.json"] {
            let mode = fs::metadata(runs_dir.join(file))
                .expect("run file")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "{file} should be owner-only");
        }
        let dir_mode = fs::metadata(&runs_dir)
            .expect("run directory")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
    }

    #[tokio::test]
    async fn failure_result_reports_stderr_and_keeps_the_worktree() {
        let fixture = Fixture::new(
            "#!/bin/sh\n\
             printf '%s\\n' '{\"type\":\"result\",\"is_error\":true,\"result\":\"boom\"}'\n\
             printf 'fatal: something broke\\n' >&2\n",
        );
        let (runtime, _sink) = fixture.runtime(CleanupPolicy::Never);
        let (_tx, rx) = cancel_channel();

        let outcome = run_ok(&runtime, fixture.context("run-failure", "实现功能", rx)).await;

        assert_eq!(outcome.kind, RunOutcomeKind::Failed);
        assert_eq!(outcome.error_code.as_deref(), Some("exit_nonzero"));
        let message = outcome.error_message.expect("message");
        assert!(message.contains("boom"), "{message}");
        assert!(message.contains("fatal: something broke"), "{message}");
        let worktree = PathBuf::from(outcome.worktree_path.expect("worktree"));
        assert!(
            worktree.exists(),
            "failed worktrees are kept for inspection"
        );
        assert_eq!(git_ok(&worktree, &["log", "-1", "--pretty=%s"]), "init");
    }

    #[tokio::test]
    async fn cancel_kills_the_child_and_grandchild() {
        let fixture = Fixture::new(
            "#!/bin/sh\n\
             trap '' TERM\n\
             echo $$ > child.pid\n\
             sleep 300 &\n\
             echo $! > grandchild.pid\n\
             wait\n",
        );
        let (runtime, _sink) = fixture.runtime(CleanupPolicy::Never);
        let (cancel_tx, cancel_rx) = cancel_channel();
        let context = fixture.context("run-cancel", "实现功能", cancel_rx);
        let runtime_for_task = runtime.clone();
        let task = tokio::spawn(async move { runtime_for_task.execute(context).await });

        let worktree = fixture.worktree_path("run-cancel");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if worktree.join("child.pid").is_file() && worktree.join("grandchild.pid").is_file() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let child_pid: i32 = fs::read_to_string(worktree.join("child.pid"))
            .expect("child pid file")
            .trim()
            .parse()
            .expect("child pid");
        let grandchild_pid: i32 = fs::read_to_string(worktree.join("grandchild.pid"))
            .expect("grandchild pid file")
            .trim()
            .parse()
            .expect("grandchild pid");

        cancel_tx.send(true).expect("cancel should be delivered");
        let outcome = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("cancellation should finish")
            .expect("run task should not panic");

        assert_eq!(outcome.kind, RunOutcomeKind::Cancelled);
        wait_until_dead(child_pid).await;
        wait_until_dead(grandchild_pid).await;
        assert!(worktree.exists());
        assert!(
            git_ok(
                &fixture.repo,
                &["branch", "--list", "agent/TASK-42-runcance"]
            )
            .contains("runcance")
        );
    }

    #[tokio::test]
    async fn oversized_output_is_drained_without_blocking() {
        let fixture = Fixture::new(
            "#!/bin/sh\n\
             i=0\n\
             while [ $i -lt 5000 ]; do\n\
               printf '%s\\n' '{\"type\":\"assistant\",\"message\":{\"content\":[]}}'\n\
               i=$((i+1))\n\
             done\n\
             printf '%s\\n' '{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\"}'\n",
        );
        let (runtime, sink) = fixture.runtime(CleanupPolicy::Never);
        let (_tx, rx) = cancel_channel();

        let outcome = run_ok(&runtime, fixture.context("run-large", "实现功能", rx)).await;

        assert_eq!(outcome.kind, RunOutcomeKind::Succeeded);
        assert!(
            sink.event_count() >= 5_001,
            "every line should reach the sink"
        );
    }

    #[tokio::test]
    async fn non_ndjson_output_fails_with_parse_error() {
        let fixture = Fixture::new("#!/bin/sh\nprintf 'this is not json\\n'\n");
        let (runtime, _sink) = fixture.runtime(CleanupPolicy::Never);
        let (_tx, rx) = cancel_channel();

        let outcome = run_ok(&runtime, fixture.context("run-parse", "实现功能", rx)).await;

        assert_eq!(outcome.kind, RunOutcomeKind::Failed);
        assert_eq!(outcome.error_code.as_deref(), Some("parse_error"));
    }

    #[tokio::test]
    async fn stderr_ring_keeps_only_the_tail_and_redacts_secrets() {
        let fixture = Fixture::new(
            "#!/bin/sh\n\
             i=0\n\
             while [ $i -lt 250 ]; do\n\
               echo \"line $i\" >&2\n\
               i=$((i+1))\n\
             done\n\
             echo 'ANTHROPIC_API_KEY=sk-ant-supersecret123' >&2\n\
             printf '%s\\n' '{\"type\":\"result\",\"is_error\":true,\"result\":\"failure\"}'\n",
        );
        let (runtime, _sink) = fixture.runtime(CleanupPolicy::Never);
        let (_tx, rx) = cancel_channel();

        let outcome = run_ok(&runtime, fixture.context("run-stderr", "实现功能", rx)).await;

        let message = outcome.error_message.expect("message");
        assert!(!message.lines().any(|line| line == "line 0"), "{message}");
        assert!(message.lines().any(|line| line == "line 249"), "{message}");
        assert!(!message.contains("supersecret"), "{message}");

        let stderr = fs::read_to_string(
            fixture
                .data
                .join("tenants")
                .join(LOCAL_TENANT_ID.to_string())
                .join("runs/run-stderr/stderr.log"),
        )
        .expect("stderr log");
        assert!(!stderr.contains("supersecret"));
        assert!(stderr.contains("[redacted line]"));
    }

    #[tokio::test]
    async fn large_prompts_travel_over_stdin() {
        let fixture = Fixture::new(
            "#!/bin/sh\n\
             cat > prompt.txt\n\
             printf '%s\\n' '{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\"}'\n",
        );
        let (runtime, _sink) = fixture.runtime(CleanupPolicy::Never);
        let (_tx, rx) = cancel_channel();
        let prompt = format!("超长任务 {}", "x".repeat(35_000));

        let outcome = run_ok(&runtime, fixture.context("run-stdin", &prompt, rx)).await;

        assert_eq!(outcome.kind, RunOutcomeKind::Succeeded);
        let worktree = PathBuf::from(outcome.worktree_path.expect("worktree"));
        let received = fs::read_to_string(worktree.join("prompt.txt")).expect("prompt file");
        assert!(received.contains("超长任务"));
        assert!(received.starts_with("你正在为任务看板执行任务"));
        assert!(received.len() > PROMPT_STDIN_THRESHOLD);
    }

    #[tokio::test]
    async fn agent_permission_mode_is_passed_through_and_bypass_is_rejected() {
        let fixture = Fixture::new("#!/bin/sh\nexit 0\n");
        let (runtime, _sink) = fixture.runtime(CleanupPolicy::Never);
        let (_tx, rx) = cancel_channel();
        let mut context = fixture.context("run-mode", "实现功能", rx);
        context.permission_mode = "plan".to_owned();
        let worktree = Worktree {
            repo: fixture.repo.clone(),
            path: fixture.repo.clone(),
            branch: "agent/TASK-42-test".to_owned(),
            base_head: "HEAD".to_owned(),
        };

        let command = runtime.command(
            &context,
            &worktree,
            "plan",
            SessionMode::New("session-id"),
            "prompt",
            PromptDelivery::Arg,
        );
        let args = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--permission-mode" && pair[1] == "plan"),
            "{args:?}"
        );
        assert!(validate_permission_mode("bypassPermissions").is_err());
    }

    #[test]
    fn env_allowlist_keeps_login_but_drops_unrelated_secrets() {
        assert!(env_var_allowed(OsStr::new("PATH")));
        assert!(env_var_allowed(OsStr::new("ANTHROPIC_API_KEY")));
        assert!(env_var_allowed(OsStr::new("ANTHROPIC_AUTH_TOKEN")));
        assert!(env_var_allowed(OsStr::new("CLAUDE_CONFIG_DIR")));
        assert!(env_var_allowed(OsStr::new("LC_ALL")));
        assert!(!env_var_allowed(OsStr::new("GITHUB_TOKEN")));
        assert!(!env_var_allowed(OsStr::new("AWS_SECRET_ACCESS_KEY")));
        assert!(!env_var_allowed(OsStr::new("npm_config_token")));
    }

    #[test]
    fn prompt_delivery_switches_after_the_argv_threshold() {
        assert_eq!(
            PromptDelivery::for_len(PROMPT_STDIN_THRESHOLD),
            PromptDelivery::Arg
        );
        assert_eq!(
            PromptDelivery::for_len(PROMPT_STDIN_THRESHOLD + 1),
            PromptDelivery::Stdin
        );
    }

    #[tokio::test]
    async fn non_git_repository_fails_before_spawning() {
        let temp = tempfile::tempdir().expect("temporary directory should be created");
        let repo = temp.path().join("plain");
        fs::create_dir_all(&repo).expect("directory should be created");
        let cli = temp.path().join("claude");
        fs::write(&cli, "#!/bin/sh\necho spawned > spawned.txt\n").expect("fake CLI");
        let mut permissions = fs::metadata(&cli).expect("fake CLI").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&cli, permissions).expect("fake CLI should be executable");
        let runtime = ClaudeRuntime::new(
            WorktreeManager::new(temp.path().join("data")),
            CleanupPolicy::Never,
            Arc::new(RecordingSink::default()),
        );
        let (_tx, rx) = cancel_channel();
        let context = RunContext {
            run_id: "run-plain".to_owned(),
            tenant_id: LOCAL_TENANT_ID,
            issue_id: "issue-1".to_owned(),
            issue_number: 1,
            issue_title: "plain".to_owned(),
            agent_id: "agent-1".to_owned(),
            prompt: "task".to_owned(),
            repo_path: repo.to_string_lossy().into_owned(),
            cli_path: cli.to_string_lossy().into_owned(),
            permission_mode: "acceptEdits".to_owned(),
            model: None,
            max_turns: None,
            max_budget_usd: None,
            resume: None,
            cancel: rx,
        };

        let outcome = run_ok(&runtime, context).await;

        assert_eq!(outcome.kind, RunOutcomeKind::Failed);
        assert_eq!(outcome.error_code.as_deref(), Some("worktree_failed"));
        assert!(!repo.join("spawned.txt").exists());
    }

    #[tokio::test]
    async fn cleanup_on_success_removes_the_worktree_but_keeps_the_branch() {
        let fixture = Fixture::new(
            "#!/bin/sh\n\
             printf 'agent output\\n' > agent-output.txt\n\
             printf '%s\\n' '{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\"}'\n",
        );
        let (runtime, _sink) = fixture.runtime(CleanupPolicy::OnSuccess);
        let (_tx, rx) = cancel_channel();

        let outcome = run_ok(&runtime, fixture.context("run-cleanup", "实现功能", rx)).await;

        assert_eq!(outcome.kind, RunOutcomeKind::Succeeded);
        let worktree = PathBuf::from(outcome.worktree_path.expect("worktree"));
        assert!(!worktree.exists(), "successful worktree should be removed");
        git_ok(
            &fixture.repo,
            &["rev-parse", "--verify", "refs/heads/agent/TASK-42-runclean"],
        );
    }

    #[tokio::test]
    async fn normal_run_still_passes_session_id() {
        let fixture = Fixture::new(SESSION_SCRIPT);
        let (runtime, _sink) = fixture.runtime(CleanupPolicy::Never);
        let (_tx, rx) = cancel_channel();

        let outcome = run_ok(&runtime, fixture.context("run-normal-args", "实现功能", rx)).await;

        assert_eq!(outcome.kind, RunOutcomeKind::Succeeded, "{outcome:?}");
        let worktree = PathBuf::from(outcome.worktree_path.expect("worktree"));
        let log = fs::read_to_string(worktree.join("call.log")).expect("call log");
        assert!(log.contains("--session-id"), "{log}");
        assert!(!log.contains("--resume"), "{log}");
    }

    #[tokio::test]
    async fn follow_up_reuses_the_session_worktree_and_passes_resume() {
        let fixture = Fixture::new(SESSION_SCRIPT);
        let (runtime, _sink) = fixture.runtime(CleanupPolicy::Never);
        let (_tx, rx) = cancel_channel();

        let first = run_ok(&runtime, fixture.context("run-follow-1", "实现功能", rx)).await;
        assert_eq!(first.kind, RunOutcomeKind::Succeeded, "{first:?}");
        assert_eq!(first.session_id.as_deref(), Some("sess-fixed"));
        let path = first.worktree_path.clone().expect("worktree");
        let branch = first.branch.clone().expect("branch");

        let (_tx2, rx2) = cancel_channel();
        let mut context = fixture.context("run-follow-2", "把测试补上，再跑一遍", rx2);
        context.resume = Some(ResumeTarget {
            session_id: "sess-fixed".to_owned(),
            worktree_path: path.clone(),
            branch: branch.clone(),
        });
        let second = run_ok(&runtime, context).await;

        assert_eq!(second.kind, RunOutcomeKind::Succeeded, "{second:?}");
        assert_eq!(second.session_id.as_deref(), Some("sess-fixed"));
        assert_eq!(second.worktree_path.as_deref(), Some(path.as_str()));
        assert_eq!(second.branch.as_deref(), Some(branch.as_str()));
        assert_eq!(
            fs::read_to_string(Path::new(&path).join("agent-output.txt")).expect("agent output"),
            "agent output\n"
        );

        let log = fs::read_to_string(Path::new(&path).join("call.log")).expect("call log");
        let calls = log
            .split("CALL\n")
            .filter(|call| !call.is_empty())
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 2, "{log}");
        assert!(calls[0].contains("--session-id"), "{}", calls[0]);
        assert!(!calls[0].contains("--resume"), "{}", calls[0]);
        assert!(calls[1].contains("--resume sess-fixed"), "{}", calls[1]);
        assert!(!calls[1].contains("--session-id"), "{}", calls[1]);
        assert!(calls[1].contains(&format!("PWD={path}")), "{}", calls[1]);
    }

    #[tokio::test]
    async fn follow_up_recreates_a_missing_worktree_from_the_branch() {
        let fixture = Fixture::new(SESSION_SCRIPT);
        let (runtime, _sink) = fixture.runtime(CleanupPolicy::Never);
        let (_tx, rx) = cancel_channel();

        let first = run_ok(&runtime, fixture.context("run-restore-1", "实现功能", rx)).await;
        assert_eq!(first.kind, RunOutcomeKind::Succeeded, "{first:?}");
        let path = first.worktree_path.clone().expect("worktree");
        let branch = first.branch.clone().expect("branch");

        fs::remove_dir_all(&path).expect("worktree should be removable");
        git_ok(&fixture.repo, &["worktree", "prune"]);
        assert!(!Path::new(&path).exists());

        let (_tx2, rx2) = cancel_channel();
        let mut context = fixture.context("run-restore-2", "继续", rx2);
        context.resume = Some(ResumeTarget {
            session_id: "sess-fixed".to_owned(),
            worktree_path: path.clone(),
            branch: branch.clone(),
        });
        let second = run_ok(&runtime, context).await;

        assert_eq!(second.kind, RunOutcomeKind::Succeeded, "{second:?}");
        assert_eq!(second.worktree_path.as_deref(), Some(path.as_str()));
        assert_eq!(
            fs::read_to_string(Path::new(&path).join("agent-output.txt"))
                .expect("the previous commit should be restored"),
            "agent output\n"
        );
        let log = fs::read_to_string(Path::new(&path).join("call.log")).expect("call log");
        assert!(log.contains("--resume sess-fixed"), "{log}");
    }

    #[tokio::test]
    async fn resume_with_an_unrestorable_worktree_fails_with_resume_unavailable() {
        let fixture = Fixture::new(SESSION_SCRIPT);
        let (runtime, _sink) = fixture.runtime(CleanupPolicy::Never);
        let (_tx, rx) = cancel_channel();
        let branch = "agent/TASK-404-missing";
        let path = fixture.worktree_path("run-ghost");

        let mut context = fixture.context("run-ghost", "继续", rx);
        context.resume = Some(ResumeTarget {
            session_id: "sess-fixed".to_owned(),
            worktree_path: path.to_string_lossy().into_owned(),
            branch: branch.to_owned(),
        });
        let outcome = run_ok(&runtime, context).await;

        assert_eq!(outcome.kind, RunOutcomeKind::Failed);
        assert_eq!(outcome.error_code.as_deref(), Some("resume_unavailable"));
        let message = outcome.error_message.expect("message");
        assert!(message.contains(branch), "{message}");
        assert!(
            !path.exists(),
            "a failed restore must not create a worktree"
        );
    }

    #[tokio::test]
    async fn large_follow_up_prompts_travel_over_stdin() {
        let fixture = Fixture::new(STDIN_SCRIPT);
        let (runtime, _sink) = fixture.runtime(CleanupPolicy::Never);
        let (_tx, rx) = cancel_channel();

        let first = run_ok(&runtime, fixture.context("run-large-1", "实现功能", rx)).await;
        assert_eq!(first.kind, RunOutcomeKind::Succeeded, "{first:?}");
        let path = first.worktree_path.clone().expect("worktree");
        let branch = first.branch.clone().expect("branch");

        let message = "字".repeat(12_000);
        let (_tx2, rx2) = cancel_channel();
        let mut context = fixture.context("run-large-2", &message, rx2);
        context.resume = Some(ResumeTarget {
            session_id: "sess-fixed".to_owned(),
            worktree_path: path.clone(),
            branch,
        });
        let second = run_ok(&runtime, context).await;

        assert_eq!(second.kind, RunOutcomeKind::Succeeded, "{second:?}");
        let received = fs::read_to_string(Path::new(&path).join("prompt.txt"))
            .expect("stdin prompt should be saved");
        assert!(received.contains("同一会话的跟进消息"), "{received}");
        assert!(
            received.contains(&message),
            "the whole CJK message should arrive"
        );
        assert!(received.len() > PROMPT_STDIN_THRESHOLD);
    }

    #[tokio::test]
    async fn resume_with_a_mismatched_session_fails_without_rewriting_the_id() {
        let fixture = Fixture::new(MISMATCH_SCRIPT);
        let (runtime, _sink) = fixture.runtime(CleanupPolicy::Never);
        let (_tx, rx) = cancel_channel();

        let first = run_ok(&runtime, fixture.context("run-mismatch-1", "实现功能", rx)).await;
        assert_eq!(first.kind, RunOutcomeKind::Succeeded, "{first:?}");
        let path = first.worktree_path.clone().expect("worktree");
        let branch = first.branch.clone().expect("branch");

        let (_tx2, rx2) = cancel_channel();
        let mut context = fixture.context("run-mismatch-2", "继续", rx2);
        context.resume = Some(ResumeTarget {
            session_id: "sess-fixed".to_owned(),
            worktree_path: path,
            branch,
        });
        let second = run_ok(&runtime, context).await;

        assert_eq!(second.kind, RunOutcomeKind::Failed);
        assert_eq!(second.error_code.as_deref(), Some("resume_mismatch"));
        assert!(
            second.session_id.is_none(),
            "the unexpected session id must not be written back"
        );
        assert!(second.worktree_path.is_some());
    }

    #[test]
    fn follow_up_prompt_carries_only_the_message_and_rules() {
        let fixture = Fixture::new("#!/bin/sh\nexit 0\n");
        let (_tx, rx) = cancel_channel();
        let mut context = fixture.context("run-prompt", "上一轮的完整任务描述", rx);
        context.prompt = "把测试补上，再跑一遍".to_owned();

        let prompt = build_follow_up_prompt(&context, Path::new("/tmp/worktree"));

        assert!(prompt.contains("TASK-42"), "{prompt}");
        assert!(prompt.contains("同一会话的跟进消息"), "{prompt}");
        assert!(prompt.contains("把测试补上，再跑一遍"), "{prompt}");
        assert!(prompt.contains("/tmp/worktree"), "{prompt}");
        assert!(prompt.contains("不要自行 commit"), "{prompt}");
        assert!(!prompt.contains("上一轮的完整任务描述"), "{prompt}");
    }

    async fn wait_until_dead(pid: i32) {
        for _ in 0..100 {
            if !process_alive(pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("process {pid} is still alive");
    }

    fn process_alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks for existence.
        unsafe { libc::kill(pid, 0) == 0 }
    }
}
