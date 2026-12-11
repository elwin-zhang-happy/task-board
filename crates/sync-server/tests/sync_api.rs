//! End-to-end HTTP tests for the M3 sync data plane (push/pull/ack/entity,
//! numbers, snapshot, bootstrap, SSE, pruning, limits) over the real router.

use std::{sync::Arc, time::Duration};

use lighthouse_task_board_sync_core::{
    hlc::Hlc,
    protocol::{Change, ChangeOp, EntityType, PROTOCOL_VERSION, PushRequest},
};
use lighthouse_task_board_sync_server::{
    maintenance,
    store::{changes, devices, meta},
    test_support::TestHub,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use uuid::Uuid;

const INFO: &str = "/api/sync/info";
const PUSH: &str = "/api/sync/push";
const PULL: &str = "/api/sync/pull";
const ACK: &str = "/api/sync/ack";
const ENTITY: &str = "/api/sync/entity";
const RESERVE: &str = "/api/sync/numbers/reserve";
const SNAPSHOT: &str = "/api/sync/snapshot";
const BOOTSTRAP: &str = "/api/sync/bootstrap";
const EVENTS: &str = "/api/sync/events";

fn error_code(body: &Value) -> &str {
    body["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("missing error code in {body}"))
}

fn project_document(id: &str, name: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "color": "#64748b",
        "created_at": "2026-12-09T00:00:00Z"
    })
}

fn label_document(id: &str, name: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "color": "#EF4444",
        "created_at": "2026-12-09T00:00:00Z"
    })
}

fn issue_document(id: &str, number: u64, title: &str) -> Value {
    json!({
        "id": id,
        "number": number,
        "title": title,
        "description": "description",
        "status": "todo",
        "priority": "none",
        "due_date": null,
        "position": 1024.0,
        "parent_id": null,
        "project_id": "project-1",
        "archived_at": null,
        "label_ids": [],
        "created_at": "2026-12-09T00:00:00Z"
    })
}

fn comment_document(id: &str, issue_id: &str) -> Value {
    json!({
        "id": id,
        "issue_id": issue_id,
        "parent_id": null,
        "author_type": "user",
        "author_name": null,
        "body": "body",
        "metadata": null,
        "created_at": "2026-12-09T00:00:00Z"
    })
}

fn activity_document(id: &str, issue_id: &str) -> Value {
    json!({
        "id": id,
        "issue_id": issue_id,
        "kind": "created",
        "payload": "{}",
        "created_at": "2026-12-09T00:00:00Z"
    })
}

fn change(
    op_id: Uuid,
    entity_type: EntityType,
    entity_id: &str,
    op: ChangeOp,
    hlc: Hlc,
    payload: Option<Value>,
    fields: &[&str],
) -> Change {
    Change {
        seq: None,
        device_id: None,
        op_id,
        entity_type,
        entity_id: entity_id.to_owned(),
        op,
        hlc,
        payload,
        field_hlcs: fields
            .iter()
            .map(|field| ((*field).to_owned(), hlc))
            .collect(),
        received_at: None,
    }
}

async fn push(hub: &TestHub, key: &str, base_cursor: Option<u64>, changes: Vec<Change>) -> Value {
    let body = serde_json::to_string(&PushRequest {
        protocol: PROTOCOL_VERSION,
        base_cursor,
        changes,
    })
    .unwrap();
    let response = hub.request("POST", PUSH, Some(key), Some(&body)).await;
    assert_eq!(
        response.status,
        200,
        "push failed: {}",
        String::from_utf8_lossy(&response.body)
    );
    response.json()
}

async fn reserve(hub: &TestHub, key: &str, count: u32) -> Value {
    let body = json!({"reservation_id": Uuid::now_v7(), "count": count}).to_string();
    let response = hub.request("POST", RESERVE, Some(key), Some(&body)).await;
    assert_eq!(
        response.status,
        200,
        "reserve failed: {}",
        String::from_utf8_lossy(&response.body)
    );
    response.json()
}

async fn acknowledge(
    hub: &TestHub,
    key: &str,
    cursor: u64,
) -> lighthouse_task_board_sync_server::test_support::TestResponse {
    hub.request(
        "POST",
        ACK,
        Some(key),
        Some(&json!({"cursor": cursor}).to_string()),
    )
    .await
}

fn snapshot_lines(
    response: &lighthouse_task_board_sync_server::test_support::TestResponse,
) -> Vec<Value> {
    let text = std::str::from_utf8(&response.body).expect("snapshot is UTF-8");
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("snapshot line is JSON"))
        .collect()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[tokio::test]
