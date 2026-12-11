//! HTTP contract tests for M2 routes and authentication.

use lighthouse_task_board_sync_server::{
    admin,
    store::numbers,
    test_support::{TestHub, TestResponse},
};
use serde_json::Value;
use uuid::Uuid;

const INFO: &str = "/api/sync/info";
const DEVICE: &str = "/api/sync/device";

fn code(body: &Value) -> &str {
    body["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("missing error code in {body}"))
}

fn without_request_id(body: &Value) -> Value {
    let mut copy = body.clone();
    if let Some(error) = copy.get_mut("error").and_then(Value::as_object_mut) {
        error.remove("request_id");
    }
    copy
}

fn unknown_key() -> String {
    format!("lstb_{}_{}", Uuid::now_v7(), "a".repeat(64))
}

async fn start() -> TestHub {
    TestHub::start().await
}

#[tokio::test]
async fn health_is_public() {
    let hub = start().await;
    let response = hub.get("/api/health", None).await;
    assert_eq!(response.status, 200);
    let body = response.json();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["service"], "lighthouse-sync");
    assert!(response.request_id().is_some());
    hub.shutdown().await;
}

#[tokio::test]
async fn info_rejects_missing_and_wrong_keys_with_the_same_body() {
    let hub = start().await;

    let missing = hub.get(INFO, None).await;
    assert_eq!(missing.status, 401);
    let missing_body = missing.json();
    assert_eq!(code(&missing_body), "unauthorized");
    assert_eq!(
        missing_body["error"]["request_id"].as_str(),
        missing.request_id()
    );

    let unknown = hub.get(INFO, Some(&unknown_key())).await;
    assert_eq!(unknown.status, 401);
    assert_eq!(
        without_request_id(&unknown.json()),
        without_request_id(&missing_body)
    );

    let known_device_wrong_key = format!("lstb_{}_{}", hub.keys[0].id, "c".repeat(64));
    let wrong = hub.get(INFO, Some(&known_device_wrong_key)).await;
    assert_eq!(wrong.status, 401);
    assert_eq!(
        without_request_id(&wrong.json()),
        without_request_id(&missing_body)
    );

    hub.shutdown().await;
}

#[tokio::test]
async fn info_reports_workspace_device_protocol_cursor_and_limits() {
    let hub = start().await;
    let device = &hub.keys[0];
    let response = hub.get(INFO, Some(&device.key)).await;
    assert_eq!(response.status, 200);
    let body = response.json();

    assert_eq!(body["protocol"], 1);
    assert_eq!(body["workspace"]["name"], "Lighthouse Task Board");
    assert_eq!(body["workspace"]["initialized"], false);
    assert_eq!(body["device"]["id"], device.id.to_string());
    assert_eq!(body["device"]["name"], device.name);
    assert_eq!(
        body["device"]["key_prefix"],
        &device.key[..lighthouse_task_board_sync_server::store::devices::KEY_PREFIX_LEN]
    );
    assert_eq!(body["cursor"]["latest"], 0);
    assert_eq!(body["cursor"]["pruned_through"], 0);
    assert_eq!(body["counts"]["entities"], 0);
    assert_eq!(body["counts"]["changes"], 0);
    assert_eq!(body["counts"]["devices"], 2);
    assert_eq!(body["limits"]["push_changes"], 500);
    assert_eq!(body["limits"]["pull_changes"], 500);
    assert_eq!(body["limits"]["push_bytes"], 4_194_304);
    assert_eq!(body["limits"]["pull_bytes"], 4_194_304);
    assert!(
        body["server_time"]
            .as_str()
            .is_some_and(|value| value.contains('T')),
        "server_time should be RFC 3339"
    );

    hub.shutdown().await;
}

#[tokio::test]
async fn revoked_device_is_rejected_immediately() {
    let hub = start().await;
    let device = hub.keys[0].clone();

    admin::revoke_key(hub.data_dir(), &device.id.to_string())
        .await
        .expect("revoke should succeed");

    let response = hub.get(INFO, Some(&device.key)).await;
    assert_eq!(response.status, 401);
    assert_eq!(code(&response.json()), "device_revoked");

    let other = hub.get(INFO, Some(hub.key("test-device-b"))).await;
    assert_eq!(other.status, 200, "other devices keep working");

    hub.shutdown().await;
}

