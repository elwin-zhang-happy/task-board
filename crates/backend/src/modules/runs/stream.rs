//! Server-sent events and the in-process event bus.
//!
//! The bus carries already-redacted event envelopes to every SSE connection.
//! Connections filter by tenant and receive a snapshot before live updates, so
//! a reconnect can restore state and then follow `run.log` / `run.updated` /
//! `issue.updated` events.

use std::{convert::Infallible, time::Duration};

use axum::{
    Extension,
    extract::State,
    response::sse::{Event, KeepAlive, Sse},
};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio_stream::{
    Stream, StreamExt,
    wrappers::{BroadcastStream, errors::BroadcastStreamRecvError},
};

use crate::{
    AppState,
    modules::{
        issues::{dto::ListIssuesQuery, service as issue_service},
        runs::dto::ListRunsQuery,
    },
    platform::{error::AppError, tenant::TenantId},
};

/// How many envelopes a slow subscriber may fall behind before it is told to
/// resynchronize.
const EVENT_BUS_CAPACITY: usize = 1_024;

/// Comment heartbeat interval for idle connections.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// One event envelope as it travels through the bus.
#[derive(Clone, Debug)]
pub struct ServerEvent {
    /// Tenant the event belongs to; subscribers for other tenants skip it.
    pub tenant: TenantId,
    /// SSE event name (`snapshot`, `run.log`, `run.updated`, `issue.updated`,
    /// `resync`).
    pub name: String,
    /// JSON payload.
    pub data: Value,
}

/// Process-wide broadcast bus for SSE clients.
#[derive(Clone, Debug)]
pub struct EventBus {
    sender: broadcast::Sender<ServerEvent>,
}

impl Default for EventBus {
    fn default() -> Self {
        let (sender, _) = broadcast::channel(EVENT_BUS_CAPACITY);
        Self { sender }
    }
}

impl EventBus {
    /// Publishes one event; publishing without subscribers is a no-op.
    pub fn publish(&self, tenant: TenantId, name: impl Into<String>, data: Value) {
        let _ = self.sender.send(ServerEvent {
            tenant,
            name: name.into(),
            data,
        });
    }

    /// Subscribes before the snapshot query so events produced during the query
    /// are delivered after the snapshot instead of being lost.
    pub fn subscribe(&self) -> broadcast::Receiver<ServerEvent> {
        self.sender.subscribe()
    }
}

/// SSE stream for the authenticated tenant.
pub async fn events_stream(
    State(state): State<AppState>,
    Extension(tenant): Extension<TenantId>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, AppError> {
    let receiver = state.events().subscribe();
    let snapshot = snapshot(&state, tenant).await?;
    let initial = tokio_stream::once(Ok(to_event("snapshot", &snapshot)));

    let updates = BroadcastStream::new(receiver).filter_map(move |message| match message {
        Ok(event) if event.tenant == tenant => Some(Ok(to_event(&event.name, &event.data))),
        Ok(_) => None,
        Err(BroadcastStreamRecvError::Lagged(skipped)) => {
            Some(Ok(to_event("resync", &json!({ "skipped": skipped }))))
        }
    });

    Ok(Sse::new(initial.chain(updates))
        .keep_alive(KeepAlive::default().interval(HEARTBEAT_INTERVAL)))
}

async fn snapshot(state: &AppState, tenant: TenantId) -> Result<Value, AppError> {
    let issues = issue_service::list(state, tenant, ListIssuesQuery::default()).await?;
    let runs = state
        .runs
        .list(
            tenant,
            ListRunsQuery {
                issue_id: None,
                status: Some(vec!["queued".to_owned(), "running".to_owned()]),
            },
        )
        .await?;

    Ok(json!({
        "issues": issues.items,
        "runs": runs.items,
    }))
}

fn to_event(name: &str, data: &Value) -> Event {
    let payload = serde_json::to_string(data).unwrap_or_else(|_| "null".to_owned());
    Event::default().event(name).data(payload)
}
