//! Demo HTTP API that runs the local Claude Code CLI and streams its output.

mod claude;

use std::{convert::Infallible, path::PathBuf, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use claude::{PermissionMode, RunError, RunRequest, Runner};
use serde_json::{Value, json};
use tokio_stream::StreamExt;
use tracing::info;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    // Pin the absolute path: a GUI-launched process usually has a minimal PATH.
    let claude_bin = std::env::var("CLAUDE_BIN").unwrap_or_else(|_| "claude".to_owned());
    let workspace = std::env::var("AGENT_WORKSPACE").unwrap_or_else(|_| ".".to_owned());
    let permission_mode = std::env::var("CLAUDE_PERMISSION_MODE")
        .ok()
        .as_deref()
        .and_then(PermissionMode::parse)
        .unwrap_or_default();
    let runner = Arc::new(
        Runner::new(claude_bin, PathBuf::from(workspace))
            .with_permission_mode(permission_mode)
            .with_timeout(Duration::from_secs(600))
            .with_max_budget_usd(1.0),
    );

    let app = Router::new()
        .route("/health", get(health))
        .route("/api/agent/run", post(stream_run))
        .route("/api/agent/once", post(run_once))
        .with_state(runner);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3210").await?;
    info!(addr = %listener.local_addr()?, "listening");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn health() -> &'static str {
    "ok"
}

/// Streams Claude Code events as Server-Sent Events.
///
/// `EventSource` cannot POST, so the client reads this with `fetch` plus a stream body.
async fn stream_run(
    State(runner): State<Arc<Runner>>,
    Json(request): Json<RunRequest>,
) -> Result<Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    if request.prompt.trim().is_empty() {
        return Err(ApiError(RunError::EmptyPrompt));
    }
    let events = runner.stream(request).map(|chunk| {
        Ok(match chunk {
            Ok(payload) => Event::default().event("claude").data(payload.to_string()),
            Err(err) => Event::default()
                .event("error")
                .data(json!({ "message": err.to_string() }).to_string()),
        })
    });
    Ok(Sse::new(events).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

/// Runs Claude Code to completion and returns the single `result` object.
async fn run_once(
    State(runner): State<Arc<Runner>>,
    Json(request): Json<RunRequest>,
) -> Result<Json<Value>, ApiError> {
    let result = runner.once(request).await?;
    Ok(Json(result))
}

/// Maps a CLI failure onto an HTTP status and a JSON error body.
#[derive(Debug)]
struct ApiError(RunError);

impl From<RunError> for ApiError {
    fn from(error: RunError) -> Self {
        Self(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self.0 {
            RunError::EmptyPrompt => StatusCode::BAD_REQUEST,
            RunError::BadCwd { .. } | RunError::WorkspaceUnavailable { .. } => {
                StatusCode::BAD_REQUEST
            }
            RunError::CwdOutsideWorkspace { .. } => StatusCode::FORBIDDEN,
            _ => StatusCode::BAD_GATEWAY,
        };
        (status, Json(json!({ "error": self.0.to_string() }))).into_response()
    }
}
