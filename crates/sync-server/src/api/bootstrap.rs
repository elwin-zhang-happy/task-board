//! `POST /api/sync/bootstrap`: NDJSON import into an empty workspace.
//!
//! Every line is validated and imported inside one `BEGIN IMMEDIATE`
//! transaction. A malformed line, a duplicate entity or number, or a torn
//! request body rolls the whole import back, leaving the workspace empty.

use std::collections::BTreeMap;

use axum::{Extension, Json, body::Body, extract::State};
use http_body_util::BodyExt;
use lighthouse_task_board_sync_core::{
    entity::validate_change,
    hlc::Hlc,
    protocol::{Change, ChangeOp, EntityType},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    auth::AuthenticatedDevice,
    error::ApiError,
    state::AppState,
    store::{self, changes, entities, meta, numbers},
};

/// Default upload cap from `docs/sync.md` §7.8; bootstrap does not use the
/// 4 MiB push budget.
pub const MAX_BOOTSTRAP_BYTES: usize = 256 * 1024 * 1024;

/// One NDJSON line. `hlc` is optional so older clients can omit it; the server
/// then derives one from the field HLCs or the current time.
#[derive(Debug, Deserialize)]
struct BootstrapLine {
    entity_type: EntityType,
    entity_id: String,
    payload: Value,
    #[serde(default)]
    field_hlcs: BTreeMap<String, Hlc>,
    #[serde(default)]
    hlc: Option<Hlc>,
}

#[derive(Debug, Serialize)]
pub struct BootstrapResponse {
    pub cursor: u64,
    pub next_number: u64,
    pub accepted: u64,
}

#[derive(Default)]
struct ImportCounters {
    lines: u64,
    accepted: u64,
    last_seq: u64,
    max_number: u64,
}

/// Imports a client's existing board into an empty workspace.
///
/// # Errors
///
/// Returns 409 `workspace_initialized` when the workspace already has history,
/// 413 when the upload exceeds [`MAX_BOOTSTRAP_BYTES`], 422 for an invalid line,
/// and 400 for malformed NDJSON or an unreadable body.
pub async fn bootstrap(
    State(state): State<AppState>,
    Extension(AuthenticatedDevice(device)): Extension<AuthenticatedDevice>,
    body: Body,
) -> Result<Json<BootstrapResponse>, ApiError> {
    let mut transaction = state
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(ApiError::Database)?;

    let change_count = changes::count(&mut transaction).await?;
    let entity_count = entities::count(&mut transaction).await?;
    let initialized = meta::get(&mut transaction, meta::INITIALIZED_AT)
        .await?
        .is_some();
    if change_count > 0 || entity_count > 0 || initialized {
        return Err(ApiError::WorkspaceInitialized);
    }

    let received_at = store::now_rfc3339();
    let mut counters = ImportCounters::default();
    let mut buffer: Vec<u8> = Vec::new();
    let mut total_bytes = 0usize;
    let mut body = body;

    while let Some(frame) = body.frame().await {
        let frame =
            frame.map_err(|_| ApiError::BadRequest("request body could not be read".into()))?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        total_bytes += data.len();
        if total_bytes > MAX_BOOTSTRAP_BYTES {
            return Err(ApiError::PayloadTooLarge);
        }
        buffer.extend_from_slice(&data);

        while let Some(position) = buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = buffer.drain(..=position).collect();
            import_line(
                &mut transaction,
                &device.id,
                &received_at,
                &mut counters,
                &line[..line.len() - 1],
            )
            .await?;
        }
    }

    if !buffer.is_empty() {
        import_line(
            &mut transaction,
            &device.id,
            &received_at,
            &mut counters,
            &buffer,
        )
        .await?;
    }

    if counters.accepted > 0 {
        meta::set(&mut transaction, meta::INITIALIZED_AT, &received_at).await?;
        if counters.max_number > 0 {
            numbers::set_next_number(&mut transaction, counters.max_number.saturating_add(1))
                .await?;
        }
    }
    let next_number = numbers::next_number(&mut transaction).await?;
    transaction.commit().await.map_err(ApiError::Database)?;

    tracing::info!(
        device_id = %device.id,
        lines = counters.lines,
        accepted = counters.accepted,
        cursor = counters.last_seq,
        bytes = total_bytes,
        "workspace bootstrap imported"
    );

    Ok(Json(BootstrapResponse {
        cursor: counters.last_seq,
        next_number,
        accepted: counters.accepted,
    }))
}

