//! End-to-end synchronization convergence tests (docs/sync-implementation-plan.md M5-10).
//!
//! Every test starts a real `sync-server` on a loopback socket and two real
//! backend `AppState`s with their own SQLite files. Local configuration and
//! triggers go through the local HTTP API; synchronization goes through the
//! actual reqwest transport.

use std::{net::SocketAddr, time::Duration};

use axum::{
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use lighthouse_task_board_backend::{
    AppState,
    modules::sync::{client::SyncClient, config::DeviceKey},
    platform::{
        auth::ApiToken,
        config::AppConfig,
        db::initialize_database,
        tenant::{LOCAL_TENANT_ID, TENANT_HEADER},
    },
    router,
};
use lighthouse_task_board_sync_core::{
    hlc::Hlc,
    protocol::{Change, ChangeOp, PROTOCOL_VERSION, PushRequest},
};
use lighthouse_task_board_sync_server::test_support::TestHub;
use serde_json::{Value, json};
use sqlx::{query::query, query_scalar::query_scalar, row::Row};
use tempfile::TempDir;
use tower::ServiceExt;

const TOKEN: &str = "sync-e2e-token";

struct Device {
    _dir: TempDir,
    state: AppState,
    key: String,
}

async fn new_device() -> Device {
    let dir = tempfile::tempdir().expect("temporary directory");
    let database_url = format!(
        "sqlite://{}",
        dir.path().join("lighthouse-task-board.db").display()
    );
    let pool = initialize_database(&database_url)
        .await
        .expect("database should initialize");
    let config = AppConfig::new(database_url, SocketAddr::from(([127, 0, 0, 1], 0)));
    let state = AppState::with_token(config, pool, ApiToken::from_secret(TOKEN));
    state.sync.prepare().await.expect("sync prepare");
    Device {
        _dir: dir,
        state,
        key: String::new(),
    }
}

async fn call(
    state: &AppState,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let app = router(state.clone());
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(TENANT_HEADER, LOCAL_TENANT_ID.to_string());
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&value).expect("body serializes"))
        }
        None => Body::empty(),
    };
    let response = app
        .oneshot(builder.body(body).expect("request builds"))
        .await
        .expect("request completes");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body");
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

