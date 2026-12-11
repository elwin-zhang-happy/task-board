//! Local sync configuration: `<data_dir>/sync.json` and `<data_dir>/sync-key`.
//!
//! The key never enters the database, logs, or API responses. A missing or
//! unreadable configuration degrades to disabled instead of failing startup.

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// File that stores `enabled`, `server_url`, and `device_name`.
pub const SETTINGS_FILE: &str = "sync.json";
/// File that stores one complete device key on a single line.
pub const KEY_FILE: &str = "sync-key";

/// Device names match the sync hub's limit.
pub const MAX_DEVICE_NAME_CHARS: usize = 80;

const KEY_PREFIX: &str = "lstb_";
const KEY_SECRET_HEX_LEN: usize = 64;
const EXPOSED_KEY_PREFIX_CHARS: usize = 12;

/// Persisted settings. Kept separate from [`DeviceKey`] so the key is only
/// read when it is actually needed.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct StoredSettings {
    /// Whether the user turned synchronization on.
    pub enabled: bool,
    /// Normalized server base URL; empty when unset.
    pub server_url: String,
    /// User-visible device name; empty when unset.
    pub device_name: String,
}

/// A validated device key.
///
/// `Debug` is redacted. The complete key is only exposed through
/// [`Self::expose`], which the future transport layer will use for the
/// `Authorization: Bearer` header.
#[derive(Clone, Eq, PartialEq)]
pub struct DeviceKey {
    value: String,
    device_id: Uuid,
}

impl DeviceKey {
    /// Parses `lstb_<device uuid>_<64 lowercase hex characters>`.
    ///
    /// Mirrors `sync-server`'s `store::devices::parse_key`; the client must not
    /// accept anything the server would not issue.
    pub fn parse(raw: &str) -> Option<Self> {
        let key = raw.trim();
        let rest = key.strip_prefix(KEY_PREFIX)?;
        let (id, secret) = rest.rsplit_once('_')?;
        if secret.len() != KEY_SECRET_HEX_LEN
            || !secret
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return None;
        }
        let device_id = Uuid::parse_str(id).ok()?;
        Some(Self {
            value: key.to_owned(),
            device_id,
        })
    }

    /// Returns the device id embedded in the key.
    pub fn device_id(&self) -> Uuid {
        self.device_id
    }

    /// Returns the first characters shown in the UI, matching the server's
    /// `key_prefix` representation.
    pub fn prefix(&self) -> String {
        self.value.chars().take(EXPOSED_KEY_PREFIX_CHARS).collect()
    }

    /// Exposes the complete key to the transport layer.
    pub fn expose(&self) -> &str {
        &self.value
    }
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DeviceKey")
            .field("device_id", &self.device_id)
            .field("key", &"[REDACTED]")
            .finish()
    }
}

/// Result of reading the configuration files.
#[derive(Debug)]
pub struct LoadedConfig {
    /// Parsed settings, or defaults when the file is missing or corrupt.
    pub settings: StoredSettings,
    /// Valid key, if the key file exists and parses.
    pub key: Option<DeviceKey>,
    /// Human-readable reason the stored configuration could not be used.
    pub error: Option<String>,
}

impl LoadedConfig {
    /// Whether synchronization can actually run.
    pub fn is_usable(&self) -> bool {
        self.settings.enabled
            && !self.settings.server_url.is_empty()
            && self.key.is_some()
            && self.error.is_none()
    }
}

/// Reads both configuration files, degrading to disabled on any error.
pub fn load(data_dir: &Path) -> LoadedConfig {
    let mut error = None;
    let settings = match read_settings(data_dir) {
        Ok(settings) => settings,
        Err(message) => {
            error = Some(message);
            StoredSettings::default()
        }
    };
    let key = match read_key(data_dir) {
        Ok(key) => key,
        Err(message) => {
            if error.is_none() {
                error = Some(message);
            }
            None
        }
    };

    LoadedConfig {
        settings,
        key,
        error,
    }
}

fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SETTINGS_FILE)
}

fn key_path(data_dir: &Path) -> PathBuf {
    data_dir.join(KEY_FILE)
}