#[tokio::test]
async fn rotation_invalidates_the_old_key_but_keeps_the_device() {
    let hub = start().await;
    let device = hub.keys[1].clone();

    let rotated = admin::rotate_key(hub.data_dir(), "test-device-b")
        .await
        .expect("rotation should succeed");
    assert_eq!(rotated.device.id, device.id);
    assert_ne!(rotated.key, device.key);

    let old = hub.get(INFO, Some(&device.key)).await;
    assert_eq!(old.status, 401);

    let new = hub.get(INFO, Some(&rotated.key)).await;
    assert_eq!(new.status, 200);
    assert_eq!(new.json()["device"]["id"], device.id.to_string());

    hub.shutdown().await;
}

#[tokio::test]
async fn patch_device_renames_without_touching_identity_or_numbers() {
    let hub = start().await;
    let device = hub.keys[0].clone();

    {
        let mut connection = hub.pool.acquire().await.expect("pool connection");
        let reservation = numbers::reserve(&mut connection, device.id, Uuid::now_v7(), 100)
            .await
            .expect("reserve");
        assert_eq!((reservation.start, reservation.end), (1, 100));
    }

    let response = hub
        .patch_json(DEVICE, &device.key, r#"{"name":"  Renamed  "}"#)
        .await;
    assert_eq!(response.status, 200);
    let body = response.json();
    assert_eq!(body["device"]["name"], "Renamed");
    assert_eq!(body["device"]["id"], device.id.to_string());
    assert_eq!(
        body["device"]["key_prefix"],
        &device.key[..lighthouse_task_board_sync_server::store::devices::KEY_PREFIX_LEN]
    );

    let info = hub.get(INFO, Some(&device.key)).await.json();
    assert_eq!(info["device"]["name"], "Renamed");
    assert_eq!(info["device"]["id"], device.id.to_string());

    let mut connection = hub.pool.acquire().await.expect("pool connection");
    assert_eq!(numbers::next_number(&mut connection).await.unwrap(), 101);
    let blocks: i64 = sqlx::query_scalar::query_scalar("SELECT COUNT(*) FROM number_block")
        .fetch_one(&mut *connection)
        .await
        .unwrap();
    assert_eq!(blocks, 1, "number blocks must survive a rename");
    drop(connection);

    hub.shutdown().await;
}

#[tokio::test]
async fn patch_device_returns_unified_errors_for_bad_input() {
    let hub = start().await;
    let key = hub.key("test-device-a");

    let empty = hub.patch_json(DEVICE, key, r#"{"name":"   "}"#).await;
    assert_eq!(empty.status, 422);
    let body = empty.json();
    assert_eq!(code(&body), "invalid_document");
    assert!(body["error"]["fields"]["name"].is_string());
    assert_eq!(body["error"]["request_id"].as_str(), empty.request_id());

    let long_name = format!(r#"{{"name":"{}"}}"#, "x".repeat(81));
    let long = hub.patch_json(DEVICE, key, &long_name).await;
    assert_eq!(long.status, 422);

    let malformed = hub.patch_json(DEVICE, key, "{not json").await;
    assert_eq!(malformed.status, 400);
    assert_eq!(code(&malformed.json()), "bad_request");

    let missing = hub.request("PATCH", DEVICE, Some(key), None).await;
    assert_eq!(missing.status, 400);
    assert_eq!(code(&missing.json()), "bad_request");

    hub.shutdown().await;
}

#[tokio::test]
async fn a_present_protocol_header_must_match() {
    let hub = start().await;
    let key = hub.key("test-device-a");

    let current = hub
        .request_with_headers("GET", INFO, Some(key), &[("X-Sync-Protocol", "1")], None)
        .await;
    assert_eq!(current.status, 200);

    let future = hub
        .request_with_headers("GET", INFO, Some(key), &[("X-Sync-Protocol", "2")], None)
        .await;
    assert_eq!(future.status, 426);
    assert_eq!(code(&future.json()), "protocol_mismatch");

    hub.shutdown().await;
}

#[tokio::test]
async fn twenty_failed_attempts_rate_limit_the_client_ip() {
    let hub = start().await;
    let bad_key = unknown_key();

    for attempt in 0..20 {
        let response = hub.get(INFO, Some(&bad_key)).await;
        assert_eq!(response.status, 401, "attempt {attempt} should be 401");
    }

    let limited = hub.get(INFO, Some(hub.key("test-device-a"))).await;
    assert_eq!(limited.status, 429);
    assert_eq!(code(&limited.json()), "rate_limited");

    hub.shutdown().await;
}

#[tokio::test]
async fn unknown_routes_use_the_shared_error_body() {
    let hub = start().await;
    let response: TestResponse = hub.get("/api/sync/nope", None).await;
    assert_eq!(response.status, 404);
    assert_eq!(code(&response.json()), "not_found");
    hub.shutdown().await;
}
