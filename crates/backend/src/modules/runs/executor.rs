//! The runtime seam for the run queue.
//!
//! V1.1-02 owns queueing, concurrency, cancellation, timeouts, and recovery.
//! It does not spawn the Claude CLI yet: that is V1.1-03. The queue talks to
//! an injectable [`RunExecutor`], so the tests can hold, complete, or fail a
//! run deterministically and V1.1-03 can replace [`HoldExecutor`] with the
//! worktree runtime without touching the scheduler.

use std::{future::Future, pin::Pin};

use serde::Serialize;
use tokio::sync::watch;

use crate::platform::tenant::TenantId;

/// Future returned by [`RunExecutor::execute`].
pub type RunFuture = Pin<Box<dyn Future<Output = RunOutcome> + Send>>;

/// Future returned by [`RunExecutor::cancel`].
pub type CancelFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Everything an executor needs to start one run.
#[derive(Debug)]
pub struct RunContext {
    /// Run identifier, used for cancellation and logging.
    pub run_id: String,
    /// Owning tenant.
    pub tenant_id: TenantId,
    /// Issue the run belongs to.
    pub issue_id: String,
    /// Tenant-local issue number, useful for branch names.
    pub issue_number: i64,
    /// Issue title, useful for branch names and summaries.
    pub issue_title: String,
    /// Agent identifier.
    pub agent_id: String,
    /// Issue snapshot composed when the run was triggered.
    pub prompt: String,
    /// Repository the run may modify.
    pub repo_path: String,
    /// Resolved absolute CLI path.
    pub cli_path: String,
    /// Permission mode configured on the agent.
    pub permission_mode: String,
    /// Optional model.
    pub model: Option<String>,
    /// Optional turn limit.
    pub max_turns: Option<i64>,
    /// Optional per-run budget cap.
    pub max_budget_usd: Option<f64>,
    /// Session to resume and the worktree it belongs to; `None` for a fresh
    /// run.
    pub resume: Option<ResumeTarget>,
    /// Becomes `true` when a cancel or timeout asks the executor to stop.
    pub cancel: watch::Receiver<bool>,
}

/// A finished run whose Claude session and checkout a follow-up resumes.
#[derive(Clone, Debug)]
pub struct ResumeTarget {
    /// CLI session identifier to pass to `--resume`.
    pub session_id: String,
    /// Worktree the session ran in.
    pub worktree_path: String,
    /// Branch that worktree is checked out on.
    pub branch: String,
}

/// How a run ended from the executor's point of view.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunOutcomeKind {
    /// The executor finished its work successfully.
    Succeeded,
    /// The executor failed.
    Failed,
    /// The executor observed cancellation and stopped.
    Cancelled,
    /// The queue's wall-clock limit elapsed.
    TimedOut,
}

/// Where a successful run's changes were made durable.
#[derive(Clone, Debug, Default, Serialize)]
pub struct RunArtifacts {
    /// Commit created by the runtime.
    pub commit: Option<String>,
    /// Patch exported when committing failed.
    pub patch_path: Option<String>,
    /// Files changed relative to the worktree's base HEAD.
    pub changed_files: Vec<String>,
    /// Human-readable persistence detail.
    pub detail: String,
}

/// Details reported by an executor when its run ends.
#[derive(Debug)]
pub struct RunOutcome {
    /// High-level result used by the scheduler.
    pub kind: RunOutcomeKind,
    /// Process exit code, when there was one.
    pub exit_code: Option<i64>,
    /// Machine-readable failure code.
    pub error_code: Option<String>,
    /// Human-readable failure message.
    pub error_message: Option<String>,
    /// Last 200 stderr lines, kept separately for the failure comment.
    pub stderr_tail: Vec<String>,
    /// Cost reported by the runtime.
    pub cost_usd: Option<f64>,
    /// CLI session identifier.
    pub session_id: Option<String>,
    /// Worktree path created by the runtime.
    pub worktree_path: Option<String>,
    /// Git branch created by the runtime.
    pub branch: Option<String>,
    /// Persisted change summary, for the finalize comment.
    pub artifacts: Option<RunArtifacts>,
}

impl RunOutcome {
    /// A successful result with no extra details.
    pub fn succeeded() -> Self {
        Self {
            kind: RunOutcomeKind::Succeeded,
            exit_code: Some(0),
            error_code: None,
            error_message: None,
            stderr_tail: Vec::new(),
            cost_usd: None,
            session_id: None,
            worktree_path: None,
            branch: None,
            artifacts: None,
        }
    }

    /// A failed result with a machine-readable code.
    pub fn failed(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: RunOutcomeKind::Failed,
            exit_code: None,
            error_code: Some(code.into()),
            error_message: Some(message.into()),
            stderr_tail: Vec::new(),
            cost_usd: None,
            session_id: None,
            worktree_path: None,
            branch: None,
            artifacts: None,
        }
    }

    /// A result produced after the executor observed cancellation.
    pub fn cancelled() -> Self {
        Self {
            kind: RunOutcomeKind::Cancelled,
            exit_code: None,
            error_code: Some("cancelled".to_owned()),
            error_message: Some("run was cancelled".to_owned()),
            stderr_tail: Vec::new(),
            cost_usd: None,
            session_id: None,
            worktree_path: None,
            branch: None,
            artifacts: None,
        }
    }

    /// A result produced after the queue's timeout elapsed.
    pub fn timed_out() -> Self {
        Self {
            kind: RunOutcomeKind::TimedOut,
            exit_code: None,
            error_code: Some("timeout".to_owned()),
            error_message: Some("run exceeded the configured timeout".to_owned()),
            stderr_tail: Vec::new(),
            cost_usd: None,
            session_id: None,
            worktree_path: None,
            branch: None,
            artifacts: None,
        }
    }
}

/// Executes one run after the scheduler has promoted it to `running`.
pub trait RunExecutor: Send + Sync + 'static {
    /// Runs the work described by `context` and reports how it ended.
    fn execute(&self, context: RunContext) -> RunFuture;

    /// Asks a run to stop. The default implementation is a no-op for
    /// executors that only poll [`RunContext::cancel`].
    fn cancel(&self, run_id: &str) -> CancelFuture {
        let _ = run_id;
        Box::pin(async {})
    }
}

/// Executor used until V1.1-03 provides the worktree/CLI runtime.
///
/// It holds the run in `running` until a cancel signal or timeout arrives, so
/// the queue, semaphore, cancel, and recovery paths are exercised end to end
/// without spawning a process.
#[derive(Debug, Default)]
pub struct HoldExecutor;

impl RunExecutor for HoldExecutor {
    fn execute(&self, mut context: RunContext) -> RunFuture {
        Box::pin(async move {
            loop {
                if *context.cancel.borrow() {
                    return RunOutcome::cancelled();
                }
                if context.cancel.changed().await.is_err() {
                    // The scheduler dropped the sender, which only happens
                    // after the run has already been finalized.
                    return RunOutcome::cancelled();
                }
            }
        })
    }
}
