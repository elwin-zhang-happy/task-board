//! Local sync API (docs/sync.md §8.2).
//!
//! The settings/status/conflict routes are local-only. `test`, `bootstrap`,
//! `restore`, and `run` drive the hub through [`SyncClient`]; errors are mapped
//! to the local API contract (409 for state conflicts, 502 for an unreachable
//! hub).

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::{get, post},
};
use sqlx::{query::query, row::Row};

use crate::{
    AppState,
    modules::sync::{
        client::SyncClient,
        config,
        dto::{
            ClearSettingsQuery, DismissConflictResponse, SyncConflict, SyncConflictList,
            SyncRunResponse, SyncSettings, SyncStatus, TestSyncRequest, UpdateSyncSettings,
        },
        service::client_error_to_app,
    },
    platform::{error::AppError, extract::ApiJson},
};

const CONFLICT_LIMIT: i64 = 100;

/// Returns the sync routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/sync/settings",
            get(get_settings).put(put_settings).delete(delete_settings),
        )
        .route("/api/sync/status", get(get_status))
        .route("/api/sync/conflicts", get(list_conflicts))
        .route("/api/sync/conflicts/{id}/dismiss", post(dismiss_conflict))
        .route("/api/sync/test", post(test_sync))
        .route("/api/sync/bootstrap", post(bootstrap_sync))
        .route("/api/sync/restore", post(restore_sync))
        .route("/api/sync/run", post(run_sync))
}

async fn get_settings(State(state): State<AppState>) -> Json<SyncSettings> {
    Json(state.sync.settings().await)
}

async fn put_settings(
    State(state): State<AppState>,
    ApiJson(input): ApiJson<UpdateSyncSettings>,
) -> Result<Json<SyncSettings>, AppError> {
    Ok(Json(state.sync.apply_settings(input).await?))
}

async fn get_status(State(state): State<AppState>) -> Result<Json<SyncStatus>, AppError> {
    Ok(Json(state.sync.status().await?))
}

async fn delete_settings(
    State(state): State<AppState>,
    Query(query): Query<ClearSettingsQuery>,
) -> Result<Json<SyncSettings>, AppError> {
    Ok(Json(state.sync.clear_settings(query.force).await?))
}

async fn list_conflicts(State(state): State<AppState>) -> Result<Json<SyncConflictList>, AppError> {
    let rows = query(
        "SELECT id, entity_type, entity_id, field, local_value, remote_value, winner, \
                remote_device, detected_at \
         FROM sync_conflict ORDER BY detected_at DESC, id DESC LIMIT ?",
    )
    .bind(CONFLICT_LIMIT)
    .fetch_all(&state.pool)
    .await?;
    let items = rows
        .into_iter()
        .map(|row| SyncConflict {
            id: row.get("id"),
            entity_type: row.get("entity_type"),
            entity_id: row.get("entity_id"),
            field: row.get("field"),
            local_value: row.get("local_value"),
            remote_value: row.get("remote_value"),
            winner: row.get("winner"),
            remote_device: row.get("remote_device"),
            detected_at: row.get("detected_at"),
        })
        .collect::<Vec<_>>();
    let total = i64::try_from(items.len())
        .map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    Ok(Json(SyncConflictList { items, total }))
}

async fn dismiss_conflict(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<DismissConflictResponse>, AppError> {
    let result = query("DELETE FROM sync_conflict WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::NotFound {
            resource: "sync conflict",
        });
    }
    Ok(Json(DismissConflictResponse { dismissed: true }))
}

