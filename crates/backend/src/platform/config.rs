use std::net::{IpAddr, Ipv4Addr, SocketAddr};

/// Runtime configuration for a backend instance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppConfig {
    database_url: String,
    bind_addr: SocketAddr,
}

impl AppConfig {
    /// Creates configuration from a database URL and server bind address.
    pub fn new(database_url: impl Into<String>, bind_addr: SocketAddr) -> Self {
        Self {
            database_url: database_url.into(),
            bind_addr,
        }
    }

    /// Returns the SQLite connection URL.
    pub fn database_url(&self) -> &str {
        &self.database_url
    }

    /// Returns the address the HTTP server binds to.
    pub const fn bind_addr(&self) -> SocketAddr {
        self.bind_addr
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self::new(
            "sqlite://task-board.db?mode=rwc",
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 17820),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_uses_localhost_and_expected_port() {
        let config = AppConfig::default();

        assert_eq!(config.database_url(), "sqlite://task-board.db?mode=rwc");
        assert_eq!(
            config.bind_addr(),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 17820)
        );
    }
}
