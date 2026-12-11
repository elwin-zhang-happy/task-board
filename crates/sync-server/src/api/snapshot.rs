//! `GET /api/sync/snapshot`: streamed NDJSON of every live entity.
//!
//! The snapshot is read inside one SQLite transaction, so the cursor in the
//! final `end` line matches the entity states that were streamed. Changes
//! committed after that snapshot have a larger sequence number and are picked
//! up by the client's next pull.

use std::{convert::Infallible, time::Duration};

use axum::{
    Extension,
    body::{Body, Bytes},
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use futures_util::stream::unfold;
use lighthouse_task_board_sync_core::protocol::{EntityType, SnapshotLine};
use tokio::sync::mpsc;

use crate::{
    auth::AuthenticatedDevice,
    db::DatabasePool,
    error::ApiError,
    state::AppState,
    store::{entities, numbers},
};

use super::shared::high_water;

/// Entities fetched per page; only one page is held in memory at a time.
const PAGE_SIZE: u32 = 256;
/// Chunks buffered ahead of a slow client before the producer waits.
const CHANNEL_CAPACITY: usize = 8;
/// A client that stops reading should not pin a connection forever.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// Streams the workspace snapshot in dependency order:
/// project → label → issue → comment → activity, then `end`.
///
/// # Errors
///
/// Returns 500 when the database cannot be opened for the snapshot.
pub async fn snapshot(
    State(state): State<AppState>,
    Extension(_device): Extension<AuthenticatedDevice>,
) -> Result<Response, ApiError> {
    let permit = state
        .snapshot_slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::RateLimited)?;
    let (sender, receiver) = mpsc::channel::<Bytes>(CHANNEL_CAPACITY);
    let pool = state.pool.clone();

    // The producer holds the read transaction, a pool connection, and the
    // snapshot permit for the duration of the stream; dropping the response
    // body closes the channel and stops it, releasing all three.
    tokio::spawn(async move {
        let _permit = permit;
        if let Err(error) = produce_snapshot(pool, sender).await {
            tracing::error!(%error, "snapshot stream failed");
        }
    });

    let stream = unfold(receiver, |mut receiver| async move {
        receiver
            .recv()
            .await
            .map(|chunk| (Ok::<Bytes, Infallible>(chunk), receiver))
    });

    Ok((
        [(header::CONTENT_TYPE, "application/x-ndjson")],
        Body::from_stream(stream),
    )
        .into_response())
}

async fn produce_snapshot(pool: DatabasePool, sender: mpsc::Sender<Bytes>) -> anyhow::Result<()> {
    let mut transaction = pool.begin().await?;
    let cursor = high_water(&mut transaction).await?;
    let next_number = numbers::next_number(&mut transaction).await?;

    for entity_type in EntityType::ALL {
        let mut after: Option<String> = None;
        loop {
            let page = entities::list_live_by_type_page(
                &mut transaction,
                entity_type,
                after.as_deref(),
                PAGE_SIZE,
            )
            .await?;
            if page.is_empty() {
                break;
            }

            let mut chunk = String::new();
            for entity in &page {
                let line = SnapshotLine::Entity {
                    entity_type: entity.entity_type,
                    entity_id: entity.entity_id.clone(),
                    deleted: entity.deleted,
                    payload: entity.payload.clone(),
                    field_hlcs: entity.field_hlcs.clone(),
                    updated_hlc: entity.updated_hlc,
                };
                chunk.push_str(&serde_json::to_string(&line)?);
                chunk.push('\n');
            }

            after = page.last().map(|entity| entity.entity_id.clone());
            if !send_chunk(&sender, chunk).await? {
                // The client disconnected; dropping the transaction rolls it
                // back and returns the connection to the pool.
                return Ok(());
            }
        }
    }

    let mut chunk = serde_json::to_string(&SnapshotLine::End {
        cursor,
        next_number,
    })?;
    chunk.push('\n');
    let _ = send_chunk(&sender, chunk).await?;

    transaction.commit().await?;
    Ok(())
}

/// Sends one chunk with an idle deadline. `false` means the client is gone.
async fn send_chunk(sender: &mpsc::Sender<Bytes>, chunk: String) -> anyhow::Result<bool> {
    match tokio::time::timeout(SEND_TIMEOUT, sender.send(Bytes::from(chunk))).await {
        Ok(Ok(())) => Ok(true),
        Ok(Err(_)) => Ok(false),
        Err(_) => anyhow::bail!("snapshot client stopped reading"),
    }
}