async fn test_sync(
    State(state): State<AppState>,
    ApiJson(input): ApiJson<TestSyncRequest>,
) -> Result<Json<SyncRunResponse>, AppError> {
    let temporary_url = match input.server_url.as_deref() {
        Some(url) => Some(config::normalize_server_url(url).map_err(|problem| {
            AppError::Validation {
                fields: std::collections::BTreeMap::from([(
                    "server_url".to_owned(),
                    match problem {
                        config::UrlProblem::Empty => "required",
                        config::UrlProblem::Scheme | config::UrlProblem::Format => "invalid",
                    }
                    .to_owned(),
                )]),
            }
        })?),
        None => None,
    };
    let temporary_key = match input
        .key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
    {
        Some(raw) => Some(
            config::DeviceKey::parse(raw).ok_or_else(|| AppError::Validation {
                fields: std::collections::BTreeMap::from([(
                    "key".to_owned(),
                    "invalid".to_owned(),
                )]),
            })?,
        ),
        None => None,
    };

    let loaded = config::load(&state.config().data_dir());
    let stored_url = loaded.settings.server_url.clone();
    let using_temporary_url = temporary_url
        .as_deref()
        .is_some_and(|url| url != stored_url);
    if using_temporary_url && temporary_key.is_none() {
        // Never send the stored device key to a different host. The same guard
        // exists in `apply_settings`; test-connection must not bypass it.
        return Err(AppError::Validation {
            fields: std::collections::BTreeMap::from([("key".to_owned(), "required".to_owned())]),
        });
    }
    let server_url = temporary_url.unwrap_or(stored_url);
    if server_url.is_empty() {
        return Err(AppError::Validation {
            fields: std::collections::BTreeMap::from([(
                "server_url".to_owned(),
                "required".to_owned(),
            )]),
        });
    }
    let key = temporary_key
        .or(loaded.key)
        .ok_or_else(|| AppError::Validation {
            fields: std::collections::BTreeMap::from([("key".to_owned(), "required".to_owned())]),
        })?;

    let client = SyncClient::new(&server_url, &key).map_err(|error| AppError::Upstream {
        message: error.to_string(),
    })?;
    let info = client.info().await.map_err(client_error_to_app)?;
    Ok(Json(SyncRunResponse {
        status: "ok".to_owned(),
        captured: 0,
        pushed: 0,
        pulled: 0,
        applied: 0,
        message: Some(format!(
            "{} · {} · protocol {} · cursor {}",
            info.workspace.name, info.device.name, info.protocol, info.cursor.latest
        )),
    }))
}

async fn bootstrap_sync(State(state): State<AppState>) -> Result<Json<SyncRunResponse>, AppError> {
    let summary = state.sync.bootstrap().await?;
    Ok(Json(SyncRunResponse {
        status: "bootstrapped".to_owned(),
        captured: 0,
        pushed: 0,
        pulled: 0,
        applied: count(summary.entities)?,
        message: Some(format!(
            "上传 {} 个实体；服务器游标 {}",
            summary.entities, summary.cursor
        )),
    }))
}

async fn restore_sync(State(state): State<AppState>) -> Result<Json<SyncRunResponse>, AppError> {
    let summary = state.sync.restore().await?;
    Ok(Json(SyncRunResponse {
        status: "restored".to_owned(),
        captured: 0,
        pushed: 0,
        pulled: 0,
        applied: count(summary.entities)?,
        message: Some(format!(
            "恢复 {} 个实体；游标 {}；可用号码 {}",
            summary.entities, summary.cursor, summary.numbers
        )),
    }))
}

async fn run_sync(State(state): State<AppState>) -> Result<Json<SyncRunResponse>, AppError> {
    let summary = state.sync.run_once().await?;
    Ok(Json(SyncRunResponse {
        status: summary.status,
        captured: count(summary.captured)?,
        pushed: count(summary.pushed)?,
        pulled: count(summary.pulled)?,
        applied: count(summary.applied)?,
        message: summary.message,
    }))
}