async fn full_flow_health_info_reserve_push_pull_ack_snapshot() {
    let hub = TestHub::start().await;
    let device = hub.keys[0].clone();

    assert_eq!(hub.get("/api/health", None).await.status, 200);

    let info = hub.get(INFO, Some(&device.key)).await;
    assert_eq!(info.status, 200);
    assert_eq!(info.json()["workspace"]["initialized"], false);

    let reservation = reserve(&hub, &device.key, 10).await;
    assert_eq!(reservation["start"], 1);
    assert_eq!(reservation["end"], 10);
    assert_eq!(reservation["next"], 11);

    let published = push(
        &hub,
        &device.key,
        Some(0),
        vec![change(
            Uuid::now_v7(),
            EntityType::Issue,
            "issue-1",
            ChangeOp::Upsert,
            Hlc::new(1_000, 0, device.id),
            Some(issue_document("issue-1", 1, "First")),
            &["title"],
        )],
    )
    .await;
    assert_eq!(published["cursor"], 1);
    assert_eq!(published["accepted"].as_array().unwrap().len(), 1);
    assert!(published["rejected"].as_array().unwrap().is_empty());

    let pulled = hub.get(&format!("{PULL}?since=0"), Some(&device.key)).await;
    assert_eq!(pulled.status, 200);
    let pulled = pulled.json();
    assert_eq!(pulled["next_cursor"], 1);
    assert_eq!(pulled["latest_cursor"], 1);
    assert_eq!(pulled["has_more"], false);
    assert_eq!(pulled["pruned_through"], 0);
    let page = pulled["changes"].as_array().unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0]["seq"], 1);
    assert_eq!(page[0]["device_id"], device.id.to_string());
    assert_eq!(page[0]["payload"]["title"], "First");
    assert!(page[0]["received_at"].is_string());

    let acked = hub
        .request(
            "POST",
            ACK,
            Some(&device.key),
            Some(&json!({"cursor": 1}).to_string()),
        )
        .await;
    assert_eq!(acked.status, 200);
    assert_eq!(acked.json()["latest"], 1);

    let snapshot = hub.get(SNAPSHOT, Some(&device.key)).await;
    assert_eq!(snapshot.status, 200);
    assert_eq!(
        snapshot.headers.get("content-type").map(String::as_str),
        Some("application/x-ndjson")
    );
    let lines = snapshot_lines(&snapshot);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["type"], "entity");
    assert_eq!(lines[0]["entity_type"], "issue");
    assert_eq!(lines[0]["payload"]["number"], 1);
    assert_eq!(
        lines[1],
        json!({"type": "end", "cursor": 1, "next_number": 11})
    );

    let info = hub.get(INFO, Some(&device.key)).await.json();
    assert_eq!(info["workspace"]["initialized"], true);
    assert_eq!(info["counts"]["changes"], 1);
    assert_eq!(info["counts"]["entities"], 1);

    hub.shutdown().await;
}

#[tokio::test]
async fn push_is_idempotent_per_op_id() {
    let hub = TestHub::start().await;
    let device = hub.keys[0].clone();
    let operation = change(
        Uuid::now_v7(),
        EntityType::Label,
        "label-1",
        ChangeOp::Upsert,
        Hlc::new(10, 0, device.id),
        Some(label_document("label-1", "bug")),
        &["name"],
    );

    let first = push(&hub, &device.key, None, vec![operation.clone()]).await;
    assert_eq!(first["cursor"], 1);
    assert_eq!(first["accepted"].as_array().unwrap().len(), 1);

    let repeated = push(&hub, &device.key, None, vec![operation]).await;
    assert_eq!(repeated["cursor"], 1);
    assert_eq!(repeated["accepted"].as_array().unwrap().len(), 1);

    let info = hub.get(INFO, Some(&device.key)).await.json();
    assert_eq!(info["counts"]["changes"], 1);
    assert_eq!(info["counts"]["entities"], 1);

    hub.shutdown().await;
}

