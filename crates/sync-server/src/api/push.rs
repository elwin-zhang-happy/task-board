//! `POST /api/sync/push`: idempotent batch merge with server-owned numbering.
//!
//! The whole batch runs in one `BEGIN IMMEDIATE` transaction. Per-change
//! semantic rejections (`stale`, `deleted`, `invalid`) are reported in the 200
//! response and do not abort the rest of the batch; database failures abort the
//! request and roll everything back.

use std::time::Instant;

use axum::{
    Extension, Json,
    extract::{State, rejection::JsonRejection},
};
use lighthouse_task_board_sync_core::{
    entity::validate_change,
    hlc::Hlc,
    merge::{EntityState, RejectReason, merge_delete, merge_upsert},
    protocol::{
        Change, ChangeOp, EntityResponse, EntityType, MAX_DOCUMENT_BYTES, MAX_PUSH_CHANGES,
        NumberReassignment, PROTOCOL_VERSION, PushRequest, PushResponse, RejectedChange,
        error_code,
    },
};
use serde_json::Value;
use sqlx_sqlite::SqliteConnection;
use uuid::Uuid;

use crate::{
    api::shared::entity_response,
    auth::AuthenticatedDevice,
    error::ApiError,
    state::AppState,
    store::{self, changes, devices, entities, meta, numbers},
};

use super::shared::high_water;

/// Result of merging one change from the batch.
enum ChangeOutcome {
    Accepted,
    Rejected {
        code: &'static str,
        current: Option<EntityResponse>,
    },
}

impl ChangeOutcome {
    fn invalid() -> Self {
        Self::Rejected {
            code: error_code::INVALID,
            current: None,
        }
    }

    fn with_current(code: &'static str, current: &entities::Entity) -> Self {
        Self::Rejected {
            code,
            current: Some(entity_response(current)),
        }
    }
}

/// Applies a push batch.
///
/// # Errors
///
/// Returns 400/413 for an unreadable or oversized body, 426 for a protocol
/// mismatch, 409 `reset_required` for a cursor behind the pruned history, 401
/// if the device was revoked after authentication, and 500 for database
/// failures (which roll the whole batch back).
pub async fn push(
    State(state): State<AppState>,
    Extension(AuthenticatedDevice(device)): Extension<AuthenticatedDevice>,
    payload: Result<Json<PushRequest>, JsonRejection>,
) -> Result<Json<PushResponse>, ApiError> {
    let started = Instant::now();
    let Json(request) = payload.map_err(ApiError::from_json_rejection)?;

    if request.protocol != PROTOCOL_VERSION {
        return Err(ApiError::ProtocolMismatch);
    }
    if request.changes.len() > MAX_PUSH_CHANGES {
        return Err(ApiError::PayloadTooLarge);
    }

    let mut transaction = state
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(ApiError::Database)?;
    let connection = &mut *transaction;

    let stored_device = devices::find(connection, device.id)
        .await
        .map_err(ApiError::Database)?
        .ok_or(ApiError::Unauthorized)?;
    if stored_device.is_revoked() {
        return Err(ApiError::DeviceRevoked);
    }

    let pruned_through = meta::pruned_through(connection).await?;
    let base_cursor = request.base_cursor.unwrap_or(stored_device.last_ack_seq);
    if base_cursor < pruned_through {
        let latest = high_water(connection).await?;
        return Err(ApiError::ResetRequired {
            pruned_through,
            latest,
        });
    }

    let received_at = store::now_rfc3339();
    let mut accepted = Vec::new();
    let mut rejected = Vec::new();
    let mut reassignments = Vec::new();

    for change in request.changes {
        let op_id = change.op_id;
        match apply_change(
            connection,
            &device.id,
            &received_at,
            change,
            &mut reassignments,
        )
        .await?
        {
            ChangeOutcome::Accepted => accepted.push(op_id),
            ChangeOutcome::Rejected { code, current } => {
                tracing::debug!(%op_id, code, "push change rejected");
                rejected.push(RejectedChange {
                    op_id,
                    code: code.to_owned(),
                    current,
                });
            }
        }
    }

    if !accepted.is_empty() && meta::get(connection, meta::INITIALIZED_AT).await?.is_none() {
        meta::set(connection, meta::INITIALIZED_AT, &received_at).await?;
    }

    let latest = high_water(connection).await?;
    devices::update_last_seen(connection, device.id, &received_at).await?;
    transaction.commit().await.map_err(ApiError::Database)?;

    state.events.notify(latest);

    tracing::info!(
        device_id = %device.id,
        changes = accepted.len() + rejected.len(),
        accepted = accepted.len(),
        rejected = rejected.len(),
        cursor = latest,
        duration_ms = started.elapsed().as_millis() as u64,
        "push batch applied"
    );

    Ok(Json(PushResponse {
        cursor: latest,
        accepted,
        rejected,
        number_reassignments: reassignments,
    }))
}

