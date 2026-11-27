//! Runs the local `claude` CLI as a child process and returns its output.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{ChildStderr, Command},
    sync::mpsc,
};
use tokio_stream::wrappers::ReceiverStream;
use tracing::debug;

/// How many stream-json lines may wait for a slow client before the CLI is throttled.
const STREAM_BUFFER: usize = 32;

/// Upper bound for the stderr text kept for error reporting.
const STDERR_LIMIT: usize = 8 * 1024;

/// A request for one Claude Code run.
#[derive(Debug, Clone, Deserialize)]
pub struct RunRequest {
    /// The prompt handed to Claude Code.
    pub prompt: String,
    /// Continue this existing conversation instead of starting a new one.
    #[serde(default)]
    pub resume: Option<String>,
    /// Start a new conversation under this session id (a UUID) so it can be resumed later.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Directory the CLI runs in; must resolve inside the configured workspace.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
}

/// Which tools Claude Code may use without asking, because nobody is there to answer.
#[derive(Debug, Clone, Copy, Default)]
pub enum PermissionMode {
    /// Read-only analysis: Claude may not modify files.
    #[default]
    Plan,
    /// Deny anything not pre-approved with `--allowedTools`.
    DontAsk,
    /// Auto-approve file edits, still ask (and therefore deny) for other tools.
    AcceptEdits,
    /// No checks at all. Only inside an isolated sandbox.
    Bypass,
}

impl PermissionMode {
    /// Parses the CLI spelling, so configuration can name a mode.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "plan" => Some(Self::Plan),
            "dontAsk" => Some(Self::DontAsk),
            "acceptEdits" => Some(Self::AcceptEdits),
            "bypassPermissions" => Some(Self::Bypass),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::DontAsk => "dontAsk",
            Self::AcceptEdits => "acceptEdits",
            Self::Bypass => "bypassPermissions",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    StreamJson,
    Json,
}

impl OutputFormat {
    fn as_str(self) -> &'static str {
        match self {
            Self::StreamJson => "stream-json",
            Self::Json => "json",
        }
    }
}

