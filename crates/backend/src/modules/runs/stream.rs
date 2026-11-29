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
use sqlx_sqlite::SqliteConnection;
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
    platform::{db, error::AppError, tenant::TenantId},
};

/// How many envelopes a slow subscriber may fall behind before it is told to
/// resynchronize.
const EVENT_BUS_CAPACITY: usize = 1_024;

/// Comment heartbeat interval for idle connections.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// How often the watcher reads the board revision looking for another process.
const EXTERNAL_WATCH_INTERVAL: Duration = Duration::from_secs(2);

/// One event envelope as it travels through the bus.
#[derive(Clone, Debug)]
pub struct ServerEvent {
    /// Tenant the event belongs to; `None` reaches every subscriber.
    pub tenant: Option<TenantId>,
    /// SSE event name (`snapshot`, `run.log`, `run.updated`, `issue.updated`,
    /// `comment.updated`, `board.changed`, `resync`).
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
        self.send(Some(tenant), name, data);
    }

    /// Publishes one event to every tenant.
    ///
    /// Only process-wide signals such as `board.changed` use this; tenant data
    /// never does.
    pub fn publish_all(&self, name: impl Into<String>, data: Value) {
        self.send(None, name, data);
    }

    fn send(&self, tenant: Option<TenantId>, name: impl Into<String>, data: Value) {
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
        Ok(event) if event.tenant.is_none() || event.tenant == Some(tenant) => {
            Some(Ok(to_event(&event.name, &event.data)))
        }
        Ok(_) => None,
        Err(BroadcastStreamRecvError::Lagged(skipped)) => {
            Some(Ok(to_event("resync", &json!({ "skipped": skipped }))))
        }
    });

    Ok(Sse::new(initial.chain(updates))
        .keep_alive(KeepAlive::default().interval(HEARTBEAT_INTERVAL)))
}

/// Watches for writes committed by another process sharing the database.
///
/// The desktop app and a standalone `server` can open the same SQLite file, but
/// the in-process bus cannot see each other's writes. Every application write
/// transaction bumps `board_revision`, so polling that row catches external
/// commits and asks connected boards to reload. Run log rows deliberately skip
/// the bump, so an agent's output does not trigger reloads.
pub fn spawn_external_watch(state: AppState) {
    tokio::spawn(async move {
        let database_url = state.config().database_url().to_owned();
        let connection = match db::open_monitor_connection(&database_url).await {
            Ok(Some(connection)) => connection,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(%error, "failed to open the board revision watcher");
                return;
            }
        };
        watch_revision(state, connection, EXTERNAL_WATCH_INTERVAL).await;
    });
}

/// Polls the board revision and publishes `board.changed` on every change.
async fn watch_revision(state: AppState, mut connection: SqliteConnection, interval: Duration) {
    let mut last = match db::board_revision(&mut connection).await {
        Ok(revision) => revision,
        Err(error) => {
            tracing::warn!(%error, "failed to read the board revision");
            return;
        }
    };
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        match db::board_revision(&mut connection).await {
            Ok(revision) if revision != last => {
                last = revision;
                state
                    .events()
                    .publish_all("board.changed", json!({ "revision": revision }));
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "failed to poll the board revision"),
        }
    }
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::{
        platform::{auth::ApiToken, config::AppConfig, db},
        test_support::{TOKEN, database_url},
    };

    async fn configured_state() -> (tempfile::TempDir, AppState, String) {
        let temp_dir = tempfile::tempdir().expect("temporary directory should be created");
        let url = database_url(&temp_dir);
        let pool = db::initialize_database(&url)
            .await
            .expect("database should initialize");
        let state = AppState::with_token(
            AppConfig::new(url.clone(), "127.0.0.1:0".parse().expect("bind address")),
            pool,
            ApiToken::from_secret(TOKEN),
        );
        (temp_dir, state, url)
    }

    #[tokio::test]
    async fn write_transactions_bump_the_board_revision() {
        let (_temp_dir, state, url) = configured_state().await;
        let mut connection = db::open_monitor_connection(&url)
            .await
            .expect("monitor connection should open")
            .expect("file database is shared with other processes");
        assert_eq!(
            db::board_revision(&mut connection)
                .await
                .expect("revision should be readable"),
            0
        );

        state
            .with_write_tx(|_| Box::pin(async { Ok::<(), AppError>(()) }))
            .await
            .expect("write should commit");
        assert_eq!(
            db::board_revision(&mut connection)
                .await
                .expect("revision should be readable"),
            1
        );

        let failed = state
            .with_write_tx(|_| {
                Box::pin(async { Err::<(), AppError>(AppError::NotFound { resource: "issue" }) })
            })
            .await;
        assert!(failed.is_err());
        assert_eq!(
            db::board_revision(&mut connection)
                .await
                .expect("revision should be readable"),
            1,
            "a rolled-back write must not bump the revision"
        );
    }

    #[tokio::test]
    async fn watcher_publishes_board_changed_for_other_connections() {
        let (_temp_dir, state, url) = configured_state().await;
        let connection = db::open_monitor_connection(&url)
            .await
            .expect("monitor connection should open")
            .expect("file database is shared with other processes");
        let mut updates = state.events().subscribe();

        let watcher = tokio::spawn(watch_revision(
            state.clone(),
            connection,
            Duration::from_millis(20),
        ));
        // Let the watcher read the starting revision before the write lands.
        tokio::time::sleep(Duration::from_millis(100)).await;

        state
            .with_write_tx(|_| Box::pin(async { Ok::<(), AppError>(()) }))
            .await
            .expect("write should commit");

        let event = tokio::time::timeout(Duration::from_secs(2), updates.recv())
            .await
            .expect("board.changed should arrive")
            .expect("bus should stay open");
        assert_eq!(event.name, "board.changed");
        assert!(event.tenant.is_none(), "process-wide events skip tenants");
        assert_eq!(event.data["revision"], json!(1));
        watcher.abort();
    }

    #[tokio::test]
    async fn broadcast_events_reach_every_tenant() {
        let bus = EventBus::default();
        let mut first = bus.subscribe();
        let mut second = bus.subscribe();

        bus.publish_all("board.changed", json!({ "revision": 4 }));

        for receiver in [&mut first, &mut second] {
            let event = receiver.recv().await.expect("event should arrive");
            assert_eq!(event.name, "board.changed");
            assert!(event.tenant.is_none());
        }
    }
}