async fn apply_change(
    connection: &mut SqliteConnection,
    device_id: &Uuid,
    received_at: &str,
    mut change: Change,
    reassignments: &mut Vec<NumberReassignment>,
) -> Result<ChangeOutcome, ApiError> {
    // Server-supplied fields are never trusted from the client.
    change.seq = None;
    change.device_id = None;
    change.received_at = None;

    if change.hlc.node != *device_id
        || change
            .field_hlcs
            .values()
            .any(|field_hlc| field_hlc.node != *device_id)
    {
        return Ok(ChangeOutcome::invalid());
    }

    if change.op == ChangeOp::Delete {
        // Deletes carry neither a document nor field HLCs.
        change.payload = None;
        change.field_hlcs.clear();
    } else if change.payload.as_ref().is_some_and(document_too_large) {
        return Ok(ChangeOutcome::invalid());
    }

    if validate_change(&change).is_err() {
        return Ok(ChangeOutcome::invalid());
    }

    if changes::exists_op_id(connection, change.op_id).await? {
        return Ok(ChangeOutcome::Accepted);
    }

    let current = entities::get(connection, change.entity_type, &change.entity_id).await?;

    match change.op {
        ChangeOp::Delete => {
            apply_delete(connection, device_id, current, &change, received_at).await
        }
        ChangeOp::Upsert => {
            apply_upsert(
                connection,
                device_id,
                current,
                &mut change,
                received_at,
                reassignments,
            )
            .await
        }
    }
}

fn document_too_large(payload: &Value) -> bool {
    serde_json::to_vec(payload).map_or(true, |bytes| bytes.len() > MAX_DOCUMENT_BYTES)
}

async fn apply_delete(
    connection: &mut SqliteConnection,
    device_id: &Uuid,
    current: Option<entities::Entity>,
    change: &Change,
    received_at: &str,
) -> Result<ChangeOutcome, ApiError> {
    let state = current.as_ref().map(to_entity_state);
    let outcome = merge_delete(change.entity_type, state.as_ref(), change.hlc);

    if outcome.rejected.is_some() {
        return Ok(ChangeOutcome::invalid());
    }

    if let Some(current) = &current
        && outcome.is_stale()
    {
        return Ok(ChangeOutcome::with_current(error_code::STALE, current));
    }

    if let Some(next) = outcome.state.filter(|_| outcome.applied) {
        persist_state(connection, change, &next, received_at).await?;
        changes::append(connection, *device_id, change, received_at).await?;
        return Ok(ChangeOutcome::Accepted);
    }

    // Already deleted, or a repeated delete: the outbox row is done.
    Ok(ChangeOutcome::Accepted)
}

