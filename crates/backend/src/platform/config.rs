use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
};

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

    /// Returns the directory that holds runtime data next to the database.
    ///
    /// The desktop app points the database at its app-data directory, so this
    /// resolves to the same place. A relative database path falls back to the
    /// current directory, and an in-memory database uses the current directory
    /// because it has no file location to derive one from.
    pub fn data_dir(&self) -> PathBuf {
        let without_scheme = self
            .database_url
            .strip_prefix("sqlite://")
            .or_else(|| self.database_url.strip_prefix("sqlite:"))
            .unwrap_or(&self.database_url);
        let file = without_scheme
            .split('?')
            .next()
            .filter(|file| !file.is_empty() && *file != ":memory:");

        file.and_then(|file| Path::new(file).parent())
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(
                || std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                Path::to_path_buf,
            )
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self::new(
            "sqlite://lighthouse-task-board.db?mode=rwc",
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

        assert_eq!(
            config.database_url(),
            "sqlite://lighthouse-task-board.db?mode=rwc"
        );
        assert_eq!(
            config.bind_addr(),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 17820)
        );
    }

    #[test]
    fn data_dir_is_the_database_directory() {
        let config = AppConfig::new(
            "sqlite:///Users/agent/Library/Application Support/Lighthouse Task Board/lighthouse-task-board.db?mode=rwc",
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 17820),
        );

        assert_eq!(
            config.data_dir(),
            PathBuf::from("/Users/agent/Library/Application Support/Lighthouse Task Board")
        );
    }

    #[test]
    fn data_dir_falls_back_to_the_current_directory_for_memory_databases() {
        let config = AppConfig::new(
            "sqlite::memory:",
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 17820),
        );

        assert_eq!(
            config.data_dir(),
            std::env::current_dir().expect("current directory should exist")
        );
    }
}