async fn import_line(
    transaction: &mut sqlx::transaction::Transaction<'static, sqlx_sqlite::Sqlite>,
    device_id: &Uuid,
    received_at: &str,
    counters: &mut ImportCounters,
    raw: &[u8],
) -> Result<(), ApiError> {
    let line = trim_line(raw);
    if line.is_empty() {
        return Ok(());
    }
    counters.lines += 1;
    let line_number = counters.lines;

    let parsed: BootstrapLine = serde_json::from_slice(line)
        .map_err(|_| ApiError::BadRequest(format!("line {line_number} is not valid NDJSON")))?;

    let hlc = parsed
        .hlc
        .unwrap_or_else(|| derived_hlc(&parsed, *device_id));
    let field_hlcs = parsed.field_hlcs;
    let node_valid = hlc.node == *device_id
        && field_hlcs
            .values()
            .all(|field_hlc| field_hlc.node == *device_id);
    if !node_valid {
        return Err(line_invalid(
            line_number,
            "hlc node must equal the device id",
        ));
    }

    let change = Change {
        seq: None,
        device_id: None,
        op_id: Uuid::now_v7(),
        entity_type: parsed.entity_type,
        entity_id: parsed.entity_id,
        op: ChangeOp::Upsert,
        hlc,
        payload: Some(parsed.payload),
        field_hlcs,
        received_at: None,
    };

    validate_change(&change).map_err(|error| line_invalid(line_number, &error.to_string()))?;

    if entities::get(&mut *transaction, change.entity_type, &change.entity_id)
        .await?
        .is_some()
    {
        return Err(line_invalid(
            line_number,
            "entity appears more than once in the upload",
        ));
    }

    if change.entity_type == EntityType::Issue {
        let number = change
            .payload
            .as_ref()
            .and_then(|payload| payload.get("number"))
            .and_then(Value::as_u64)
            .ok_or_else(|| line_invalid(line_number, "issue number is missing"))?;
        if !numbers::occupy_number(transaction, number, &change.entity_id).await? {
            return Err(line_invalid(
                line_number,
                "issue number is already used by another entity",
            ));
        }
        counters.max_number = counters.max_number.max(number);
    }

    let entity = entities::Entity {
        entity_type: change.entity_type,
        entity_id: change.entity_id.clone(),
        deleted: false,
        payload: change.payload.clone().unwrap_or(Value::Null),
        field_hlcs: change.field_hlcs.clone(),
        updated_hlc: change.hlc,
        updated_at: received_at.to_owned(),
    };
    entities::upsert(transaction, &entity).await?;
    counters.last_seq = changes::append(transaction, *device_id, &change, received_at).await?;
    counters.accepted += 1;
    Ok(())
}

fn line_invalid(line_number: u64, problem: &str) -> ApiError {
    ApiError::invalid_field("line", &format!("line {line_number}: {problem}"))
}

fn derived_hlc(line: &BootstrapLine, device_id: Uuid) -> Hlc {
    if let Some(latest) = line.field_hlcs.values().max() {
        return *latest;
    }
    Hlc::new(now_ms(), 0, device_id)
}

fn now_ms() -> u64 {
    u64::try_from(OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000).unwrap_or(0)
}

fn trim_line(raw: &[u8]) -> &[u8] {
    raw.trim_ascii()
}
