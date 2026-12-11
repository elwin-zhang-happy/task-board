//! Local administration commands: `init` and `key ...`.
//!
//! These open the same SQLite file as a running server, so a newly created key
//! works immediately and a revoked key stops working on the next request.

use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::{
    db::{self, Workspace},
    store::devices::{self, Device, DeviceError},
};

/// Result of `sync-server init`.
#[derive(Debug, Clone)]
pub struct InitOutcome {
    pub workspace: Workspace,
    pub created: bool,
    pub database_path: PathBuf,
}

/// A newly issued key, shown by the CLI exactly once.
pub struct KeyOutcome {
    pub device: Device,
    pub key: String,
}

impl std::fmt::Debug for KeyOutcome {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("KeyOutcome")
            .field("device", &self.device)
            .field("key", &"[REDACTED]")
            .finish()
    }
}

/// Creates the data directory/database and the singleton workspace.
///
/// Repeating the command keeps the existing workspace id and name.
///
/// # Errors
///
/// Returns an error when the database cannot be initialized or the workspace
/// name is invalid.
pub async fn init(data_dir: &Path, name: &str) -> anyhow::Result<InitOutcome> {
    let pool = db::initialize_database(data_dir).await?;
    let existing = db::load_workspace(&pool).await?;
    let workspace = db::ensure_workspace(&pool, name).await?;
    db::ensure_number_counter(&pool).await?;

    Ok(InitOutcome {
        workspace,
        created: existing.is_none(),
        database_path: data_dir.join(db::DATABASE_FILE),
    })
}

/// Creates a device and returns its one-time key.
///
/// # Errors
///
/// Returns an error when the data directory cannot be opened or the name is
/// invalid.
pub async fn create_key(data_dir: &Path, name: &str) -> anyhow::Result<KeyOutcome> {
    let pool = db::initialize_data_dir(data_dir).await?;
    let mut connection = pool.acquire().await?;
    let (device, key) = devices::create(&mut connection, name).await?;
    Ok(KeyOutcome { device, key })
}

/// Lists devices with their key prefix (never the key).
///
/// # Errors
///
/// Returns an error when the data directory cannot be opened.
pub async fn list_keys(data_dir: &Path) -> anyhow::Result<Vec<Device>> {
    let pool = db::initialize_data_dir(data_dir).await?;
    let mut connection = pool.acquire().await?;
    Ok(devices::list(&mut connection).await?)
}

/// Issues a new key for an existing device, keeping its id and number blocks.
///
/// # Errors
///
/// Returns an error when the target is missing, ambiguous, or revoked.
pub async fn rotate_key(data_dir: &Path, target: &str) -> anyhow::Result<KeyOutcome> {
    let pool = db::initialize_data_dir(data_dir).await?;
    let mut connection = pool.acquire().await?;
    let device = resolve_device(&mut connection, target).await?;
    let (device, key) = devices::rotate(&mut connection, device.id).await?;
    Ok(KeyOutcome { device, key })
}

/// Revokes a device. Its key stops working immediately.
///
/// # Errors
///
/// Returns an error when the target is missing or ambiguous.
pub async fn revoke_key(data_dir: &Path, target: &str) -> anyhow::Result<Device> {
    let pool = db::initialize_data_dir(data_dir).await?;
    let mut connection = pool.acquire().await?;
    let device = resolve_device(&mut connection, target).await?;
    Ok(devices::revoke(&mut connection, device.id).await?)
}

/// Resolves a CLI target: a device UUID or an exact display name.
///
/// # Errors
///
/// Returns an error when nothing matches or a name matches several devices.
pub async fn resolve_device(
    connection: &mut sqlx_sqlite::SqliteConnection,
    target: &str,
) -> Result<Device, DeviceError> {
    if let Ok(id) = Uuid::parse_str(target) {
        return devices::find(connection, id)
            .await?
            .ok_or_else(|| DeviceError::NotFound(target.to_owned()));
    }

    let matches = devices::find_by_name(connection, target).await?;
    match matches.len() {
        0 => Err(DeviceError::NotFound(target.to_owned())),
        1 => Ok(matches.into_iter().next().expect("length checked")),
        _ => Err(DeviceError::AmbiguousName(target.to_owned())),
    }
}