async fn configure(device: &mut Device, hub: &TestHub, name: &str) {
    let key = hub.key(name).to_owned();
    let (status, body) = call(
        &device.state,
        Method::PUT,
        "/api/sync/settings",
        Some(json!({
            "enabled": true,
            "server_url": hub.base_url,
            "device_name": name,
            "key": key,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "configure {name}: {body}");
    device.key = key;
    // Stop the background worker so every round in the test is explicit.
    device.state.sync.shutdown().await;
}

async fn run(device: &Device) -> Value {
    let (status, body) = call(&device.state, Method::POST, "/api/sync/run", None).await;
    assert_eq!(status, StatusCode::OK, "run: {body}");
    body
}

async fn run_ok(device: &Device) -> Value {
    let body = run(device).await;
    assert_eq!(body["status"], "idle", "run failed: {body}");
    body
}

async fn create_issue(device: &Device, title: &str) -> Value {
    create_issue_with_labels(device, title, &[]).await
}

async fn create_issue_with_labels(device: &Device, title: &str, labels: &[&str]) -> Value {
    let (status, body) = call(
        &device.state,
        Method::POST,
        "/api/issues",
        Some(json!({ "title": title, "label_ids": labels })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create issue: {body}");
    body
}

async fn create_label(device: &Device, name: &str) -> Value {
    let (status, body) = call(
        &device.state,
        Method::POST,
        "/api/labels",
        Some(json!({ "name": name, "color": "#123456" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create label: {body}");
    body
}

async fn create_comment(device: &Device, issue_id: &str, body_text: &str) -> Value {
    create_reply(device, issue_id, None, body_text).await
}

async fn create_reply(
    device: &Device,
    issue_id: &str,
    parent_id: Option<&str>,
    body_text: &str,
) -> Value {
    let (status, body) = call(
        &device.state,
        Method::POST,
        &format!("/api/issues/{issue_id}/comments"),
        Some(json!({ "body": body_text, "parent_id": parent_id })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create comment: {body}");
    body
}

async fn get_issue(device: &Device, id: &str) -> Value {
    let (status, body) = call(
        &device.state,
        Method::GET,
        &format!("/api/issues/{id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "get issue: {body}");
    body
}

async fn patch_issue(device: &Device, id: &str, body: Value) {
    let (status, response) = call(
        &device.state,
        Method::PATCH,
        &format!("/api/issues/{id}"),
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "patch issue: {response}");
}

async fn move_issue(device: &Device, id: &str, status: &str) {
    let (code, response) = call(
        &device.state,
        Method::POST,
        &format!("/api/issues/{id}/move"),
        Some(json!({ "status": status })),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "move issue: {response}");
}

async fn delete_comment(device: &Device, id: &str) {
    let (status, response) = call(
        &device.state,
        Method::DELETE,
        &format!("/api/comments/{id}"),
        None,
    )
    .await;
    assert!(status.is_success(), "delete comment {status}: {response}");
}

async fn delete_label(device: &Device, id: &str) {
    let (status, response) = call(
        &device.state,
        Method::DELETE,
        &format!("/api/labels/{id}"),
        None,
    )
    .await;
    assert!(status.is_success(), "delete label {status}: {response}");
}

fn normalized_issue(issue: &Value) -> Value {
    let mut labels: Vec<String> = issue["labels"]
        .as_array()
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| label["id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    labels.sort();
    json!({
        "id": issue["id"],
        "number": issue["number"],
        "title": issue["title"],
        "description": issue["description"],
        "status": issue["status"],
        "priority": issue["priority"],
        "due_date": issue["due_date"],
        "position": issue["position"],
        "parent_id": issue["parent_id"],
        "project_id": issue["project_id"],
        "archived_at": issue["archived_at"],
        "labels": labels,
        "created_at": issue["created_at"],
    })
}

async fn normalized_issues(device: &Device) -> Vec<Value> {
    let (status, body) = call(
        &device.state,
        Method::GET,
        "/api/issues?include_archived=true&limit=2000",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "list issues: {body}");
    let mut issues = body["items"]
        .as_array()
        .expect("issue list")
        .iter()
        .map(normalized_issue)
        .collect::<Vec<_>>();
    issues.sort_by_key(|issue| issue["id"].as_str().unwrap_or_default().to_owned());
    issues
}

async fn assert_issues_match(a: &Device, b: &Device) {
    let left = normalized_issues(a).await;
    let right = normalized_issues(b).await;
    assert_eq!(left, right, "devices did not converge");
}

async fn paired() -> (TestHub, Device, Device) {
    let hub = TestHub::start().await;
    let mut a = new_device().await;
    let label = create_label(&a, "seed").await;
    let label_id = label["id"].as_str().expect("label id");
    let seed = create_issue_with_labels(&a, "Seed card", &[label_id]).await;
    let seed_id = seed["id"].as_str().expect("seed id").to_owned();
    let _comment = create_comment(&a, &seed_id, "seed comment").await;
    configure(&mut a, &hub, "test-device-a").await;

    let bootstrap_state = run(&a).await;
    assert_eq!(
        bootstrap_state["status"], "needs_bootstrap",
        "seed device should ask for bootstrap: {bootstrap_state}"
    );
    let (status, body) = call(&a.state, Method::POST, "/api/sync/bootstrap", None).await;
    assert_eq!(status, StatusCode::OK, "bootstrap: {body}");
    assert_eq!(body["status"], "bootstrapped");

    let mut b = new_device().await;
    configure(&mut b, &hub, "test-device-b").await;
    let restore_state = run(&b).await;
    assert_eq!(
        restore_state["status"], "needs_restore",
        "empty device should ask for restore: {restore_state}"
    );
    let (status, body) = call(&b.state, Method::POST, "/api/sync/restore", None).await;
    assert_eq!(status, StatusCode::OK, "restore: {body}");
    assert_eq!(body["status"], "restored");

    assert_issues_match(&a, &b).await;
    assert_labels_match(&a, &b).await;
    assert_comments_match(&a, &b, &seed_id).await;
    (hub, a, b)
}

async fn normalized_labels(device: &Device) -> Vec<Value> {
    let (status, body) = call(&device.state, Method::GET, "/api/labels", None).await;
    assert_eq!(status, StatusCode::OK, "list labels: {body}");
    let mut labels = body["items"]
        .as_array()
        .expect("label list")
        .iter()
        .map(|label| {
            json!({
                "id": label["id"],
                "name": label["name"],
                "color": label["color"],
            })
        })
        .collect::<Vec<_>>();
    labels.sort_by_key(|label| label["id"].as_str().unwrap_or_default().to_owned());
    labels
}

async fn assert_labels_match(a: &Device, b: &Device) {
    assert_eq!(normalized_labels(a).await, normalized_labels(b).await);
}

async fn normalized_comments(device: &Device, issue_id: &str) -> Vec<Value> {
    let (status, body) = call(
        &device.state,
        Method::GET,
        &format!("/api/issues/{issue_id}/comments"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "list comments: {body}");
    let mut comments = body["items"]
        .as_array()
        .expect("comment list")
        .iter()
        .map(|comment| {
            json!({
                "id": comment["id"],
                "issue_id": comment["issue_id"],
                "parent_id": comment["parent_id"],
                "author_type": comment["author_type"],
                "author_name": comment["author_name"],
                "body": comment["body"],
                "metadata": comment["metadata"],
                "created_at": comment["created_at"],
            })
        })
        .collect::<Vec<_>>();
    comments.sort_by_key(|comment| comment["id"].as_str().unwrap_or_default().to_owned());
    comments
}

async fn assert_comments_match(a: &Device, b: &Device, issue_id: &str) {
    assert_eq!(
        normalized_comments(a, issue_id).await,
        normalized_comments(b, issue_id).await
    );
}

async fn comments(device: &Device, issue_id: &str) -> Vec<Value> {
    normalized_comments(device, issue_id).await
}

#[tokio::test]
async fn a1_seed_bootstrap_and_empty_device_restore() {
    let (hub, a, b) = paired().await;

    // A duplicate bootstrap is rejected because the workspace is initialized.
    let (status, body) = call(&a.state, Method::POST, "/api/sync/bootstrap", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "duplicate bootstrap: {body}");
    assert_eq!(body["error"]["code"], "workspace_initialized");

    // Both sides settle into idle without changing anything else.
    run_ok(&a).await;
    run_ok(&b).await;
    assert_issues_match(&a, &b).await;
    assert_labels_match(&a, &b).await;
    hub.shutdown().await;
}

#[tokio::test]
async fn a2_new_card_reaches_the_other_device_with_the_same_fields() {
    let (hub, a, b) = paired().await;
    let issue = create_issue(&a, "From A").await;
    let id = issue["id"].as_str().expect("id").to_owned();
    let number = issue["number"].as_i64().expect("number");

    run_ok(&a).await;
    let mut receiver = b.state.events().subscribe();
    run_ok(&b).await;

    let seen = get_issue(&b, &id).await;
    assert_eq!(seen["number"], number);
    assert_eq!(seen["title"], "From A");
    assert_eq!(seen["description"], "");
    assert_issues_match(&a, &b).await;

    let mut board_changes = 0;
    while let Ok(event) = receiver.try_recv() {
        if event.name == "board.changed" {
            board_changes += 1;
        }
    }
    assert_eq!(
        board_changes, 1,
        "one applied page must publish exactly one board.changed"
    );
    hub.shutdown().await;
}

#[tokio::test]
async fn a3_concurrent_edits_on_different_fields_are_both_kept() {
    let (hub, a, b) = paired().await;
    let issue = create_issue(&a, "Shared card").await;
    let id = issue["id"].as_str().expect("id").to_owned();
    run_ok(&a).await;
    run_ok(&b).await;

    patch_issue(&a, &id, json!({ "description": "description by A" })).await;
    run_ok(&a).await;

    move_issue(&b, &id, "in_progress").await;
    run_ok(&b).await;
    run_ok(&a).await;

    for device in [&a, &b] {
        let issue = get_issue(device, &id).await;
        assert_eq!(issue["description"], "description by A");
        assert_eq!(issue["status"], "in_progress");
    }
    assert_issues_match(&a, &b).await;
    hub.shutdown().await;
}

#[tokio::test]
async fn a4_same_field_uses_hlc_and_records_the_loser_conflict() {
    let (hub, a, b) = paired().await;
    let issue = create_issue(&a, "Original").await;
    let id = issue["id"].as_str().expect("id").to_owned();
    run_ok(&a).await;
    run_ok(&b).await;

    // A captures its edit early, then stays offline while B publishes a newer
    // title. A's later push is rejected and records the conflict.
    patch_issue(&a, &id, json!({ "title": "A title" })).await;
    let captured = a.state.sync.capture().await.expect("capture A");
    assert!(captured >= 1, "A's title edit should be captured");
    tokio::time::sleep(Duration::from_millis(20)).await;

    patch_issue(&b, &id, json!({ "title": "B title" })).await;
    run_ok(&b).await;
    run_ok(&a).await;

    for device in [&a, &b] {
        assert_eq!(get_issue(device, &id).await["title"], "B title");
    }
    let (_, conflicts) = call(&a.state, Method::GET, "/api/sync/conflicts", None).await;
    assert!(
        conflicts["items"]
            .as_array()
            .expect("items")
            .iter()
            .any(|conflict| {
                conflict["entity_id"] == id.as_str()
                    && conflict["field"] == "title"
                    && conflict["winner"] == "remote"
            }),
        "loser should record a title conflict: {conflicts}"
    );
    let (_, b_conflicts) = call(&b.state, Method::GET, "/api/sync/conflicts", None).await;
    assert_eq!(b_conflicts["total"], 0, "{b_conflicts}");
    assert_issues_match(&a, &b).await;
    hub.shutdown().await;
}

#[tokio::test]
async fn a5_offline_cards_use_disjoint_number_blocks() {
    let (hub, a, b) = paired().await;
    let mut numbers = Vec::new();
    for title in ["A1", "A2", "A3"] {
        numbers.push(
            create_issue(&a, title).await["number"]
                .as_i64()
                .expect("number"),
        );
    }
    for title in ["B1", "B2"] {
        numbers.push(
            create_issue(&b, title).await["number"]
                .as_i64()
                .expect("number"),
        );
    }
    let unique = numbers.iter().collect::<std::collections::HashSet<_>>();
    assert_eq!(
        unique.len(),
        numbers.len(),
        "numbers must be unique: {numbers:?}"
    );

    run_ok(&a).await;
    run_ok(&b).await;
    run_ok(&a).await;

    assert_issues_match(&a, &b).await;
    let issues = normalized_issues(&a).await;
    assert_eq!(issues.len(), 6, "seed + five offline cards");
    for number in numbers {
        assert!(
            issues.iter().any(|issue| issue["number"] == number),
            "missing number {number}"
        );
    }
    hub.shutdown().await;
}

#[tokio::test]
async fn a6_concurrent_label_delete_wins_and_drops_the_reference() {
    let (hub, a, b) = paired().await;
    let label = create_label(&a, "racing").await;
    let label_id = label["id"].as_str().expect("label id").to_owned();
    let issue = create_issue(&a, "Label race").await;
    let id = issue["id"].as_str().expect("id").to_owned();
    run_ok(&a).await;
    run_ok(&b).await;

    // A deletes the label first; B concurrently attaches it to a card.
    delete_label(&a, &label_id).await;
    run_ok(&a).await;
    patch_issue(&b, &id, json!({ "label_ids": [label_id] })).await;
    run_ok(&b).await;
    run_ok(&a).await;

    // A rescued the reference to an empty set and recorded a conflict.
    let (_, conflicts) = call(&a.state, Method::GET, "/api/sync/conflicts", None).await;
    assert!(
        conflicts["total"].as_i64().unwrap_or_default() >= 1,
        "missing reference should be recorded: {conflicts}"
    );

    run_ok(&a).await;
    run_ok(&b).await;
    for device in [&a, &b] {
        assert_eq!(
            get_issue(device, &id).await["labels"]
                .as_array()
                .expect("labels")
                .len(),
            0
        );
        let (_, labels) = call(&device.state, Method::GET, "/api/labels", None).await;
        assert!(
            labels["items"]
                .as_array()
                .expect("labels")
                .iter()
                .all(|label| label["id"] != label_id.as_str())
        );
    }
    let next = create_issue(&a, "After label race").await;
    let next_id = next["id"].as_str().expect("id").to_owned();
    run_ok(&a).await;
    run_ok(&b).await;
    assert_eq!(get_issue(&b, &next_id).await["title"], "After label race");
    assert_issues_match(&a, &b).await;
    hub.shutdown().await;
}

#[tokio::test]
async fn a7_concurrent_comment_reply_is_removed_by_the_terminal_delete() {
    let (hub, a, b) = paired().await;
    let issue = create_issue(&a, "Comment race").await;
    let issue_id = issue["id"].as_str().expect("id").to_owned();
    let root = create_comment(&a, &issue_id, "root").await;
    let root_id = root["id"].as_str().expect("comment id").to_owned();
    run_ok(&a).await;
    run_ok(&b).await;

    // A deletes the root while B replies to it offline.
    delete_comment(&a, &root_id).await;
    run_ok(&a).await;
    let _reply = create_reply(&b, &issue_id, Some(&root_id), "reply").await;
    run_ok(&b).await;
    run_ok(&a).await;
    run_ok(&b).await;
    // A pulled the reply as a root comment (its parent was already deleted);
    // B's tombstone push now removes it on A as well.
    run_ok(&a).await;

    let a_comments = comments(&a, &issue_id).await;
    let b_comments = comments(&b, &issue_id).await;
    assert!(
        a_comments.is_empty(),
        "A root delete is terminal: {a_comments:?}"
    );
    assert!(
        b_comments.is_empty(),
        "B root delete is terminal: {b_comments:?}"
    );
    let next = create_issue(&a, "After comment race").await;
    let next_id = next["id"].as_str().expect("id").to_owned();
    run_ok(&a).await;
    run_ok(&b).await;
    assert_eq!(get_issue(&b, &next_id).await["title"], "After comment race");
    assert_issues_match(&a, &b).await;
    hub.shutdown().await;
}

#[tokio::test]
async fn a8_duplicate_push_is_idempotent_and_clears_the_outbox() {
    let (hub, a, _b) = paired().await;
    create_issue(&a, "Duplicate me").await;
    let captured = a.state.sync.capture().await.expect("capture");
    assert!(captured >= 1, "expected captured changes");

    let rows = query(
        "SELECT op_id, entity_type, entity_id, op, payload, field_hlcs, hlc \
         FROM sync_outbox ORDER BY seq",
    )
    .fetch_all(&a.state.pool)
    .await
    .expect("outbox rows");
    let changes = rows
        .iter()
        .map(|row| {
            let entity_type = match row.get::<String, _>("entity_type").as_str() {
                "project" => lighthouse_task_board_sync_core::protocol::EntityType::Project,
                "label" => lighthouse_task_board_sync_core::protocol::EntityType::Label,
                "issue" => lighthouse_task_board_sync_core::protocol::EntityType::Issue,
                "comment" => lighthouse_task_board_sync_core::protocol::EntityType::Comment,
                "activity" => lighthouse_task_board_sync_core::protocol::EntityType::Activity,
                other => panic!("unexpected entity type {other}"),
            };
            let op = match row.get::<String, _>("op").as_str() {
                "upsert" => ChangeOp::Upsert,
                other => panic!("unexpected op {other}"),
            };
            let payload: Option<String> = row.get("payload");
            Change {
                seq: None,
                device_id: None,
                op_id: uuid::Uuid::parse_str(&row.get::<String, _>("op_id")).expect("op id"),
                entity_type,
                entity_id: row.get("entity_id"),
                op,
                hlc: row.get::<String, _>("hlc").parse::<Hlc>().expect("hlc"),
                payload: payload.map(|text| serde_json::from_str(&text).expect("payload")),
                field_hlcs: serde_json::from_str(&row.get::<String, _>("field_hlcs"))
                    .expect("field hlcs"),
                received_at: None,
            }
        })
        .collect::<Vec<_>>();

    let key = DeviceKey::parse(&a.key).expect("device key");
    let client = SyncClient::new(&hub.base_url, &key).expect("client");
    let request = PushRequest {
        protocol: PROTOCOL_VERSION,
        base_cursor: Some(0),
        changes: changes.clone(),
    };
    let first = client.push(&request).await.expect("first push");
    assert_eq!(first.accepted.len(), changes.len());
    let before = client.info().await.expect("info").counts.changes;

    let second = client.push(&request).await.expect("second push");
    assert_eq!(second.accepted.len(), changes.len());
    let after = client.info().await.expect("info").counts.changes;
    assert_eq!(before, after, "a duplicate push must not append changes");

    run_ok(&a).await;
    let outbox: i64 = query_scalar("SELECT COUNT(*) FROM sync_outbox")
        .fetch_one(&a.state.pool)
        .await
        .expect("outbox count");
    assert_eq!(outbox, 0);
    hub.shutdown().await;
}

#[tokio::test]
async fn a9_pruned_history_requires_restore() {
    let (hub, a, b) = paired().await;
    run_ok(&a).await;
    run_ok(&b).await;
    create_issue(&a, "Before prune").await;
    run_ok(&a).await;

    query("UPDATE sync_meta SET value = '1' WHERE key = 'last_pull_cursor'")
        .execute(&b.state.pool)
        .await
        .expect("rewind cursor");
    let mut conn = hub.pool.acquire().await.expect("server connection");
    query("DELETE FROM change WHERE seq <= 2")
        .execute(&mut *conn)
        .await
        .expect("prune changes");
    query(
        "INSERT INTO meta (key, value) VALUES ('pruned_through', '2') \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .execute(&mut *conn)
    .await
    .expect("set pruned_through");
    drop(conn);

    let summary = run(&b).await;
    assert_eq!(summary["status"], "reset_required", "{summary}");

    let (status, body) = call(&b.state, Method::POST, "/api/sync/restore", None).await;
    assert_eq!(status, StatusCode::OK, "restore: {body}");
    assert_eq!(body["status"], "restored");
    assert_issues_match(&a, &b).await;
    hub.shutdown().await;
}

#[tokio::test]
async fn a10_revoked_key_only_stops_the_revoked_device() {
    let (hub, a, b) = paired().await;
    lighthouse_task_board_sync_server::admin::revoke_key(hub.data_dir(), "test-device-b")
        .await
        .expect("revoke B");

    let summary = run(&b).await;
    assert_eq!(summary["status"], "auth_failed", "{summary}");
    let (_, status) = call(&b.state, Method::GET, "/api/sync/status", None).await;
    assert_eq!(status["state"], "auth_failed");

    let issue = create_issue(&a, "A still syncs").await;
    let id = issue["id"].as_str().expect("id").to_owned();
    run_ok(&a).await;
    assert_eq!(get_issue(&a, &id).await["title"], "A still syncs");
    hub.shutdown().await;
}

#[tokio::test]
async fn a11_a_skewed_clock_still_converges() {
    let (hub, a, b) = paired().await;
    let (_, settings) = call(&b.state, Method::GET, "/api/sync/settings", None).await;
    let device_id = settings["device_id"]
        .as_str()
        .expect("device id")
        .to_owned();
    let future_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as u64
        + 3_600_000;
    let future = format!("{future_ms:016x}-0000-{device_id}");
    query(
        "INSERT INTO sync_meta (key, value) VALUES ('last_hlc', ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(&future)
    .execute(&b.state.pool)
    .await
    .expect("seed future HLC");

    let issue = create_issue(&b, "Skewed clock").await;
    let id = issue["id"].as_str().expect("id").to_owned();
    run_ok(&b).await;
    run_ok(&a).await;

    assert_eq!(get_issue(&a, &id).await["title"], "Skewed clock");
    assert_issues_match(&a, &b).await;
    let last_hlc: String = query_scalar("SELECT value FROM sync_meta WHERE key = 'last_hlc'")
        .fetch_one(&a.state.pool)
        .await
        .expect("last hlc");
    assert!(
        last_hlc.parse::<Hlc>().expect("hlc").physical_ms >= future_ms,
        "A must advance its clock past the observed future HLC"
    );
    hub.shutdown().await;
}

/// M6-01: a live SSE stream wakes the idle worker so remote writes show up
/// within a couple of seconds without any manual run or polling interval hit.
#[tokio::test]
async fn m6_sse_notification_pulls_remote_changes_quickly() {
    let (hub, a, b) = paired().await;

    b.state.sync.start().await;
    let connected = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (_, status) = call(&b.state, Method::GET, "/api/sync/status", None).await;
            if status["sse_connected"] == true {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(connected.is_ok(), "device B should connect its SSE stream");

    let issue = create_issue(&a, "SSE card").await;
    let id = issue["id"].as_str().expect("id").to_owned();
    run_ok(&a).await;

    let started = std::time::Instant::now();
    let seen = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let (status, body) =
                call(&b.state, Method::GET, &format!("/api/issues/{id}"), None).await;
            if status == StatusCode::OK && body["title"] == "SSE card" {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("SSE should deliver the change without waiting for a poll tick");
    assert_eq!(seen["title"], "SSE card");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "SSE delivery took {:?}, expected under two seconds",
        started.elapsed()
    );

    b.state.sync.shutdown().await;
    hub.shutdown().await;
}

/// A12: a 10k-card seed device bootstraps and an empty device restores the
/// snapshot without buffering the whole workspace in memory.
#[tokio::test]
async fn a12_ten_thousand_cards_snapshot_roundtrip() {
    let hub = TestHub::start().await;
    let mut a = new_device().await;

    // Seed the local tables directly; bootstrap reads them like any board data.
    let tenant = LOCAL_TENANT_ID.to_string();
    query(
        "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 10000) \
         INSERT INTO issue \
           (id, tenant_id, number, title, description, status, priority, position, revision, \
            created_at, updated_at, project_id) \
         SELECT 'bulk-' || n, ?, n, 'Bulk card ' || n, '', 'todo', 'none', n, 0, \
                '2026-12-11T00:00:00Z', '2026-12-11T00:00:00Z', 'default-' || ? FROM seq",
    )
    .bind(&tenant)
    .bind(&tenant)
    .execute(&a.state.pool)
    .await
    .expect("bulk seed");

    configure(&mut a, &hub, "test-device-a").await;
    let started = std::time::Instant::now();
    let (status, body) = call(&a.state, Method::POST, "/api/sync/bootstrap", None).await;
    assert_eq!(status, StatusCode::OK, "bootstrap: {body}");
    assert_eq!(
        body["applied"].as_i64(),
        Some(10_001),
        "10k cards + default project"
    );

    let mut b = new_device().await;
    configure(&mut b, &hub, "test-device-b").await;
    let (status, body) = call(&b.state, Method::POST, "/api/sync/restore", None).await;
    assert_eq!(status, StatusCode::OK, "restore: {body}");
    assert_eq!(body["applied"].as_i64(), Some(10_001));

    let count: i64 = query_scalar("SELECT COUNT(*) FROM issue")
        .fetch_one(&b.state.pool)
        .await
        .expect("issue count");
    assert_eq!(count, 10_000);
    let (status, card) = call(&b.state, Method::GET, "/api/issues/bulk-9999", None).await;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(card["title"], "Bulk card 9999");
    assert!(
        started.elapsed() < Duration::from_secs(180),
        "10k snapshot roundtrip took {:?}",
        started.elapsed()
    );

    hub.shutdown().await;
}
