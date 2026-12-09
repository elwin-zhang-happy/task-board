//! Batched persistence and live broadcast for run events.
//!
//! The runtime emits events synchronously and must never block on SQLite or a
//! slow SSE subscriber, so [`RunEventStore`] only enqueues them. One writer
//! task assigns dense per-run sequence numbers, flushes batches of up to 20
//! every 50 ms, persists them, and then broadcasts the same events.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    sync::mpsc,
    time::{Instant, timeout_at},
};

use crate::{
    modules::runs::{
        event_repo::{self, NewRunEvent},
        events::{RunEvent, RunEventSink},
        stream::EventBus,
    },
    platform::{clock::now_rfc3339, db::DatabasePool, tenant::TenantId},
};

/// Events per database batch.
const DEFAULT_BATCH_MAX: usize = 20;

/// Longest time an event waits for a batch to fill.
const DEFAULT_FLUSH_INTERVAL: Duration = Duration::from_millis(50);

/// Per-run event cap; low-value events are dropped beyond it.
const DEFAULT_MAX_EVENTS: i64 = 50_000;

/// Backup pressure valve between the runtime and the writer.
const CHANNEL_CAPACITY: usize = 2_048;

/// One event on its way to the writer.
struct Pending {
    tenant: TenantId,
    run_id: String,
    event: RunEvent,
}

/// Writer tunables; tests shrink them to keep assertions fast.
#[derive(Clone, Copy, Debug)]
struct WriterOptions {
    batch_max: usize,
    flush_interval: Duration,
    max_events: i64,
}

impl Default for WriterOptions {
    fn default() -> Self {
        Self {
            batch_max: DEFAULT_BATCH_MAX,
            flush_interval: DEFAULT_FLUSH_INTERVAL,
            max_events: DEFAULT_MAX_EVENTS,
        }
    }
}

/// Event sink that persists run output and broadcasts it to SSE clients.
pub struct RunEventStore {
    sender: mpsc::Sender<Pending>,
    queue_full: AtomicBool,
}

impl RunEventStore {
    /// Starts the writer task and returns the sink.
    pub fn new(pool: DatabasePool, bus: EventBus) -> Arc<Self> {
        Self::with_options(pool, bus, WriterOptions::default())
    }

    fn with_options(pool: DatabasePool, bus: EventBus, options: WriterOptions) -> Arc<Self> {
        let (sender, receiver) = mpsc::channel(CHANNEL_CAPACITY);
        tokio::spawn(write_loop(pool, bus, receiver, options));
        Arc::new(Self {
            sender,
            queue_full: AtomicBool::new(false),
        })
    }

    #[cfg(test)]
    fn with_test_options(
        pool: DatabasePool,
        bus: EventBus,
        batch_max: usize,
        flush_interval: Duration,
        max_events: i64,
    ) -> Arc<Self> {
        Self::with_options(
            pool,
            bus,
            WriterOptions {
                batch_max,
                flush_interval,
                max_events,
            },
        )
    }
}

impl RunEventSink for RunEventStore {
    fn emit(&self, tenant: TenantId, run_id: &str, event: RunEvent) {
        let pending = Pending {
            tenant,
            run_id: run_id.to_owned(),
            event,
        };
        if let Err(error) = self.sender.try_send(pending)
            && !self.queue_full.swap(true, Ordering::Relaxed)
        {
            tracing::warn!(?error, "run event queue is full; dropping events");
        }
    }
}

async fn write_loop(
    pool: DatabasePool,
    bus: EventBus,
    mut receiver: mpsc::Receiver<Pending>,
    options: WriterOptions,
) {
    let mut sequences: HashMap<(TenantId, String), i64> = HashMap::new();
    let mut warned: HashSet<(TenantId, String)> = HashSet::new();

    loop {
        let Some(first) = receiver.recv().await else {
            return;
        };
        let mut batch = Vec::with_capacity(options.batch_max);
        batch.push(first);
        let deadline = Instant::now() + options.flush_interval;
        let mut closed = false;

        while batch.len() < options.batch_max {
            match timeout_at(deadline, receiver.recv()).await {
                Ok(Some(event)) => batch.push(event),
                Ok(None) => {
                    closed = true;
                    break;
                }
                Err(_) => break,
            }
        }

        flush(
            &pool,
            &bus,
            &mut sequences,
            &mut warned,
            batch,
            options.max_events,
        )
        .await;

        if closed {
            return;
        }
    }
}