/// Renders `key list` as an aligned table.
pub fn format_device_list(devices: &[Device]) -> String {
    let mut lines = vec![format!(
        "{:<36}  {:<24}  {:<12}  {:<20}  {:>6}  STATUS",
        "ID", "NAME", "PREFIX", "LAST SEEN", "ACK"
    )];
    for device in devices {
        lines.push(format!(
            "{:<36}  {:<24}  {:<12}  {:<20}  {:>6}  {}",
            device.id,
            truncate(&device.name, 24),
            device.key_prefix,
            device.last_seen_at.as_deref().unwrap_or("-"),
            device.last_ack_seq,
            if device.is_revoked() {
                "revoked"
            } else {
                "active"
            },
        ));
    }
    lines.join("\n")
}

fn truncate(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_owned();
    }
    let mut truncated: String = value.chars().take(limit.saturating_sub(1)).collect();
    truncated.push('…');
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn init_temp() -> tempfile::TempDir {
        let temp_dir = tempfile::tempdir().unwrap();
        let outcome = init(temp_dir.path(), "Test Board").await.unwrap();
        assert!(outcome.created);
        assert_eq!(outcome.workspace.name, "Test Board");
        temp_dir
    }

    #[tokio::test]
    async fn init_is_idempotent() {
        let temp_dir = init_temp().await;
        let first = init(temp_dir.path(), "Test Board").await.unwrap();
        let second = init(temp_dir.path(), "Renamed").await.unwrap();
        assert!(!second.created);
        assert_eq!(first.workspace, second.workspace);
    }

    #[tokio::test]
    async fn creates_and_lists_devices_without_exposing_keys() {
        let temp_dir = init_temp().await;
        let created = create_key(temp_dir.path(), "Laptop").await.unwrap();
        assert!(created.key.starts_with("lstb_"));

        let devices = list_keys(temp_dir.path()).await.unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].id, created.device.id);
        assert_eq!(
            &devices[0].key_prefix,
            &created.key[..devices::KEY_PREFIX_LEN]
        );

        let table = format_device_list(&devices);
        assert!(table.contains("Laptop"));
        assert!(table.contains("active"));
        assert!(!table.contains(&created.key));
    }

    #[tokio::test]
    async fn rotate_and_revoke_accept_ids_and_names() {
        let temp_dir = init_temp().await;
        let created = create_key(temp_dir.path(), "Desk").await.unwrap();

        let rotated = rotate_key(temp_dir.path(), "Desk").await.unwrap();
        assert_eq!(rotated.device.id, created.device.id);
        assert_ne!(rotated.key, created.key);

        let by_id = rotate_key(temp_dir.path(), &created.device.id.to_string())
            .await
            .unwrap();
        assert_eq!(by_id.device.id, created.device.id);

        let revoked = revoke_key(temp_dir.path(), "Desk").await.unwrap();
        assert!(revoked.is_revoked());
        assert!(rotate_key(temp_dir.path(), "Desk").await.is_err());
    }

    #[tokio::test]
    async fn ambiguous_names_are_rejected() {
        let temp_dir = init_temp().await;
        create_key(temp_dir.path(), "Twin").await.unwrap();
        create_key(temp_dir.path(), "Twin").await.unwrap();

        let error = rotate_key(temp_dir.path(), "Twin").await.unwrap_err();
        assert!(matches!(
            error.downcast_ref::<DeviceError>(),
            Some(DeviceError::AmbiguousName(_))
        ));
    }

    #[tokio::test]
    async fn unknown_targets_are_reported() {
        let temp_dir = init_temp().await;
        let error = revoke_key(temp_dir.path(), "missing").await.unwrap_err();
        assert!(matches!(
            error.downcast_ref::<DeviceError>(),
            Some(DeviceError::NotFound(_))
        ));
    }
}