#[tokio::test]
async fn push_applies_field_merge_and_reports_stale_deleted_and_invalid() {
    let hub = TestHub::start().await;
    let device = hub.keys[0].clone();
    let other = hub.keys[1].clone();
    let key = &device.key;

    let project = |op_id, hlc: Hlc, name: &str| {
        change(
            op_id,
            EntityType::Project,
            "project-1",
            ChangeOp::Upsert,
            hlc,
            Some(project_document("project-1", name)),
            &[],
        )
    };

    let created = push(
        &hub,
        key,
        None,
        vec![project(
            Uuid::now_v7(),
            Hlc::new(100, 0, device.id),
            "Default",
        )],
    )
    .await;
    assert_eq!(created["accepted"].as_array().unwrap().len(), 1);

    let stale = push(
        &hub,
        key,
        None,
        vec![project(Uuid::now_v7(), Hlc::new(50, 0, device.id), "Older")],
    )
    .await;
    let rejection = &stale["rejected"][0];
    assert_eq!(rejection["code"], "stale");
    assert_eq!(rejection["current"]["payload"]["name"], "Default");

    let equal = push(
        &hub,
        key,
        None,
        vec![project(
            Uuid::now_v7(),
            Hlc::new(100, 0, device.id),
            "Equal",
        )],
    )
    .await;
    assert_eq!(equal["accepted"].as_array().unwrap().len(), 1);
    assert!(equal["rejected"].as_array().unwrap().is_empty());
    let changes_count = hub.get(INFO, Some(key)).await.json()["counts"]["changes"].clone();
    assert_eq!(
        changes_count, 1,
        "an equal-HLC replay must not append a change"
    );

    reserve(&hub, key, 10).await;
    push(
        &hub,
        key,
        None,
        vec![change(
            Uuid::now_v7(),
            EntityType::Issue,
            "issue-1",
            ChangeOp::Upsert,
            Hlc::new(200, 0, device.id),
            Some(issue_document("issue-1", 1, "A")),
            &["title", "description", "status"],
        )],
    )
    .await;

    let mut updated_document = issue_document("issue-1", 1, "B");
    updated_document["description"] = json!("description-2");
    updated_document["status"] = json!("done");
    let update = Change {
        seq: None,
        device_id: None,
        op_id: Uuid::now_v7(),
        entity_type: EntityType::Issue,
        entity_id: "issue-1".to_owned(),
        op: ChangeOp::Upsert,
        hlc: Hlc::new(250, 0, device.id),
        payload: Some(updated_document),
        field_hlcs: [
            ("title".to_owned(), Hlc::new(150, 0, device.id)),
            ("description".to_owned(), Hlc::new(200, 0, device.id)),
            ("status".to_owned(), Hlc::new(250, 0, device.id)),
        ]
        .into_iter()
        .collect(),
        received_at: None,
    };
    let update_response = push(&hub, key, None, vec![update]).await;
    assert_eq!(update_response["accepted"].as_array().unwrap().len(), 1);

    let entity = hub
        .get(
            &format!("{ENTITY}?entity_type=issue&entity_id=issue-1"),
            Some(key),
        )
        .await
        .json();
    assert_eq!(entity["payload"]["title"], "A");
    assert_eq!(entity["payload"]["description"], "description");
    assert_eq!(entity["payload"]["status"], "done");

    let all_old = Change {
        seq: None,
        device_id: None,
        op_id: Uuid::now_v7(),
        entity_type: EntityType::Issue,
        entity_id: "issue-1".to_owned(),
        op: ChangeOp::Upsert,
        hlc: Hlc::new(120, 0, device.id),
        payload: Some(issue_document("issue-1", 1, "Old")),
        field_hlcs: [("title".to_owned(), Hlc::new(120, 0, device.id))]
            .into_iter()
            .collect(),
        received_at: None,
    };
    let stale_update = push(&hub, key, None, vec![all_old]).await;
    assert_eq!(stale_update["rejected"][0]["code"], "stale");
    assert_eq!(
        stale_update["rejected"][0]["current"]["payload"]["status"],
        "done"
    );

    let early_delete = change(
        Uuid::now_v7(),
        EntityType::Project,
        "project-1",
        ChangeOp::Delete,
        Hlc::new(50, 0, device.id),
        None,
        &[],
    );
    let stale_delete = push(&hub, key, None, vec![early_delete]).await;
    assert_eq!(stale_delete["rejected"][0]["code"], "stale");

    let delete = change(
        Uuid::now_v7(),
        EntityType::Project,
        "project-1",
        ChangeOp::Delete,
        Hlc::new(300, 0, device.id),
        None,
        &[],
    );
    let deleted = push(&hub, key, None, vec![delete]).await;
    assert_eq!(deleted["accepted"].as_array().unwrap().len(), 1);

    let resurrect = push(
        &hub,
        key,
        None,
        vec![project(Uuid::now_v7(), Hlc::new(301, 0, device.id), "Back")],
    )
    .await;
    assert_eq!(resurrect["rejected"][0]["code"], "deleted");
    assert_eq!(resurrect["rejected"][0]["current"]["deleted"], true);

    let delete_issue = change(
        Uuid::now_v7(),
        EntityType::Issue,
        "issue-1",
        ChangeOp::Delete,
        Hlc::new(400, 0, device.id),
        None,
        &[],
    );
    let invalid_delete = push(&hub, key, None, vec![delete_issue]).await;
    assert_eq!(invalid_delete["rejected"][0]["code"], "invalid");

    let mut broken = label_document("label-1", "x");
    broken["color"] = json!("not-a-color");
    let invalid_document = push(
        &hub,
        key,
        None,
        vec![change(
            Uuid::now_v7(),
            EntityType::Label,
            "label-1",
            ChangeOp::Upsert,
            Hlc::new(500, 0, device.id),
            Some(broken),
            &["name"],
        )],
    )
    .await;
    assert_eq!(invalid_document["rejected"][0]["code"], "invalid");

    let foreign_node = change(
        Uuid::now_v7(),
        EntityType::Label,
        "label-2",
        ChangeOp::Upsert,
        Hlc::new(600, 0, other.id),
        Some(label_document("label-2", "foreign")),
        &["name"],
    );
    let foreign = push(&hub, key, None, vec![foreign_node]).await;
    assert_eq!(foreign["rejected"][0]["code"], "invalid");

    hub.shutdown().await;
}

