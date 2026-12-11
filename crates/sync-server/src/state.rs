//! Shared state passed to every route.

use std::sync::Arc;

use crate::{config::Config, db, rate_limit::FailureLimiter, sse::EventHub};

/// Database pool, validated configuration, failed-auth throttle, and the SSE
/// notification hub.
#[derive(Clone)]
pub struct AppState {
    pub pool: db::DatabasePool,
    pub config: Arc<Config>,
    pub auth_failures: Arc<FailureLimiter>,
    pub events: Arc<EventHub>,
}

impl AppState {
    pub fn new(pool: db::DatabasePool, config: Config) -> Self {
        Self {
            pool,
            config: Arc::new(config),
            auth_failures: Arc::new(FailureLimiter::default()),
            events: Arc::new(EventHub::new()),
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
