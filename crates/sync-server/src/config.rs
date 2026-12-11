//! Sync server configuration and startup guards.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};

/// Default listen address; loopback only.
pub const DEFAULT_BIND: &str = "127.0.0.1:17830";
/// Default data directory relative to the working directory.
pub const DEFAULT_DATA_DIR: &str = "sync-data";
/// Workspace name used when `serve` has to create the workspace row.
pub const DEFAULT_WORKSPACE_NAME: &str = "Lighthouse Task Board";

/// Certificate and key files for built-in TLS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsConfig {
    pub cert: PathBuf,
    pub key: PathBuf,
}

/// Everything the server needs before it opens the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub data_dir: PathBuf,
    pub bind: SocketAddr,
    pub tls: Option<TlsConfig>,
    pub allow_insecure_http: bool,
    pub trust_proxy: bool,
}

impl Config {
    /// Builds a loopback HTTP configuration with the default data directory.
    pub fn new(data_dir: impl Into<PathBuf>) -> anyhow::Result<Self> {
        Ok(Self {
            data_dir: data_dir.into(),
            bind: DEFAULT_BIND
                .parse()
                .expect("default bind is a valid address"),
            tls: None,
            allow_insecure_http: false,
            trust_proxy: false,
        })
    }

    /// Creates any missing data directory.
    pub fn prepare_data_dir(&self) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.data_dir).with_context(|| {
            format!(
                "failed to create data directory {}",
                self.data_dir.display()
            )
        })
    }

    /// Rejects configurations that would expose plaintext credentials outside
    /// the machine, and TLS files that do not exist.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !self.bind.ip().is_loopback() && self.tls.is_none() && !self.allow_insecure_http {
            bail!(
                "refusing to bind {} without TLS; configure --tls-cert/--tls-key, \
                 or pass --allow-insecure-http for a trusted network",
                self.bind
            );
        }

        if let Some(tls) = &self.tls {
            require_file(&tls.cert, "TLS certificate")?;
            require_file(&tls.key, "TLS private key")?;
        }

        Ok(())
    }
}

fn require_file(path: &Path, label: &str) -> anyhow::Result<()> {
    if !path.is_file() {
        bail!("{label} file does not exist: {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tls() -> TlsConfig {
        TlsConfig {
            cert: PathBuf::from("cert.pem"),
            key: PathBuf::from("key.pem"),
        }
    }

    #[test]
    fn default_bind_is_loopback() {
        let config = Config::new("sync-data").unwrap();
        assert_eq!(config.bind.to_string(), DEFAULT_BIND);
        assert!(config.bind.ip().is_loopback());
    }

    #[test]
    fn plaintext_loopback_is_allowed() {
        Config::new("sync-data").unwrap().validate().unwrap();
    }

    #[test]
    fn plaintext_non_loopback_is_rejected_by_default() {
        let mut config = Config::new("sync-data").unwrap();
        config.bind = "0.0.0.0:17830".parse().unwrap();
        let error = config.validate().unwrap_err().to_string();
        assert!(error.contains("without TLS"), "unexpected error: {error}");
    }

    #[test]
    fn plaintext_non_loopback_can_be_allowed_explicitly() {
        let mut config = Config::new("sync-data").unwrap();
        config.bind = "0.0.0.0:17830".parse().unwrap();
        config.allow_insecure_http = true;
        config.validate().unwrap();
    }

    #[test]
    fn tls_allows_non_loopback_but_requires_existing_files() {
        let mut config = Config::new("sync-data").unwrap();
        config.bind = "0.0.0.0:17830".parse().unwrap();
        config.tls = Some(tls());

        let error = config.validate().unwrap_err().to_string();
        assert!(
            error.contains("TLS certificate"),
            "unexpected error: {error}"
        );

        let temp_dir = tempfile::tempdir().unwrap();
        let cert = temp_dir.path().join("cert.pem");
        let key = temp_dir.path().join("key.pem");
        std::fs::write(&cert, "cert").unwrap();
        std::fs::write(&key, "key").unwrap();
        config.tls = Some(TlsConfig { cert, key });
        config.validate().unwrap();
    }
}
