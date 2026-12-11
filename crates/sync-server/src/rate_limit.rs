//! Per-IP throttling of failed authentication attempts.

use std::{
    collections::HashMap,
    net::IpAddr,
    time::{Duration, Instant},
};

use tokio::sync::Mutex;

/// Failed attempts allowed per IP inside one window (docs/sync.md §7.8).
pub const MAX_FAILURES_PER_WINDOW: u32 = 20;
/// Fixed failure window.
pub const FAILURE_WINDOW: Duration = Duration::from_secs(60);
/// Above this many tracked peers, expired windows are dropped.
const MAX_TRACKED_PEERS: usize = 1024;

/// Fixed-window counter of failed key attempts, keyed by client IP.
#[derive(Debug)]
pub struct FailureLimiter {
    window: Duration,
    failures: Mutex<HashMap<IpAddr, Window>>,
}

#[derive(Debug, Clone, Copy)]
struct Window {
    started: Instant,
    failures: u32,
}

impl Default for FailureLimiter {
    fn default() -> Self {
        Self::with_window(FAILURE_WINDOW)
    }
}

impl FailureLimiter {
    pub fn with_window(window: Duration) -> Self {
        Self {
            window,
            failures: Mutex::new(HashMap::new()),
        }
    }

    /// True when this IP already exhausted its failed attempts.
    pub async fn is_limited(&self, ip: IpAddr) -> bool {
        let failures = self.failures.lock().await;
        failures.get(&ip).is_some_and(|window| {
            window.started.elapsed() < self.window && window.failures >= MAX_FAILURES_PER_WINDOW
        })
    }

    /// Counts one failed attempt and starts a new window after expiry.
    pub async fn record_failure(&self, ip: IpAddr) {
        let now = Instant::now();
        let mut failures = self.failures.lock().await;

        if failures.len() >= MAX_TRACKED_PEERS {
            failures.retain(|_, window| window.started.elapsed() < self.window);
            // A flood of unique spoofed addresses can keep every entry fresh;
            // evict the oldest window so the map stays bounded.
            if failures.len() >= MAX_TRACKED_PEERS
                && let Some(oldest) = failures
                    .iter()
                    .min_by_key(|(_, window)| window.started)
                    .map(|(ip, _)| *ip)
            {
                failures.remove(&oldest);
            }
        }

        let window = failures.entry(ip).or_insert(Window {
            started: now,
            failures: 0,
        });
        if window.started.elapsed() >= self.window {
            *window = Window {
                started: now,
                failures: 1,
            };
        } else {
            window.failures = window.failures.saturating_add(1);
        }
    }

    #[cfg(test)]
    pub(crate) async fn tracked_len(&self) -> usize {
        self.failures.lock().await.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([127, 0, 0, last])
    }

    #[tokio::test]
    async fn blocks_after_twenty_failures_for_that_ip_only() {
        let limiter = FailureLimiter::default();
        for _ in 0..MAX_FAILURES_PER_WINDOW - 1 {
            limiter.record_failure(ip(1)).await;
        }
        assert!(!limiter.is_limited(ip(1)).await);
        assert!(!limiter.is_limited(ip(2)).await);

        limiter.record_failure(ip(1)).await;
        assert!(limiter.is_limited(ip(1)).await);
        assert!(!limiter.is_limited(ip(2)).await);
    }

    #[tokio::test]
    async fn window_expiry_clears_the_block() {
        let limiter = FailureLimiter::with_window(Duration::from_millis(20));
        for _ in 0..MAX_FAILURES_PER_WINDOW {
            limiter.record_failure(ip(1)).await;
        }
        assert!(limiter.is_limited(ip(1)).await);

        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!limiter.is_limited(ip(1)).await);

        limiter.record_failure(ip(1)).await;
        assert!(!limiter.is_limited(ip(1)).await);
    }

    #[tokio::test]
    async fn tracked_peers_stay_bounded_under_unique_ips() {
        let limiter = FailureLimiter::default();
        for n in 0..(MAX_TRACKED_PEERS + 100) {
            let ip = IpAddr::from([
                10,
                ((n >> 16) & 0xff) as u8,
                ((n >> 8) & 0xff) as u8,
                (n & 0xff) as u8,
            ]);
            limiter.record_failure(ip).await;
        }
        assert!(limiter.tracked_len().await <= MAX_TRACKED_PEERS);
    }
}