async fn flush(
    pool: &DatabasePool,
    bus: &EventBus,
    sequences: &mut HashMap<(TenantId, String), i64>,
    warned: &mut HashSet<(TenantId, String)>,
    batch: Vec<Pending>,
    max_events: i64,
) {
    let mut groups: BTreeMap<String, (TenantId, Vec<NewRunEvent>)> = BTreeMap::new();
    let mut broadcasts: Vec<(TenantId, Value)> = Vec::with_capacity(batch.len());

    for pending in batch {
        let sequence_key = (pending.tenant, pending.run_id.clone());
        let next_seq = sequences.entry(sequence_key.clone()).or_insert(0);
        let mut kind = pending.event.kind;
        let mut payload = pending.event.payload;

        if *next_seq >= max_events && !keeps_event_after_cap(&kind) {
            if !warned.insert(sequence_key) {
                continue;
            }
            kind = "warning".to_owned();
            payload = json!({
                "message": "run event limit reached; low-value events are being dropped",
            });
        }

        *next_seq += 1;
        let seq = *next_seq;
        // Formatting only fails outside RFC 3339's year range; keep the batch
        // flowing and make the anomaly visible instead of dropping it silently.
        let created_at = now_rfc3339().unwrap_or_else(|error| {
            tracing::warn!(%error, "run event timestamp formatting failed");
            "1970-01-01T00:00:00Z".to_owned()
        });
        let serialized = serde_json::to_string(&payload).unwrap_or_else(|_| "null".to_owned());

        let group_key = pending.tenant.to_string();
        let group = groups
            .entry(group_key)
            .or_insert_with(|| (pending.tenant, Vec::new()));
        group.1.push(NewRunEvent {
            run_id: pending.run_id.clone(),
            seq,
            kind: kind.clone(),
            payload: serialized,
            created_at: created_at.clone(),
        });
        broadcasts.push((
            pending.tenant,
            json!({
                "run_id": pending.run_id,
                "seq": seq,
                "kind": kind,
                "payload": payload,
                "created_at": created_at,
            }),
        ));
    }

    for (_, (tenant, events)) in groups {
        if let Err(error) = event_repo::append_batch(pool, tenant, &events).await {
            tracing::warn!(%error, "failed to persist run events");
        }
    }

    for (tenant, data) in broadcasts {
        bus.publish(tenant, "run.log", data);
    }
}