fn read_settings(data_dir: &Path) -> Result<StoredSettings, String> {
    match fs::read_to_string(settings_path(data_dir)) {
        Ok(contents) => serde_json::from_str(&contents).map_err(|error| {
            format!(
                "{} is not valid sync configuration: {error}",
                settings_path(data_dir).display()
            )
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(StoredSettings::default()),
        Err(error) => Err(format!(
            "failed to read {}: {error}",
            settings_path(data_dir).display()
        )),
    }
}

fn read_key(data_dir: &Path) -> Result<Option<DeviceKey>, String> {
    match fs::read_to_string(key_path(data_dir)) {
        Ok(contents) => {
            let contents = contents.trim();
            if contents.is_empty() {
                return Ok(None);
            }
            DeviceKey::parse(contents).map(Some).ok_or_else(|| {
                format!(
                    "{} does not contain a valid sync key",
                    key_path(data_dir).display()
                )
            })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!(
            "failed to read {}: {error}",
            key_path(data_dir).display()
        )),
    }
}

/// Writes `sync.json` as compact JSON with owner-only permissions.
pub fn save_settings(data_dir: &Path, settings: &StoredSettings) -> io::Result<()> {
    let contents = serde_json::to_vec_pretty(settings)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    write_private_file(&settings_path(data_dir), &contents)
}

/// Writes `sync-key` as one line with owner-only permissions.
pub fn save_key(data_dir: &Path, key: &DeviceKey) -> io::Result<()> {
    let mut contents = key.expose().as_bytes().to_vec();
    contents.push(b'\n');
    write_private_file(&key_path(data_dir), &contents)
}

/// Removes `sync-key`, ignoring a missing file.
pub fn remove_key(data_dir: &Path) -> io::Result<()> {
    match fs::remove_file(key_path(data_dir)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub(crate) fn write_private_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }

    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    io::Write::write_all(&mut file, contents)?;
    file.sync_all()?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }

    Ok(())
}

/// Validates and normalizes a sync server URL.
///
/// Only `http` and `https` are accepted. Trailing slashes are removed so paths
/// such as `/api/sync/push` always join with exactly one separator.
pub fn normalize_server_url(raw: &str) -> Result<String, UrlProblem> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(UrlProblem::Empty);
    }
    let (scheme, rest) = trimmed.split_once("://").ok_or(UrlProblem::Scheme)?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(UrlProblem::Scheme);
    }
    if rest.is_empty()
        || rest.chars().any(char::is_whitespace)
        || rest.contains('?')
        || rest.contains('#')
    {
        return Err(UrlProblem::Format);
    }
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return Err(UrlProblem::Format);
    }
    let rest = rest.trim_end_matches('/');
    Ok(format!("{scheme}://{rest}"))
}

/// Why a server URL was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlProblem {
    /// Whitespace-only or empty input.
    Empty,
    /// Not `http://` or `https://`.
    Scheme,
    /// Missing host or containing whitespace/query/fragment.
    Format,
}

/// Trims and validates a device name. An empty name is allowed and means
/// "use the default when connecting in M5".
pub fn normalize_device_name(raw: &str) -> Result<String, DeviceNameProblem> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > MAX_DEVICE_NAME_CHARS {
        return Err(DeviceNameProblem::TooLong);
    }
    Ok(trimmed.to_owned())
}