fn count(value: usize) -> Result<i64, AppError> {
    i64::try_from(value).map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::*;
    use crate::{
        modules::sync::config::{self, DeviceKey, StoredSettings},
        platform::{auth::ApiToken, config::AppConfig, db::initialize_database},
        test_support::{self, TOKEN, request, send},
    };

    async fn sync_state() -> (tempfile::TempDir, AppState) {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let database_url = test_support::database_url(&temp_dir);
        let pool = initialize_database(&database_url)
            .await
            .expect("database should initialize");
        let config = AppConfig::new(database_url, SocketAddr::from(([127, 0, 0, 1], 17820)));
        let state = AppState::with_token(config, pool, ApiToken::from_secret(TOKEN));
        (temp_dir, state)
    }

    fn valid_key() -> String {
        format!("lstb_{}_{}", Uuid::now_v7(), "ab".repeat(32))
    }

    /// Enables sync via the configuration files without starting the worker,
    /// so assertions about pending rows are deterministic.
    async fn enable_without_worker(state: &AppState, data_dir: &std::path::Path) {
        let key = valid_key();
        config::save_settings(
            data_dir,
            &StoredSettings {
                enabled: true,
                server_url: "http://127.0.0.1:1".to_owned(),
                device_name: "Test device".to_owned(),
            },
        )
        .expect("settings");
        config::save_key(data_dir, &DeviceKey::parse(&key).expect("key should parse"))
            .expect("key");
        state.sync.prepare().await.expect("prepare");
    }

    fn settings_body(key: &str) -> Value {
        json!({
            "enabled": true,
            "server_url": "https://sync.example.com",
            "device_name": "Test device",
            "key": key,
        })
    }

    async fn put_settings(app: &Router, body: Value) -> (StatusCode, Value) {
        send(
            app.clone(),
            request(
                Method::PUT,
                "/api/sync/settings",
                crate::platform::tenant::LOCAL_TENANT_ID,
                Some(body),
            ),
        )
        .await
    }

    #[tokio::test]
    async fn settings_roundtrip_never_returns_the_key() {
        let (_temp_dir, state) = sync_state().await;
        let app = crate::router(state.clone());
        let key = valid_key();

        let (status, saved) = put_settings(&app, settings_body(&key)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(saved["enabled"], true);
        assert_eq!(saved["server_url"], "https://sync.example.com");
        assert_eq!(saved["device_name"], "Test device");
        assert_eq!(saved["configured"], true);
        assert_eq!(saved["key_prefix"], key[..12].to_owned());
        assert!(
            !saved.to_string().contains(&key[12..]),
            "the full key must never be returned"
        );

        let (status, loaded) = send(
            app,
            request(
                Method::GET,
                "/api/sync/settings",
                crate::platform::tenant::LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(loaded["key_prefix"], key[..12].to_owned());
        assert!(!loaded.to_string().contains(&key[12..]));
    }

    #[tokio::test]
    async fn changing_the_url_without_a_key_is_a_validation_error() {
        let (_temp_dir, state) = sync_state().await;
        let app = crate::router(state);
        let key = valid_key();
        put_settings(&app, settings_body(&key)).await;

        let (status, error) =
            put_settings(&app, json!({ "server_url": "https://other.example.com" })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error["error"]["code"], "validation_failed");
        assert_eq!(error["error"]["fields"]["server_url"], "key_required");
    }

    #[tokio::test]
    async fn enabling_without_configuration_is_rejected() {
        let (_temp_dir, state) = sync_state().await;
        let app = crate::router(state);

        let (status, error) = put_settings(&app, json!({ "enabled": true })).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error["error"]["fields"]["enabled"], "not_configured");
    }

    #[tokio::test]
    async fn status_starts_disabled_and_reports_the_owner_after_enabling() {
        let (temp_dir, state) = sync_state().await;
        let app = crate::router(state.clone());

        let (status, payload) = send(
            app.clone(),
            request(
                Method::GET,
                "/api/sync/status",
                crate::platform::tenant::LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["state"], "disabled");
        assert_eq!(payload["lease_owner"], false);
        assert_eq!(payload["pending_outbox"], 0);

        enable_without_worker(&state, temp_dir.path()).await;
        let (status, payload) = send(
            app,
            request(
                Method::GET,
                "/api/sync/status",
                crate::platform::tenant::LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["state"], "idle");
        assert_eq!(payload["lease_owner"], true);
        assert_eq!(payload["pending_dirty"], 1, "seeded default project");
    }

    #[tokio::test]
    async fn run_captures_local_writes_into_the_outbox() {
        let (temp_dir, state) = sync_state().await;
        enable_without_worker(&state, temp_dir.path()).await;
        // Creating a card consumes a reserved block; the fake hub below is
        // unreachable, so seed one locally.
        sqlx::query::query(
            "INSERT INTO sync_number_block              (reservation_id, start_number, end_number, next_number, created_at)              VALUES ('test-block', 1, 100, 1, '2026-12-11T00:00:00Z')",
        )
        .execute(&state.pool)
        .await
        .expect("number block");
        let app = crate::router(state.clone());

        let (status, issue) = send(
            app.clone(),
            request(
                Method::POST,
                "/api/issues",
                crate::platform::tenant::LOCAL_TENANT_ID,
                Some(json!({ "title": "Captured card" })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{issue}");
        assert_eq!(issue["title"], "Captured card");

        let (status, payload) = send(
            app,
            request(
                Method::POST,
                "/api/sync/run",
                crate::platform::tenant::LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["status"], "offline");
        assert_eq!(
            payload["captured"], 3,
            "default project, new issue, and its created activity"
        );
        assert_eq!(payload["pushed"], 0);

        let issue_rows: i64 = sqlx::query_scalar::query_scalar(
            "SELECT COUNT(*) FROM sync_outbox WHERE entity_type = 'issue'",
        )
        .fetch_one(&state.pool)
        .await
        .expect("outbox");
        assert_eq!(issue_rows, 1);
    }

    #[tokio::test]
    async fn run_reports_disabled_without_capturing() {
        let (_temp_dir, state) = sync_state().await;
        let app = crate::router(state);

        let (status, payload) = send(
            app,
            request(
                Method::POST,
                "/api/sync/run",
                crate::platform::tenant::LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["status"], "disabled");
        assert_eq!(payload["captured"], 0);
    }

    #[tokio::test]
    async fn conflicts_can_be_listed_and_dismissed() {
        let (_temp_dir, state) = sync_state().await;
        sqlx::query::query(
            "INSERT INTO sync_conflict \
             (id, entity_type, entity_id, field, local_value, remote_value, winner, remote_device, detected_at) \
             VALUES ('conflict-1', 'issue', 'issue-1', 'title', '\"local\"', '\"remote\"', 'remote', 'device-1', '2026-12-11T00:00:00Z')",
        )
        .execute(&state.pool)
        .await
        .expect("conflict");
        let app = crate::router(state);

        let (status, payload) = send(
            app.clone(),
            request(
                Method::GET,
                "/api/sync/conflicts",
                crate::platform::tenant::LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["total"], 1);
        assert_eq!(payload["items"][0]["id"], "conflict-1");
        assert_eq!(payload["items"][0]["winner"], "remote");

        let (status, payload) = send(
            app.clone(),
            request(
                Method::POST,
                "/api/sync/conflicts/conflict-1/dismiss",
                crate::platform::tenant::LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["dismissed"], true);

        let (status, _) = send(
            app,
            request(
                Method::POST,
                "/api/sync/conflicts/conflict-1/dismiss",
                crate::platform::tenant::LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn network_endpoints_report_configuration_errors() {
        let (_temp_dir, state) = sync_state().await;
        let app = crate::router(state);

        let (status, payload) = send(
            app.clone(),
            request(
                Method::POST,
                "/api/sync/test",
                crate::platform::tenant::LOCAL_TENANT_ID,
                Some(json!({})),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(payload["error"]["fields"]["server_url"], "required");

        for path in ["/api/sync/bootstrap", "/api/sync/restore"] {
            let (status, payload) = send(
                app.clone(),
                request(
                    Method::POST,
                    path,
                    crate::platform::tenant::LOCAL_TENANT_ID,
                    None,
                ),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "{path}");
            assert_eq!(payload["error"]["code"], "sync_disabled", "{path}");
        }
    }

    #[tokio::test]
    async fn test_endpoint_validates_temporary_credentials() {
        let (_temp_dir, state) = sync_state().await;
        let app = crate::router(state);

        let (status, payload) = send(
            app.clone(),
            request(
                Method::POST,
                "/api/sync/test",
                crate::platform::tenant::LOCAL_TENANT_ID,
                Some(json!({ "server_url": "ftp://bad" })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(payload["error"]["fields"]["server_url"], "invalid");

        let (status, payload) = send(
            app,
            request(
                Method::POST,
                "/api/sync/test",
                crate::platform::tenant::LOCAL_TENANT_ID,
                Some(json!({ "key": "nope" })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(payload["error"]["fields"]["key"], "invalid");
    }

    #[tokio::test]
    async fn creating_without_a_number_block_reports_exhaustion() {
        let (temp_dir, state) = sync_state().await;
        enable_without_worker(&state, temp_dir.path()).await;
        let app = crate::router(state);

        let (status, payload) = send(
            app,
            request(
                Method::POST,
                "/api/issues",
                crate::platform::tenant::LOCAL_TENANT_ID,
                Some(json!({ "title": "No numbers" })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{payload}");
        assert_eq!(payload["error"]["code"], "number_block_exhausted");
    }

    #[tokio::test]
    async fn disabling_sync_moves_the_counter_past_existing_numbers() {
        let (temp_dir, state) = sync_state().await;
        enable_without_worker(&state, temp_dir.path()).await;
        sqlx::query::query(
            "INSERT INTO sync_number_block \
             (reservation_id, start_number, end_number, next_number, created_at) \
             VALUES ('test-block', 10, 109, 10, '2026-12-11T00:00:00Z')",
        )
        .execute(&state.pool)
        .await
        .expect("number block");
        let app = crate::router(state.clone());

        let (status, first) = send(
            app.clone(),
            request(
                Method::POST,
                "/api/issues",
                crate::platform::tenant::LOCAL_TENANT_ID,
                Some(json!({ "title": "Before disable" })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        assert_eq!(first["number"], 10);

        let (status, _) = send(
            app.clone(),
            request(
                Method::PUT,
                "/api/sync/settings",
                crate::platform::tenant::LOCAL_TENANT_ID,
                Some(json!({ "enabled": false })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, second) = send(
            app,
            request(
                Method::POST,
                "/api/issues",
                crate::platform::tenant::LOCAL_TENANT_ID,
                Some(json!({ "title": "After disable" })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{second}");
        assert_eq!(
            second["number"], 11,
            "local counter must continue after max"
        );
    }

    #[tokio::test]
    async fn invalid_key_is_rejected_on_save() {
        let (_temp_dir, state) = sync_state().await;
        let app = crate::router(state);

        let (status, payload) = put_settings(
            &app,
            json!({
                "enabled": true,
                "server_url": "https://sync.example.com",
                "key": "not-a-key",
            }),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(payload["error"]["fields"]["key"], "invalid");
    }

    #[tokio::test]
    async fn clearing_settings_removes_the_key_and_reports_disabled() {
        let (temp_dir, state) = sync_state().await;
        let app = crate::router(state.clone());
        let key = valid_key();
        put_settings(&app, settings_body(&key)).await;
        assert!(temp_dir.path().join(config::KEY_FILE).exists());
        state.sync.shutdown().await;

        let (status, payload) = send(
            app.clone(),
            request(
                Method::DELETE,
                "/api/sync/settings",
                crate::platform::tenant::LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{payload}");
        assert_eq!(payload["enabled"], false);
        assert_eq!(payload["configured"], false);
        assert!(payload["key_prefix"].is_null());
        assert!(!temp_dir.path().join(config::KEY_FILE).exists());
    }

    #[tokio::test]
    async fn clearing_with_a_pending_outbox_requires_force() {
        let (temp_dir, state) = sync_state().await;
        enable_without_worker(&state, temp_dir.path()).await;
        sqlx::query::query(
            "INSERT INTO sync_number_block \
             (reservation_id, start_number, end_number, next_number, created_at) \
             VALUES ('test-block', 1, 100, 1, '2026-12-11T00:00:00Z')",
        )
        .execute(&state.pool)
        .await
        .expect("number block");
        let app = crate::router(state.clone());
        let (status, issue) = send(
            app.clone(),
            request(
                Method::POST,
                "/api/issues",
                crate::platform::tenant::LOCAL_TENANT_ID,
                Some(json!({ "title": "Pending card" })),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{issue}");
        let (status, payload) = send(
            app.clone(),
            request(
                Method::POST,
                "/api/sync/run",
                crate::platform::tenant::LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{payload}");
        assert!(payload["captured"].as_i64().unwrap_or(0) > 0);

        let (status, payload) = send(
            app.clone(),
            request(
                Method::DELETE,
                "/api/sync/settings",
                crate::platform::tenant::LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(payload["error"]["code"], "sync_outbox_not_empty");

        let (status, payload) = send(
            app,
            request(
                Method::DELETE,
                "/api/sync/settings?force=true",
                crate::platform::tenant::LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{payload}");
        assert_eq!(payload["enabled"], false);
    }

    #[tokio::test]
    async fn status_exposes_the_sse_connection_flag() {
        let (temp_dir, state) = sync_state().await;
        enable_without_worker(&state, temp_dir.path()).await;
        let app = crate::router(state);
        let (status, payload) = send(
            app,
            request(
                Method::GET,
                "/api/sync/status",
                crate::platform::tenant::LOCAL_TENANT_ID,
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(payload["sse_connected"], false);
    }
}
