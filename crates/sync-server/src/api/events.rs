//! `GET /api/sync/events`: SSE cursor notifications.

use std::{convert::Infallible, time::Duration};

use axum::{
    Extension,
    extract::State,
    response::sse::{Event, KeepAlive, Sse},
};
use futures_util::stream::{Stream, unfold};
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;

use crate::{auth::AuthenticatedDevice, state::AppState};

/// Sends an empty comment line every 15 seconds so proxies keep the stream open.
const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// Streams `sync.available` events with the newest cursor.
///
/// No history is replayed: after a reconnect the client pulls from its own
/// cursor. A slow subscriber only sees `Lagged` and skips notifications.
pub async fn events(
    State(state): State<AppState>,
    Extension(_device): Extension<AuthenticatedDevice>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let receiver = state.events.subscribe();

    let stream = unfold(receiver, |mut receiver| async move {
        loop {
            match receiver.recv().await {
                Ok(cursor) => {
                    let event = Event::default()
                        .event("sync.available")
                        .data(json!({ "cursor": cursor }).to_string());
                    return Some((Ok(event), receiver));
                }
                Err(RecvError::Lagged(skipped)) => {
                    tracing::warn!(skipped, "SSE client lagged; keeping only new notifications");
                }
                Err(RecvError::Closed) => return None,
            }
        }
    });

    Sse::new(stream).keep_alive(KeepAlive::new().interval(KEEP_ALIVE).text("keep-alive"))
}