#[tokio::test]
async fn issue_numbers_are_claimed_from_blocks_or_reassigned() {
    let hub = TestHub::start().await;
    let first = hub.keys[0].clone();
    let second = hub.keys[1].clone();

    let first_block = reserve(&hub, &first.key, 10).await;
    assert_eq!(first_block["start"], 1);
    let second_block = reserve(&hub, &second.key, 10).await;
    assert_eq!(second_block["start"], 11);

    let published = push(
        &hub,
        &first.key,
        None,
        vec![change(
            Uuid::now_v7(),
            EntityType::Issue,
            "issue-1",
            ChangeOp::Upsert,
            Hlc::new(100, 0, first.id),
            Some(issue_document("issue-1", 1, "In block")),
            &["title"],
        )],
    )
    .await;
    assert!(
        published["number_reassignments"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let reassigned = push(
        &hub,
        &first.key,
        None,
        vec![change(
            Uuid::now_v7(),
            EntityType::Issue,
            "issue-2",
            ChangeOp::Upsert,
            Hlc::new(101, 0, first.id),
            Some(issue_document("issue-2", 999, "Out of block")),
            &["title"],
        )],
    )
    .await;
    assert_eq!(
        reassigned["number_reassignments"],
        json!([{"entity_id": "issue-2", "old": 999, "new": 21}])
    );

    // The server must raise the number field HLC when it rewrites a number, so
    // a client that lost the push response can still repair its local row on
    // the next pull (equal HLCs would otherwise be treated as idempotent).
    let allocated = hub
        .get(
            &format!("{ENTITY}?entity_type=issue&entity_id=issue-2"),
            Some(&first.key),
        )
        .await
        .json();
    assert_eq!(allocated["payload"]["number"], 21);
    let original = Hlc::new(101, 0, first.id).to_string();
    assert!(
        allocated["field_hlcs"]["number"].as_str().unwrap() > original.as_str(),
        "allocated number HLC must be newer than the requested one"
    );

    let conflicting = push(
        &hub,
        &first.key,
        None,
        vec![change(
            Uuid::now_v7(),
            EntityType::Issue,
            "issue-3",
            ChangeOp::Upsert,
            Hlc::new(102, 0, first.id),
            Some(issue_document("issue-3", 1, "Taken number")),
            &["title"],
        )],
    )
    .await;
    assert_eq!(
        conflicting["number_reassignments"],
        json!([{"entity_id": "issue-3", "old": 1, "new": 22}])
    );

    let stolen = push(
        &hub,
        &second.key,
        None,
        vec![change(
            Uuid::now_v7(),
            EntityType::Issue,
            "issue-4",
            ChangeOp::Upsert,
            Hlc::new(103, 0, second.id),
            Some(issue_document("issue-4", 5, "Stolen number")),
            &["title"],
        )],
    )
    .await;
    assert_eq!(
        stolen["number_reassignments"],
        json!([{"entity_id": "issue-4", "old": 5, "new": 23}])
    );

    let mut renamed = issue_document("issue-1", 777, "Renamed");
    renamed["title"] = json!("Renamed");
    let update = push(
        &hub,
        &first.key,
        None,
        vec![change(
            Uuid::now_v7(),
            EntityType::Issue,
            "issue-1",
            ChangeOp::Upsert,
            Hlc::new(200, 0, first.id),
            Some(renamed),
            &["title"],
        )],
    )
    .await;
    assert!(
        update["number_reassignments"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let entity = hub
        .get(
            &format!("{ENTITY}?entity_type=issue&entity_id=issue-1"),
            Some(&first.key),
        )
        .await
        .json();
    assert_eq!(entity["payload"]["number"], 1);
    assert_eq!(entity["payload"]["title"], "Renamed");

    hub.shutdown().await;
}

#[tokio::test]
async fn pull_pages_by_cursor_and_resets_below_pruned_through() {
    let hub = TestHub::start().await;
    let device = hub.keys[0].clone();

    let labels: Vec<Change> = (1..=3)
        .map(|index| {
            change(
                Uuid::now_v7(),
                EntityType::Label,
                &format!("label-{index}"),
                ChangeOp::Upsert,
                Hlc::new(10 + index, 0, device.id),
                Some(label_document(&format!("label-{index}"), "label")),
                &["name"],
            )
        })
        .collect();
    push(&hub, &device.key, None, labels).await;

    let first = hub
        .get(&format!("{PULL}?since=0&limit=2"), Some(&device.key))
        .await
        .json();
    assert_eq!(first["changes"].as_array().unwrap().len(), 2);
    assert_eq!(first["next_cursor"], 2);
    assert_eq!(first["latest_cursor"], 3);
    assert_eq!(first["has_more"], true);

    let second = hub
        .get(&format!("{PULL}?since=2&limit=2"), Some(&device.key))
        .await
        .json();
    assert_eq!(second["changes"].as_array().unwrap().len(), 1);
    assert_eq!(second["changes"][0]["seq"], 3);
    assert_eq!(second["next_cursor"], 3);
    assert_eq!(second["has_more"], false);

    let empty = hub
        .get(&format!("{PULL}?since=3"), Some(&device.key))
        .await
        .json();
    assert!(empty["changes"].as_array().unwrap().is_empty());
    assert_eq!(empty["next_cursor"], 3);
    assert_eq!(empty["has_more"], false);

    let deletion = change(
        Uuid::now_v7(),
        EntityType::Label,
        "label-3",
        ChangeOp::Delete,
        Hlc::new(100, 0, device.id),
        None,
        &[],
    );
    push(&hub, &device.key, None, vec![deletion]).await;
    let with_delete = hub
        .get(&format!("{PULL}?since=3"), Some(&device.key))
        .await
        .json();
    assert_eq!(with_delete["changes"][0]["op"], "delete");
    assert!(with_delete["changes"][0]["payload"].is_null());

    {
        let mut connection = hub.pool.acquire().await.unwrap();
        meta::set_pruned_through(&mut connection, 3).await.unwrap();
    }

    let reset = hub.get(&format!("{PULL}?since=2"), Some(&device.key)).await;
    assert_eq!(reset.status, 409);
    let reset_body = reset.json();
    assert_eq!(error_code(&reset_body), "reset_required");
    assert_eq!(reset_body["error"]["fields"]["pruned_through"], 3);
    assert_eq!(reset_body["error"]["fields"]["latest"], 4);

    let push_reset_body = serde_json::to_string(&PushRequest {
        protocol: PROTOCOL_VERSION,
        base_cursor: Some(2),
        changes: vec![change(
            Uuid::now_v7(),
            EntityType::Label,
            "label-4",
            ChangeOp::Upsert,
            Hlc::new(200, 0, device.id),
            Some(label_document("label-4", "nope")),
            &["name"],
        )],
    })
    .unwrap();
    let push_reset = hub
        .request("POST", PUSH, Some(&device.key), Some(&push_reset_body))
        .await;
    assert_eq!(push_reset.status, 409);
    assert_eq!(error_code(&push_reset.json()), "reset_required");

    hub.shutdown().await;
}

#[tokio::test]
async fn ack_is_monotonic_and_entity_returns_tombstones() {
    let hub = TestHub::start().await;
    let device = hub.keys[0].clone();

    push(
        &hub,
        &device.key,
        None,
        vec![change(
            Uuid::now_v7(),
            EntityType::Label,
            "label-1",
            ChangeOp::Upsert,
            Hlc::new(10, 0, device.id),
            Some(label_document("label-1", "bug")),
            &["name"],
        )],
    )
    .await;
    push(
        &hub,
        &device.key,
        None,
        vec![change(
            Uuid::now_v7(),
            EntityType::Label,
            "label-1",
            ChangeOp::Delete,
            Hlc::new(20, 0, device.id),
            None,
            &[],
        )],
    )
    .await;

    let tombstone = hub
        .get(
            &format!("{ENTITY}?entity_type=label&entity_id=label-1"),
            Some(&device.key),
        )
        .await;
    assert_eq!(tombstone.status, 200);
    let tombstone = tombstone.json();
    assert_eq!(tombstone["deleted"], true);
    assert_eq!(tombstone["payload"]["name"], "bug");

    let missing = hub
        .get(
            &format!("{ENTITY}?entity_type=label&entity_id=missing"),
            Some(&device.key),
        )
        .await;
    assert_eq!(missing.status, 404);
    assert_eq!(error_code(&missing.json()), "not_found");

    let bad_type = hub
        .get(
            &format!("{ENTITY}?entity_type=widget&entity_id=label-1"),
            Some(&device.key),
        )
        .await;
    assert_eq!(bad_type.status, 400);
    assert_eq!(error_code(&bad_type.json()), "bad_request");

    assert_eq!(acknowledge(&hub, &device.key, 2).await.status, 200);
    assert_eq!(acknowledge(&hub, &device.key, 0).await.status, 200);
    let clamped = acknowledge(&hub, &device.key, u64::MAX).await;
    assert_eq!(clamped.status, 200);
    assert_eq!(clamped.json()["latest"], 2);

    let stored = {
        let mut connection = hub.pool.acquire().await.unwrap();
        devices::find(&mut connection, device.id)
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(stored.last_ack_seq, 2);

    hub.shutdown().await;
}

#[tokio::test]
async fn number_reservations_are_idempotent_bounded_and_disjoint() {
    let hub = TestHub::start().await;
    let device = hub.keys[0].clone();
    let reservation_id = Uuid::now_v7();

    let body = json!({"reservation_id": reservation_id, "count": 5}).to_string();
    let first = hub
        .request("POST", RESERVE, Some(&device.key), Some(&body))
        .await;
    assert_eq!(first.status, 200);
    let first = first.json();
    assert_eq!(
        (first["start"].as_u64(), first["end"].as_u64()),
        (Some(1), Some(5))
    );

    let repeated = hub
        .request("POST", RESERVE, Some(&device.key), Some(&body))
        .await
        .json();
    assert_eq!(repeated, first);

    for count in [0, 1001] {
        let invalid = hub
            .request(
                "POST",
                RESERVE,
                Some(&device.key),
                Some(&json!({"reservation_id": Uuid::now_v7(), "count": count}).to_string()),
            )
            .await;
        assert_eq!(invalid.status, 422);
        let invalid = invalid.json();
        assert_eq!(error_code(&invalid), "invalid_document");
        assert!(invalid["error"]["fields"]["count"].is_string());
    }

    let other = hub.keys[1].clone();
    let conflict = hub
        .request("POST", RESERVE, Some(&other.key), Some(&body))
        .await;
    assert_eq!(conflict.status, 409);
    assert_eq!(error_code(&conflict.json()), "reservation_conflict");

    let hub = Arc::new(hub);
    let mut tasks = Vec::new();
    for _ in 0..10 {
        let hub = Arc::clone(&hub);
        let key = device.key.clone();
        tasks.push(tokio::spawn(async move {
            let body = json!({"reservation_id": Uuid::now_v7(), "count": 10}).to_string();
            hub.request("POST", RESERVE, Some(&key), Some(&body))
                .await
                .json()
        }));
    }

    let mut ranges = vec![(1u64, 5u64)];
    for task in tasks {
        let body = task.await.unwrap();
        ranges.push((
            body["start"].as_u64().unwrap(),
            body["end"].as_u64().unwrap(),
        ));
    }
    ranges.sort_unstable();
    for pair in ranges.windows(2) {
        assert!(
            pair[0].1 < pair[1].0,
            "reserved ranges must not overlap: {ranges:?}"
        );
    }
    assert_eq!(ranges.len(), 11);
}

#[tokio::test]
async fn snapshot_streams_dependency_order_and_resumes_after_the_cursor() {
    let hub = TestHub::start().await;
    let device = hub.keys[0].clone();
    let key = &device.key;
    reserve(&hub, key, 10).await;

    let entities = vec![
        change(
            Uuid::now_v7(),
            EntityType::Activity,
            "activity-1",
            ChangeOp::Upsert,
            Hlc::new(105, 0, device.id),
            Some(activity_document("activity-1", "issue-1")),
            &[],
        ),
        change(
            Uuid::now_v7(),
            EntityType::Comment,
            "comment-1",
            ChangeOp::Upsert,
            Hlc::new(104, 0, device.id),
            Some(comment_document("comment-1", "issue-1")),
            &[],
        ),
        change(
            Uuid::now_v7(),
            EntityType::Issue,
            "issue-1",
            ChangeOp::Upsert,
            Hlc::new(103, 0, device.id),
            Some(issue_document("issue-1", 1, "Snapshotted")),
            &["title"],
        ),
        change(
            Uuid::now_v7(),
            EntityType::Label,
            "label-1",
            ChangeOp::Upsert,
            Hlc::new(102, 0, device.id),
            Some(label_document("label-1", "bug")),
            &["name"],
        ),
        change(
            Uuid::now_v7(),
            EntityType::Project,
            "project-1",
            ChangeOp::Upsert,
            Hlc::new(101, 0, device.id),
            Some(project_document("project-1", "Default")),
            &[],
        ),
    ];
    push(&hub, key, None, entities).await;

    let snapshot = hub.get(SNAPSHOT, Some(key)).await;
    assert_eq!(snapshot.status, 200);
    let lines = snapshot_lines(&snapshot);
    let types: Vec<&str> = lines
        .iter()
        .filter_map(|line| line.get("entity_type").and_then(Value::as_str))
        .collect();
    assert_eq!(types, ["project", "label", "issue", "comment", "activity"]);
    assert!(lines.iter().all(|line| line["deleted"] != true));
    assert_eq!(
        lines.last().unwrap(),
        &json!({"type": "end", "cursor": 5, "next_number": 11})
    );

    push(
        &hub,
        key,
        None,
        vec![change(
            Uuid::now_v7(),
            EntityType::Label,
            "label-2",
            ChangeOp::Upsert,
            Hlc::new(200, 0, device.id),
            Some(label_document("label-2", "after snapshot")),
            &["name"],
        )],
    )
    .await;

    let resumed = hub.get(&format!("{PULL}?since=5"), Some(key)).await.json();
    assert_eq!(resumed["changes"].as_array().unwrap().len(), 1);
    assert_eq!(resumed["changes"][0]["entity_id"], "label-2");

    // A client that disconnects mid-snapshot must not wedge the server.
    let mut stream = TcpStream::connect(hub.address()).await.unwrap();
    let request = format!(
        "GET {SNAPSHOT} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {key}\r\nConnection: close\r\n\r\n",
        hub.address()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut head = [0u8; 16];
    let _ = stream.read(&mut head).await;
    drop(stream);

    let after_disconnect = push(
        &hub,
        key,
        None,
        vec![change(
            Uuid::now_v7(),
            EntityType::Label,
            "label-3",
            ChangeOp::Upsert,
            Hlc::new(300, 0, device.id),
            Some(label_document("label-3", "still works")),
            &["name"],
        )],
    )
    .await;
    assert_eq!(after_disconnect["accepted"].as_array().unwrap().len(), 1);

    hub.shutdown().await;
}

#[tokio::test]
async fn bootstrap_imports_an_empty_workspace_once() {
    let hub = TestHub::start().await;
    let device = hub.keys[0].clone();
    let key = &device.key;

    let hlc = |ms| Hlc::new(ms, 0, device.id).to_string();
    let body = [
        json!({
            "entity_type": "project",
            "entity_id": "project-1",
            "payload": project_document("project-1", "Imported"),
            "field_hlcs": {},
            "hlc": hlc(100)
        }),
        json!({
            "entity_type": "issue",
            "entity_id": "issue-42",
            "payload": issue_document("issue-42", 42, "Existing"),
            "field_hlcs": {"title": hlc(101)},
            "hlc": hlc(101)
        }),
        json!({
            "entity_type": "comment",
            "entity_id": "comment-1",
            "payload": comment_document("comment-1", "issue-42"),
            "field_hlcs": {},
            "hlc": hlc(102)
        }),
        json!({
            "entity_type": "activity",
            "entity_id": "activity-1",
            "payload": activity_document("activity-1", "issue-42"),
            "field_hlcs": {},
            "hlc": hlc(103)
        }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");

    let response = hub.request("POST", BOOTSTRAP, Some(key), Some(&body)).await;
    assert_eq!(
        response.status,
        200,
        "bootstrap failed: {}",
        String::from_utf8_lossy(&response.body)
    );
    let summary = response.json();
    assert_eq!(summary["accepted"], 4);
    assert_eq!(summary["cursor"], 4);
    assert_eq!(summary["next_number"], 43);

    let pulled = hub.get(&format!("{PULL}?since=0"), Some(key)).await.json();
    assert_eq!(pulled["changes"].as_array().unwrap().len(), 4);
    assert_eq!(
        pulled["changes"][1]["payload"]["number"], 42,
        "bootstrap numbers are preserved"
    );

    let info = hub.get(INFO, Some(key)).await.json();
    assert_eq!(info["workspace"]["initialized"], true);
    assert_eq!(info["counts"]["changes"], 4);

    let again = hub.request("POST", BOOTSTRAP, Some(key), Some(&body)).await;
    assert_eq!(again.status, 409);
    assert_eq!(error_code(&again.json()), "workspace_initialized");

    hub.shutdown().await;
}

#[tokio::test]
async fn bootstrap_rejects_duplicate_numbers_and_rolls_back() {
    let hub = TestHub::start().await;
    let device = hub.keys[0].clone();
    let key = &device.key;
    let hlc = Hlc::new(100, 0, device.id).to_string();

    let lines = [
        json!({
            "entity_type": "issue",
            "entity_id": "issue-a",
            "payload": issue_document("issue-a", 7, "A"),
            "field_hlcs": {},
            "hlc": hlc
        }),
        json!({
            "entity_type": "issue",
            "entity_id": "issue-b",
            "payload": issue_document("issue-b", 7, "B"),
            "field_hlcs": {},
            "hlc": hlc
        }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");

    let rejected = hub
        .request("POST", BOOTSTRAP, Some(key), Some(&lines))
        .await;
    assert_eq!(rejected.status, 422);
    assert_eq!(error_code(&rejected.json()), "invalid_document");

    let info = hub.get(INFO, Some(key)).await.json();
    assert_eq!(info["counts"]["changes"], 0);
    assert_eq!(info["counts"]["entities"], 0);
    assert_eq!(info["workspace"]["initialized"], false);

    // A torn request body must roll the import back as well.
    let mut stream = TcpStream::connect(hub.address()).await.unwrap();
    let partial = json!({
        "entity_type": "project",
        "entity_id": "project-1",
        "payload": project_document("project-1", "Torn"),
        "field_hlcs": {},
        "hlc": hlc
    })
    .to_string();
    let request = format!(
        "POST {BOOTSTRAP} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/x-ndjson\r\nContent-Length: 10000\r\nConnection: close\r\n\r\n{partial}\n",
        hub.address()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
    drop(stream);
    tokio::time::sleep(Duration::from_millis(300)).await;

    let info = hub.get(INFO, Some(key)).await.json();
    assert_eq!(
        info["counts"]["changes"], 0,
        "torn bootstrap must roll back"
    );
    assert_eq!(info["workspace"]["initialized"], false);

    hub.shutdown().await;
}

#[tokio::test]
async fn limits_reject_oversized_batches_documents_and_bodies() {
    let hub = TestHub::start().await;
    let device = hub.keys[0].clone();
    let key = &device.key;

    let mut changes = Vec::new();
    for index in 0..=500u64 {
        changes.push(change(
            Uuid::now_v7(),
            EntityType::Label,
            &format!("label-{index}"),
            ChangeOp::Upsert,
            Hlc::new(10 + index, 0, device.id),
            Some(label_document(&format!("label-{index}"), "label")),
            &["name"],
        ));
    }
    let too_many = hub
        .request(
            "POST",
            PUSH,
            Some(key),
            Some(
                &serde_json::to_string(&PushRequest {
                    protocol: PROTOCOL_VERSION,
                    base_cursor: None,
                    changes,
                })
                .unwrap(),
            ),
        )
        .await;
    assert_eq!(too_many.status, 413);
    assert_eq!(error_code(&too_many.json()), "payload_too_large");

    let huge_body = format!(
        r#"{{"protocol":1,"base_cursor":0,"changes":[],"padding":"{}"}}"#,
        "x".repeat(4 * 1024 * 1024 + 16)
    );
    let huge = hub.request("POST", PUSH, Some(key), Some(&huge_body)).await;
    assert_eq!(huge.status, 413);
    assert_eq!(error_code(&huge.json()), "payload_too_large");

    let mut oversized_document = activity_document("activity-big", "issue-1");
    oversized_document["payload"] = json!("x".repeat(300 * 1024));
    let oversized = hub
        .request(
            "POST",
            PUSH,
            Some(key),
            Some(
                &serde_json::to_string(&PushRequest {
                    protocol: PROTOCOL_VERSION,
                    base_cursor: None,
                    changes: vec![change(
                        Uuid::now_v7(),
                        EntityType::Activity,
                        "activity-big",
                        ChangeOp::Upsert,
                        Hlc::new(1, 0, device.id),
                        Some(oversized_document),
                        &[],
                    )],
                })
                .unwrap(),
            ),
        )
        .await;
    assert_eq!(oversized.status, 200);
    let oversized = oversized.json();
    assert_eq!(oversized["rejected"][0]["code"], "invalid");
    assert!(oversized["accepted"].as_array().unwrap().is_empty());

    hub.shutdown().await;
}

#[tokio::test]
async fn pruning_makes_old_cursors_require_a_snapshot() {
    let hub = TestHub::start().await;
    let first = hub.keys[0].clone();
    let second = hub.keys[1].clone();
    let old = "2020-01-01T00:00:00Z";

    {
        let mut connection = hub.pool.acquire().await.unwrap();
        for index in 1..=3 {
            let label = change(
                Uuid::now_v7(),
                EntityType::Label,
                &format!("label-{index}"),
                ChangeOp::Upsert,
                Hlc::new(index, 0, first.id),
                Some(label_document(&format!("label-{index}"), "old")),
                &["name"],
            );
            changes::append(&mut connection, first.id, &label, old)
                .await
                .unwrap();
        }
        let now = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
        devices::update_last_seen(&mut connection, first.id, &now)
            .await
            .unwrap();
        devices::update_last_seen(&mut connection, second.id, &now)
            .await
            .unwrap();
        devices::update_ack(&mut connection, first.id, 2)
            .await
            .unwrap();
        devices::update_ack(&mut connection, second.id, 1)
            .await
            .unwrap();
    }

    let outcome = maintenance::prune(&hub.pool).await.unwrap();
    assert_eq!(outcome.pruned_through, 1);
    assert_eq!(outcome.changes_pruned, 1);

    let reset = hub.get(&format!("{PULL}?since=0"), Some(&first.key)).await;
    assert_eq!(reset.status, 409);
    assert_eq!(error_code(&reset.json()), "reset_required");

    let alive = hub
        .get(&format!("{PULL}?since=1"), Some(&first.key))
        .await
        .json();
    assert_eq!(alive["pruned_through"], 1);
    assert_eq!(alive["changes"].as_array().unwrap().len(), 2);

    let push_reset = hub
        .request(
            "POST",
            PUSH,
            Some(&first.key),
            Some(
                &serde_json::to_string(&PushRequest {
                    protocol: PROTOCOL_VERSION,
                    base_cursor: Some(0),
                    changes: vec![change(
                        Uuid::now_v7(),
                        EntityType::Label,
                        "label-4",
                        ChangeOp::Upsert,
                        Hlc::new(50, 0, first.id),
                        Some(label_document("label-4", "reset")),
                        &["name"],
                    )],
                })
                .unwrap(),
            ),
        )
        .await;
    assert_eq!(push_reset.status, 409);
    assert_eq!(error_code(&push_reset.json()), "reset_required");

    let push_ok = hub
        .request(
            "POST",
            PUSH,
            Some(&first.key),
            Some(
                &serde_json::to_string(&PushRequest {
                    protocol: PROTOCOL_VERSION,
                    base_cursor: Some(1),
                    changes: vec![change(
                        Uuid::now_v7(),
                        EntityType::Label,
                        "label-4",
                        ChangeOp::Upsert,
                        Hlc::new(50, 0, first.id),
                        Some(label_document("label-4", "reset")),
                        &["name"],
                    )],
                })
                .unwrap(),
            ),
        )
        .await;
    assert_eq!(push_ok.status, 200);

    hub.shutdown().await;
}

struct SseClient {
    stream: TcpStream,
    buffer: Vec<u8>,
}

impl SseClient {
    async fn connect(hub: &TestHub, key: &str) -> Self {
        let mut stream = TcpStream::connect(hub.address()).await.unwrap();
        let request = format!(
            "GET {EVENTS} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {key}\r\nAccept: text/event-stream\r\n\r\n",
            hub.address()
        );
        stream.write_all(request.as_bytes()).await.unwrap();

        let mut client = Self {
            stream,
            buffer: Vec::new(),
        };
        let header_length = client.read_until(b"\r\n\r\n").await;
        client.buffer.drain(..header_length);
        client
    }

    async fn read_until(&mut self, needle: &[u8]) -> usize {
        loop {
            if let Some(position) = find(&self.buffer, needle) {
                return position + needle.len();
            }
            let mut chunk = [0u8; 1024];
            let read = tokio::time::timeout(Duration::from_secs(5), self.stream.read(&mut chunk))
                .await
                .expect("SSE read timed out")
                .expect("SSE read failed");
            assert!(read > 0, "SSE stream closed before the event");
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }

    async fn next_event(&mut self) -> String {
        loop {
            let length = self.read_until(b"\n\n").await;
            let block: Vec<u8> = self.buffer.drain(..length).collect();
            let block = String::from_utf8_lossy(&block).into_owned();
            if block.contains("event: sync.available") {
                return block;
            }
            // Skip keep-alive comments.
        }
    }
}

#[tokio::test]
async fn sse_notifies_every_subscriber_and_ignores_disconnects() {
    let hub = TestHub::start().await;
    let first = hub.keys[0].clone();
    let second = hub.keys[1].clone();

    let mut first_subscriber = SseClient::connect(&hub, &first.key).await;
    let mut second_subscriber = SseClient::connect(&hub, &second.key).await;

    let label = |index: u64, hlc_ms: u64, device: Uuid| {
        change(
            Uuid::now_v7(),
            EntityType::Label,
            &format!("label-{index}"),
            ChangeOp::Upsert,
            Hlc::new(hlc_ms, 0, device),
            Some(label_document(&format!("label-{index}"), "live")),
            &["name"],
        )
    };

    push(&hub, &first.key, None, vec![label(1, 10, first.id)]).await;
    for subscriber in [&mut first_subscriber, &mut second_subscriber] {
        let event = subscriber.next_event().await;
        assert!(
            event.contains(r#"{"cursor":1}"#),
            "unexpected event: {event}"
        );
    }

    push(&hub, &first.key, None, vec![label(2, 20, first.id)]).await;
    for subscriber in [&mut first_subscriber, &mut second_subscriber] {
        let event = subscriber.next_event().await;
        assert!(
            event.contains(r#"{"cursor":2}"#),
            "unexpected event: {event}"
        );
    }

    drop(first_subscriber);
    drop(second_subscriber);
    tokio::time::sleep(Duration::from_millis(100)).await;

    let started = std::time::Instant::now();
    let response = hub
        .request(
            "POST",
            PUSH,
            Some(&first.key),
            Some(
                &serde_json::to_string(&PushRequest {
                    protocol: PROTOCOL_VERSION,
                    base_cursor: None,
                    changes: vec![label(3, 30, first.id)],
                })
                .unwrap(),
            ),
        )
        .await;
    assert_eq!(response.status, 200);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "push must not wait for SSE subscribers"
    );

    hub.shutdown().await;
}
