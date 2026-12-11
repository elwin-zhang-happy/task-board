//! Debounced cursor notifications for `GET /api/sync/events`.
//!
//! Pushes never wait for subscribers: [`EventHub::notify`] only records the
//! newest cursor and schedules one broadcast per debounce window. A client that
//! falls behind receives `Lagged` and silently skips to the next notification;
//! it catches up by pulling with its own cursor, so no data is lost.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use tokio::sync::broadcast;

/// Coalescing window from `docs/sync.md` §7.4.
pub const DEBOUNCE: Duration = Duration::from_millis(200);

/// Notifications a slow client may fall behind before it only sees `Lagged`.
const CHANNEL_CAPACITY: usize = 64;

/// Broadcast side of the cursor notification channel.
pub struct EventHub {
    sender: broadcast::Sender<u64>,
    pending: Mutex<Option<u64>>,
    scheduled: AtomicBool,
}

impl EventHub {
    pub fn new() -> Self {
        let (sender, _receiver) = broadcast::channel(CHANNEL_CAPACITY);
        Self {
            sender,
            pending: Mutex::new(None),
            scheduled: AtomicBool::new(false),
        }
    }

    /// Subscribes to cursor notifications; each value is the latest cursor to
    /// pull from.
    pub fn subscribe(&self) -> broadcast::Receiver<u64> {
        self.sender.subscribe()
    }

    /// Records `cursor` and arranges a single broadcast after [`DEBOUNCE`].
    ///
    /// Notifications arriving inside the window are coalesced to the greatest
    /// cursor. The call never blocks and never touches subscriber sockets.
    pub fn notify(self: &Arc<Self>, cursor: u64) {
        if self.sender.receiver_count() == 0 {
            return;
        }

        {
            let mut pending = self.pending.lock().expect("event hub lock poisoned");
            *pending = Some(pending.map_or(cursor, |current| current.max(cursor)));
            if self.scheduled.swap(true, Ordering::SeqCst) {
                return;
            }
        }

        let hub = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(DEBOUNCE).await;
            hub.scheduled.store(false, Ordering::SeqCst);
            let cursor = hub.pending.lock().expect("event hub lock poisoned").take();
            if let Some(cursor) = cursor {
                let _ = hub.sender.send(cursor);
            }
        });
    }
}

impl Default for EventHub {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn notifications_are_coalesced_to_the_newest_cursor() {
        let hub = Arc::new(EventHub::new());
        let mut receiver = hub.subscribe();

        hub.notify(1);
        hub.notify(3);
        hub.notify(2);

        let cursor = tokio::time::timeout(Duration::from_secs(1), receiver.recv())
            .await
            .expect("notification should arrive")
            .expect("hub should stay open");
        assert_eq!(cursor, 3);
        assert!(
            receiver.try_recv().is_err(),
            "only one broadcast per window"
        );
    }

    #[tokio::test]
    async fn notifications_without_subscribers_do_not_schedule_work() {
        let hub = Arc::new(EventHub::new());
        hub.notify(9);
        assert!(!hub.scheduled.load(Ordering::SeqCst));
        assert!(hub.pending.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn slow_subscribers_lag_instead_of_blocking_sends() {
        let hub = Arc::new(EventHub::new());
        let mut receiver = hub.subscribe();

        let sent = CHANNEL_CAPACITY as u64 + 10;
        for cursor in 0..sent {
            hub.sender.send(cursor).expect("broadcast never blocks");
        }

        assert!(matches!(
            receiver.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(_))
        ));
        assert_eq!(
            receiver.try_recv().expect("oldest retained value"),
            sent - CHANNEL_CAPACITY as u64
        );
    }
}