/// Everything that can go wrong while running the CLI.
#[derive(Debug, Error)]
pub enum RunError {
    #[error("prompt must not be empty")]
    EmptyPrompt,
    #[error("workspace {path} is not accessible: {source}")]
    WorkspaceUnavailable {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("working directory {path} is not accessible: {source}")]
    BadCwd {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("working directory {requested} is outside the workspace {root}")]
    CwdOutsideWorkspace { requested: PathBuf, root: PathBuf },
    #[error("failed to start claude: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("lost the claude output stream: {0}")]
    Io(#[source] std::io::Error),
    #[error("claude exited with code {code:?}: {stderr}")]
    ExitFailed { code: Option<i32>, stderr: String },
    #[error("claude reported a failure: {message}")]
    AgentFailed { message: String },
    #[error("claude produced output that is not valid JSON: {0}")]
    BadOutput(#[source] serde_json::Error),
    #[error("claude produced no result object")]
    MissingResult,
    #[error("run timed out after {seconds}s")]
    Timeout { seconds: u64 },
    #[error("client disconnected")]
    ClientGone,
}

/// Spawns `claude -p` with a fixed, server-side set of flags.
#[derive(Debug, Clone)]
pub struct Runner {
    claude_bin: PathBuf,
    workspace: PathBuf,
    permission_mode: PermissionMode,
    timeout: Duration,
    max_budget_usd: Option<f64>,
}

impl Runner {
    /// Builds a runner that invokes `claude_bin` inside `workspace`.
    pub fn new(claude_bin: impl Into<PathBuf>, workspace: impl Into<PathBuf>) -> Self {
        Self {
            claude_bin: claude_bin.into(),
            workspace: workspace.into(),
            permission_mode: PermissionMode::Plan,
            timeout: Duration::from_secs(600),
            max_budget_usd: None,
        }
    }

    /// Sets which actions Claude Code may take without a human answering prompts.
    #[must_use]
    pub fn with_permission_mode(mut self, mode: PermissionMode) -> Self {
        self.permission_mode = mode;
        self
    }

    /// Sets the hard wall-clock limit for one run.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Sets `--max-budget-usd`, so a runaway run stops on its own.
    #[must_use]
    pub fn with_max_budget_usd(mut self, usd: f64) -> Self {
        self.max_budget_usd = Some(usd);
        self
    }

    /// Starts a run and streams its `stream-json` lines as they arrive.
    ///
    /// The child process is killed when the consumer drops the stream or the run times out.
    /// Stream items are the parsed JSON lines; a final `Err` means the run failed.
    pub fn stream(&self, request: RunRequest) -> ReceiverStream<Result<Value, RunError>> {
        let (tx, rx) = mpsc::channel(STREAM_BUFFER);
        let runner = self.clone();
        tokio::spawn(async move {
            match tokio::time::timeout(runner.timeout, runner.stream_inner(&request, &tx)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    if !matches!(err, RunError::ClientGone) {
                        let _ = tx.send(Err(err)).await;
                    }
                }
                Err(_) => {
                    let _ = tx
                        .send(Err(RunError::Timeout {
                            seconds: runner.timeout.as_secs(),
                        }))
                        .await;
                }
            }
        });
        ReceiverStream::new(rx)
    }

    /// Runs once with `--output-format json` and returns the single result object.
    ///
    /// # Errors
    ///
    /// Returns [`RunError`] when the CLI cannot start, fails, exceeds the timeout,
    /// or writes something that is not a JSON result object.
    pub async fn once(&self, request: RunRequest) -> Result<Value, RunError> {
        if request.prompt.trim().is_empty() {
            return Err(RunError::EmptyPrompt);
        }
        let cwd = self.resolve_cwd(request.cwd.as_deref()).await?;
        let mut command = self.command(&request, OutputFormat::Json, &cwd);
        let output = tokio::time::timeout(self.timeout, command.output())
            .await
            .map_err(|_| RunError::Timeout {
                seconds: self.timeout.as_secs(),
            })?
            .map_err(RunError::Spawn)?;

        let value: Value = serde_json::from_slice(&output.stdout).map_err(RunError::BadOutput)?;
        let value = result_object(value)?;
        if is_error(&value) {
            return Err(RunError::AgentFailed {
                message: reported_message(&value),
            });
        }
        if !output.status.success() {
            return Err(RunError::ExitFailed {
                code: output.status.code(),
                stderr: tail(&String::from_utf8_lossy(&output.stderr), STDERR_LIMIT),
            });
        }
        Ok(value)
    }

    async fn stream_inner(
        &self,
        request: &RunRequest,
        tx: &mpsc::Sender<Result<Value, RunError>>,
    ) -> Result<(), RunError> {
        if request.prompt.trim().is_empty() {
            return Err(RunError::EmptyPrompt);
        }
        let cwd = self.resolve_cwd(request.cwd.as_deref()).await?;
        let mut child = self
            .command(request, OutputFormat::StreamJson, &cwd)
            .spawn()
            .map_err(RunError::Spawn)?;

        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let stderr_task = tokio::spawn(read_stderr(stderr));

        let mut lines = BufReader::new(stdout).lines();
        let mut agent_error = None;
        loop {
            let line = match lines.next_line().await {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(err) => return Err(RunError::Io(err)),
            };
            if line.trim().is_empty() {
                continue;
            }
            let payload: Value = serde_json::from_str(&line).map_err(RunError::BadOutput)?;
            if payload.get("type").and_then(Value::as_str) == Some("result") && is_error(&payload) {
                agent_error = Some(reported_message(&payload));
            }
            // A failed send means the HTTP client is gone; dropping the child kills it.
            tx.send(Ok(payload))
                .await
                .map_err(|_| RunError::ClientGone)?;
        }

        let status = child.wait().await.map_err(RunError::Io)?;
        let stderr = stderr_task.await.unwrap_or_default();
        if let Some(message) = agent_error {
            return Err(RunError::AgentFailed { message });
        }
        if !status.success() {
            return Err(RunError::ExitFailed {
                code: status.code(),
                stderr: tail(&stderr, STDERR_LIMIT),
            });
        }
        debug!(?status, "claude finished");
        Ok(())
    }

    fn command(&self, request: &RunRequest, format: OutputFormat, cwd: &Path) -> Command {
        let mut command = Command::new(&self.claude_bin);
        command
            .arg("-p")
            .arg("--output-format")
            .arg(format.as_str())
            .arg("--permission-mode")
            .arg(self.permission_mode.as_str())
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if format == OutputFormat::StreamJson {
            // More detail per event (tool results included); the demo wants that for a UI.
            command.arg("--verbose");
        }
        if let Some(id) = request.resume.as_deref() {
            command.args(["--resume", id]);
        } else if let Some(id) = request.session_id.as_deref() {
            command.args(["--session-id", id]);
        }
        if let Some(usd) = self.max_budget_usd {
            command.arg("--max-budget-usd").arg(format!("{usd:.2}"));
        }
        // The prompt goes last: it is positional, everything before it is a flag.
        command.arg(&request.prompt);
        command
    }

    async fn resolve_cwd(&self, requested: Option<&Path>) -> Result<PathBuf, RunError> {
        let root = tokio::fs::canonicalize(&self.workspace)
            .await
            .map_err(|source| RunError::WorkspaceUnavailable {
                path: self.workspace.clone(),
                source,
            })?;
        let dir = match requested {
            None => root.clone(),
            Some(path) => {
                tokio::fs::canonicalize(path)
                    .await
                    .map_err(|source| RunError::BadCwd {
                        path: path.to_path_buf(),
                        source,
                    })?
            }
        };
        if !dir.starts_with(&root) {
            return Err(RunError::CwdOutsideWorkspace {
                requested: dir,
                root,
            });
        }
        Ok(dir)
    }
}

fn is_error(value: &Value) -> bool {
    value.get("is_error").and_then(Value::as_bool) == Some(true)
}

/// Accepts both the documented single result object and the event array some
/// builds emit for `--output-format json`, picking the `type: "result"` entry.
fn result_object(value: Value) -> Result<Value, RunError> {
    match value {
        Value::Array(events) => events
            .into_iter()
            .find(|event| event.get("type").and_then(Value::as_str) == Some("result"))
            .ok_or(RunError::MissingResult),
        other => Ok(other),
    }
}

fn reported_message(value: &Value) -> String {
    value
        .get("result")
        .and_then(Value::as_str)
        .unwrap_or("claude reported an error")
        .to_owned()
}

async fn read_stderr(stderr: ChildStderr) -> String {
    let mut kept = String::new();
    let mut lines = BufReader::new(stderr).lines();
    // Keep draining even after the limit, otherwise the child blocks on a full pipe.
    while let Ok(Some(line)) = lines.next_line().await {
        if kept.len() < STDERR_LIMIT {
            kept.push_str(&line);
            kept.push('\n');
        }
    }
    kept
}

fn tail(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let start = text.len() - limit;
    text.char_indices()
        .find(|(index, _)| *index >= start)
        .map_or_else(|| text.to_owned(), |(index, _)| text[index..].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_keeps_the_end_on_a_char_boundary() {
        let text = "错误日志：磁盘已满";
        let cut = tail(text, 6);
        assert!(
            text.ends_with(&cut),
            "cut {cut:?} is not a suffix of {text:?}"
        );
        assert!(cut.chars().count() >= 2);
    }

    #[tokio::test]
    async fn empty_prompt_is_rejected() {
        let runner = Runner::new("/bin/false", ".");
        let result = runner
            .once(RunRequest {
                prompt: "  ".to_owned(),
                resume: None,
                session_id: None,
                cwd: None,
            })
            .await;
        assert!(matches!(result, Err(RunError::EmptyPrompt)));
    }

    #[test]
    fn json_event_array_yields_the_result_entry() {
        let events = serde_json::json!([
            { "type": "system", "subtype": "init", "session_id": "abc" },
            { "type": "assistant", "message": { "content": [] } },
            { "type": "result", "is_error": false, "result": "done" }
        ]);
        let result = result_object(events).expect("array contains a result event");
        assert_eq!(result["result"], "done");
    }
}