async fn apply_upsert(
    connection: &mut SqliteConnection,
    device_id: &Uuid,
    current: Option<entities::Entity>,
    change: &mut Change,
    received_at: &str,
    reassignments: &mut Vec<NumberReassignment>,
) -> Result<ChangeOutcome, ApiError> {
    if let Some(current) = &current
        && current.deleted
    {
        return Ok(ChangeOutcome::with_current(error_code::DELETED, current));
    }

    if change.entity_type == EntityType::Issue
        && !resolve_number(connection, device_id, change, reassignments).await?
    {
        return Ok(ChangeOutcome::invalid());
    }

    let state = current.as_ref().map(to_entity_state);
    let outcome = merge_upsert(state.as_ref(), change);

    match outcome.rejected {
        Some(RejectReason::Deleted) => {
            return Ok(match &current {
                Some(current) => ChangeOutcome::with_current(error_code::DELETED, current),
                None => ChangeOutcome::invalid(),
            });
        }
        Some(_) => return Ok(ChangeOutcome::invalid()),
        None => {}
    }

    if outcome.is_stale() {
        return Ok(match &current {
            Some(current) => ChangeOutcome::with_current(error_code::STALE, current),
            None => ChangeOutcome::invalid(),
        });
    }

    if !outcome.applied() {
        // Equal HLCs: the change is an idempotent replay; nothing to append.
        return Ok(ChangeOutcome::Accepted);
    }

    persist_state(connection, change, &outcome.state, received_at).await?;
    changes::append(connection, *device_id, change, received_at).await?;
    Ok(ChangeOutcome::Accepted)
}

/// Keeps issue numbers server-owned: a new issue must use a free number from
/// one of the pushing device's reserved blocks, otherwise the server allocates
/// one and reports the mapping. Updates always keep the stored number.
async fn resolve_number(
    connection: &mut SqliteConnection,
    device_id: &Uuid,
    change: &mut Change,
    reassignments: &mut Vec<NumberReassignment>,
) -> Result<bool, ApiError> {
    if let Some(stored) = numbers::number_for_entity(connection, &change.entity_id).await? {
        set_payload_number(&mut change.payload, stored);
        change.field_hlcs.remove("number");
        return Ok(true);
    }

    let Some(requested) = change
        .payload
        .as_ref()
        .and_then(|payload| payload.get("number"))
        .and_then(Value::as_u64)
    else {
        return Ok(false);
    };

    let in_block = numbers::number_in_device_block(connection, *device_id, requested).await?;
    let claimed =
        in_block && numbers::occupy_number(connection, requested, &change.entity_id).await?;

    let number = if claimed {
        requested
    } else {
        let allocated = numbers::allocate(connection).await?;
        numbers::occupy_number(connection, allocated, &change.entity_id).await?;
        if requested != allocated {
            // Give the server-assigned number a strictly newer field HLC. The
            // pushing device's local state still has the requested number at
            // the original HLC; raising it lets the next pull repair the local
            // row even when the push response (and its mapping) was lost.
            let number_hlc = change
                .field_hlcs
                .get("number")
                .copied()
                .unwrap_or(change.hlc);
            change.field_hlcs.insert(
                "number".to_owned(),
                Hlc::next(Some(&number_hlc), number_hlc.physical_ms, number_hlc.node),
            );
            reassignments.push(NumberReassignment {
                entity_id: change.entity_id.clone(),
                old: requested,
                new: allocated,
            });
        }
        allocated
    };

    set_payload_number(&mut change.payload, number);
    Ok(true)
}

fn set_payload_number(payload: &mut Option<Value>, number: u64) {
    if let Some(Value::Object(document)) = payload {
        document.insert("number".to_owned(), Value::from(number));
    }
}

fn to_entity_state(entity: &entities::Entity) -> EntityState {
    EntityState {
        payload: entity.payload.clone(),
        field_hlcs: entity.field_hlcs.clone(),
        updated_hlc: entity.updated_hlc,
        deleted: entity.deleted,
    }
}

async fn persist_state(
    connection: &mut SqliteConnection,
    change: &Change,
    state: &EntityState,
    received_at: &str,
) -> Result<(), ApiError> {
    let entity = entities::Entity {
        entity_type: change.entity_type,
        entity_id: change.entity_id.clone(),
        deleted: state.deleted,
        payload: state.payload.clone(),
        field_hlcs: state.field_hlcs.clone(),
        updated_hlc: state.updated_hlc,
        updated_at: received_at.to_owned(),
    };
    entities::upsert(connection, &entity)
        .await
        .map_err(ApiError::Database)
}
