//! Sync hub library: configuration, storage, and HTTP API.
//!
//! The `sync-server` binary stays a thin CLI wrapper around this library so
//! integration tests can drive the real router without a separate process.

/// Stable service name reported by health checks and logs.
pub const SERVICE_NAME: &str = "lighthouse-sync";

#[cfg(test)]
mod tests {
    use super::SERVICE_NAME;

    #[test]
    fn service_name_is_stable() {
        assert_eq!(SERVICE_NAME, "lighthouse-sync");
    }
}
