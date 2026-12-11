//! Shared state passed to every route.

use std::sync::Arc;

use tokio::sync::Semaphore;

use crate::{config::Config, db, rate_limit::FailureLimiter, sse::EventHub};

/// Concurrent snapshot streams allowed before new ones get 429. Kept below the
/// pool size so a stalled reader cannot starve authentication or writes.
pub const MAX_SNAPSHOT_STREAMS: usize = 2;

/// Database pool, validated configuration, failed-auth throttle, and the SSE
/// notification hub.
#[derive(Clone)]
pub struct AppState {
    pub pool: db::DatabasePool,
    pub config: Arc<Config>,
    pub auth_failures: Arc<FailureLimiter>,
    pub events: Arc<EventHub>,
    pub snapshot_slots: Arc<Semaphore>,
}

impl AppState {
    pub fn new(pool: db::DatabasePool, config: Config) -> Self {
        Self {
            pool,
            config: Arc::new(config),
            auth_failures: Arc::new(FailureLimiter::default()),
            events: Arc::new(EventHub::new()),
            snapshot_slots: Arc::new(Semaphore::new(MAX_SNAPSHOT_STREAMS)),
        }
    }

    /// Validates configuration, opens the database, and ensures workspace
    /// defaults before the first request.
    ///
    /// # Errors
    ///
    /// Returns an error for an unsafe bind configuration or a database that
    /// cannot be opened, backed up, or migrated.
    pub async fn initialize(config: Config) -> anyhow::Result<Self> {
        config.validate()?;
        let pool = db::initialize_data_dir(&config.data_dir).await?;
        Ok(Self::new(pool, config))
    }
}