/// Why a device name was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceNameProblem {
    /// Exceeds [`MAX_DEVICE_NAME_CHARS`].
    TooLong,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_key(device_id: Uuid) -> String {
        format!("lstb_{device_id}_{}", "ab".repeat(32))
    }

    #[test]
    fn missing_files_mean_disabled_without_an_error() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let loaded = load(temp_dir.path());

        assert_eq!(loaded.settings, StoredSettings::default());
        assert!(!loaded.settings.enabled);
        assert!(loaded.key.is_none());
        assert!(loaded.error.is_none());
        assert!(!loaded.is_usable());
    }

    #[test]
    fn settings_and_key_roundtrip_with_owner_only_permissions() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        let settings = StoredSettings {
            enabled: true,
            server_url: "https://sync.example.com".to_owned(),
            device_name: "Workstation".to_owned(),
        };
        let device_id = Uuid::now_v7();
        let key = DeviceKey::parse(&valid_key(device_id)).expect("key should parse");

        save_settings(temp_dir.path(), &settings).expect("settings should save");
        save_key(temp_dir.path(), &key).expect("key should save");

        let loaded = load(temp_dir.path());
        assert_eq!(loaded.settings, settings);
        assert_eq!(
            loaded.key.as_ref().map(DeviceKey::device_id),
            Some(device_id)
        );
        assert!(loaded.error.is_none());
        assert!(loaded.is_usable());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for name in [SETTINGS_FILE, KEY_FILE] {
                let mode = fs::metadata(temp_dir.path().join(name))
                    .expect("file metadata")
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o777, 0o600, "{name} should be owner-only");
            }
        }
    }

    #[test]
    fn corrupt_settings_degrade_to_disabled() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        fs::write(temp_dir.path().join(SETTINGS_FILE), "{not json")
            .expect("corrupt file should be written");

        let loaded = load(temp_dir.path());
        assert!(!loaded.settings.enabled);
        assert!(loaded.error.is_some());
        assert!(!loaded.is_usable());
    }

    #[test]
    fn invalid_key_file_is_reported_and_disables_sync() {
        let temp_dir = tempfile::tempdir().expect("temporary directory");
        fs::write(temp_dir.path().join(KEY_FILE), "not-a-key\n")
            .expect("key file should be written");
        save_settings(
            temp_dir.path(),
            &StoredSettings {
                enabled: true,
                server_url: "https://sync.example.com".to_owned(),
                device_name: String::new(),
            },
        )
        .expect("settings should save");

        let loaded = load(temp_dir.path());
        assert!(loaded.key.is_none());
        assert!(loaded.error.is_some());
        assert!(!loaded.is_usable());
    }

    #[test]
    fn parses_only_the_server_key_format() {
        let device_id = Uuid::now_v7();
        let key = DeviceKey::parse(&format!("  {}  ", valid_key(device_id)))
            .expect("trimmed key should parse");
        assert_eq!(key.device_id(), device_id);
        assert_eq!(key.expose(), valid_key(device_id));
        assert_eq!(key.prefix(), valid_key(device_id)[..12]);

        for invalid in [
            String::new(),
            "lstb_short".to_owned(),
            format!("lstb_{device_id}_{}", "AB".repeat(32)),
            format!("lstb_{device_id}_{}", "ab".repeat(31)),
            format!("nope_{device_id}_{}", "ab".repeat(32)),
            format!("lstb_not-a-uuid_{}", "ab".repeat(32)),
        ] {
            assert!(DeviceKey::parse(&invalid).is_none(), "{invalid:?}");
        }
    }

    #[test]
    fn debug_never_prints_the_key() {
        let key = DeviceKey::parse(&valid_key(Uuid::now_v7())).expect("key should parse");
        let debug = format!("{key:?}");
        assert!(debug.contains("REDACTED"));
        assert!(!debug.contains(&key.expose()[12..]));
    }

    #[test]
    fn normalizes_and_rejects_server_urls() {
        assert_eq!(
            normalize_server_url("  HTTPS://Sync.Example.com/base/  "),
            Ok("https://Sync.Example.com/base".to_owned())
        );
        assert_eq!(
            normalize_server_url("http://127.0.0.1:17830"),
            Ok("http://127.0.0.1:17830".to_owned())
        );

        assert_eq!(normalize_server_url("   "), Err(UrlProblem::Empty));
        assert_eq!(normalize_server_url("ftp://host"), Err(UrlProblem::Scheme));
        assert_eq!(normalize_server_url("host:1234"), Err(UrlProblem::Scheme));
        assert_eq!(normalize_server_url("http://"), Err(UrlProblem::Format));
        assert_eq!(
            normalize_server_url("http://host/path?x=1"),
            Err(UrlProblem::Format)
        );
        assert_eq!(
            normalize_server_url("http://host/path#frag"),
            Err(UrlProblem::Format)
        );
        assert_eq!(
            normalize_server_url("http://ho st"),
            Err(UrlProblem::Format)
        );
    }

    #[test]
    fn device_name_is_trimmed_and_capped() {
        assert_eq!(normalize_device_name("  Desk  "), Ok("Desk".to_owned()));
        assert_eq!(normalize_device_name(""), Ok(String::new()));
        let long = "d".repeat(MAX_DEVICE_NAME_CHARS + 1);
        assert_eq!(
            normalize_device_name(&long),
            Err(DeviceNameProblem::TooLong)
        );
    }
}
