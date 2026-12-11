//! Local sync API (docs/sync.md §8.2).
//!
//! M4 implements settings, status, conflicts, and the capture-only run. The
//! network endpoints (`test`, `bootstrap`, `restore`) return a typed
//! `not_wired` 501 until M5 adds transport.

use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use sqlx::{query::query, row::Row};

use crate::{
    AppState,
    modules::sync::{
        capture, config,
        dto::{
            DismissConflictResponse, SyncConflict, SyncConflictList, SyncRunResponse, SyncSettings,
            SyncStatus, TestSyncRequest, UpdateSyncSettings,
        },
    },
    platform::{error::AppError, extract::ApiJson},
};

const CONFLICT_LIMIT: i64 = 100;

/// Returns the sync routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/sync/settings", get(get_settings).put(put_settings))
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
    ApiJson(input): ApiJson<TestSyncRequest>,
) -> Result<Json<SyncRunResponse>, AppError> {
    if let Some(url) = input.server_url.as_deref() {
        config::normalize_server_url(url).map_err(|problem| AppError::Validation {
            fields: std::collections::BTreeMap::from([(
                "server_url".to_owned(),
                match problem {
                    config::UrlProblem::Empty => "required",
                    config::UrlProblem::Scheme | config::UrlProblem::Format => "invalid",
                }
                .to_owned(),
            )]),
        })?;
    }
    if let Some(key) = input
        .key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        && config::DeviceKey::parse(key).is_none()
    {
        return Err(AppError::Validation {
            fields: std::collections::BTreeMap::from([("key".to_owned(), "invalid".to_owned())]),
        });
    }
    Err(AppError::NotWired {
        message: "sync transport is not wired until M5",
    })
}

async fn bootstrap_sync() -> Result<Json<SyncRunResponse>, AppError> {
    Err(AppError::NotWired {
        message: "sync bootstrap is not wired until M5",
    })
}

async fn restore_sync() -> Result<Json<SyncRunResponse>, AppError> {
    Err(AppError::NotWired {
        message: "sync restore is not wired until M5",
    })
}

async fn run_sync(State(state): State<AppState>) -> Result<Json<SyncRunResponse>, AppError> {
    if !state.sync.is_enabled().await {
        return Ok(Json(SyncRunResponse {
            status: "disabled".to_owned(),
            captured: 0,
            message: Some("同步未启用".to_owned()),
        }));
    }
    let captured = capture::capture_dirty(&state).await?;
    let captured =
        i64::try_from(captured).map_err(|error| AppError::Unexpected(anyhow::Error::new(error)))?;
    Ok(Json(SyncRunResponse {
        status: "captured".to_owned(),
        captured,
        message: Some("本地变更已写入 outbox；网络传输将在 M5 接入".to_owned()),
    }))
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
                server_url: "https://sync.example.com".to_owned(),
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
        assert_eq!(payload["status"], "captured");
        assert_eq!(
            payload["captured"], 3,
            "default project, new issue, and its created activity"
        );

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
    async fn network_endpoints_report_not_wired() {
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
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
        assert_eq!(payload["error"]["code"], "not_wired");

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
            assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{path}");
            assert_eq!(payload["error"]["code"], "not_wired", "{path}");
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
}