fn keeps_event_after_cap(kind: &str) -> bool {
    matches!(kind, "result" | "warning")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::platform::{db::initialize_database, tenant::LOCAL_TENANT_ID};

    async fn test_pool() -> (tempfile::TempDir, DatabasePool) {
        let temp = tempfile::tempdir().expect("temporary directory should be created");
        let url = format!(
            "sqlite://{}",
            temp.path().join("lighthouse-task-board.db").display()
        );
        let pool = initialize_database(&url)
            .await
            .expect("database should initialize");
        seed_run(&pool, "run-1", 1).await;
        seed_run(&pool, "run-cap", 2).await;
        (temp, pool)
    }

    async fn seed_run(pool: &DatabasePool, run_id: &str, number: i64) {
        let now = "2026-11-29T00:00:00Z";
        let issue_id = format!("issue-{run_id}");
        let project_id = format!("default-{LOCAL_TENANT_ID}");
        sqlx::query::query(
            "INSERT INTO issue \
             (id, tenant_id, number, title, description, status, priority, position, revision, \
              project_id, created_at, updated_at) \
             VALUES (?, ?, ?, 'seed', '', 'backlog', 'none', 1, 0, ?, ?, ?)",
        )
        .bind(&issue_id)
        .bind(LOCAL_TENANT_ID.to_string())
        .bind(number)
        .bind(&project_id)
        .bind(now)
        .bind(now)
        .execute(pool)
        .await
        .expect("issue should be inserted");
        sqlx::query::query(
            "INSERT OR IGNORE INTO agent \
             (id, tenant_id, name, repo_path, permission_mode, timeout_secs, concurrency, \
              enabled, created_at, updated_at) \
             VALUES ('agent-1', ?, 'Seed', '/tmp', 'plan', 60, 1, 1, ?, ?)",
        )
        .bind(LOCAL_TENANT_ID.to_string())
        .bind(now)
        .bind(now)
        .execute(pool)
        .await
        .expect("agent should be inserted");
        sqlx::query::query(
            "INSERT INTO run \
             (id, tenant_id, issue_id, agent_id, status, prompt, previous_status, issue_revision, \
              created_at, updated_at) \
             VALUES (?, ?, ?, 'agent-1', 'succeeded', '', NULL, 0, ?, ?)",
        )
        .bind(run_id)
        .bind(LOCAL_TENANT_ID.to_string())
        .bind(&issue_id)
        .bind(now)
        .bind(now)
        .execute(pool)
        .await
        .expect("run should be inserted");
    }

    async fn wait_for_events(
        pool: &DatabasePool,
        run_id: &str,
        wanted: usize,
    ) -> Vec<event_repo::RunEventRow> {
        for _ in 0..200 {
            let rows =
                event_repo::list_after(pool, LOCAL_TENANT_ID, run_id, 0, event_repo::REPLAY_LIMIT)
                    .await
                    .expect("events should list");
            if rows.len() >= wanted {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("run events were not flushed");
    }

    #[tokio::test]
    async fn batches_assigns_dense_sequences_and_replays_after_a_cursor() {
        let (_temp, pool) = test_pool().await;
        let bus = EventBus::default();
        let mut subscriber = bus.subscribe();
        let store =
            RunEventStore::with_test_options(pool.clone(), bus, 3, Duration::from_millis(5), 100);

        for index in 0..7 {
            store.emit(
                LOCAL_TENANT_ID,
                "run-1",
                RunEvent {
                    kind: "assistant".to_owned(),
                    payload: json!({ "index": index }),
                },
            );
        }

        let rows = wait_for_events(&pool, "run-1", 7).await;
        let sequences: Vec<i64> = rows.iter().map(|row| row.seq).collect();
        assert_eq!(sequences, vec![1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(
            serde_json::from_str::<Value>(&rows[0].payload).expect("payload"),
            json!({ "index": 0 })
        );

        let replay =
            event_repo::list_after(&pool, LOCAL_TENANT_ID, "run-1", 5, event_repo::REPLAY_LIMIT)
                .await
                .expect("replay should list");
        assert_eq!(
            replay.iter().map(|row| row.seq).collect::<Vec<_>>(),
            vec![6, 7]
        );

        for expected in 1..=7 {
            let event = tokio::time::timeout(Duration::from_secs(1), subscriber.recv())
                .await
                .expect("broadcast should arrive")
                .expect("bus should stay open");
            assert_eq!(event.name, "run.log");
            assert_eq!(event.data["seq"], json!(expected));
        }
    }

    #[tokio::test]
    async fn the_cap_drops_low_value_events_and_keeps_the_result() {
        let (_temp, pool) = test_pool().await;
        let bus = EventBus::default();
        let store =
            RunEventStore::with_test_options(pool.clone(), bus, 2, Duration::from_millis(5), 2);

        for _ in 0..5 {
            store.emit(
                LOCAL_TENANT_ID,
                "run-cap",
                RunEvent {
                    kind: "assistant".to_owned(),
                    payload: json!({}),
                },
            );
        }
        store.emit(
            LOCAL_TENANT_ID,
            "run-cap",
            RunEvent {
                kind: "result".to_owned(),
                payload: json!({ "is_error": false }),
            },
        );

        let rows = wait_for_events(&pool, "run-cap", 4).await;
        let kinds: Vec<&str> = rows.iter().map(|row| row.kind.as_str()).collect();
        assert_eq!(kinds, vec!["assistant", "assistant", "warning", "result"]);
        assert_eq!(
            rows.iter().map(|row| row.seq).collect::<Vec<_>>(),
            vec![1, 2, 3, 4]
        );
    }

    #[test]
    fn result_events_survive_the_cap() {
        assert!(keeps_event_after_cap("result"));
        assert!(keeps_event_after_cap("warning"));
        assert!(!keeps_event_after_cap("assistant"));
        assert!(!keeps_event_after_cap("stderr"));
    }
}
