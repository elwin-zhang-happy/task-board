//! Device identities and their bearer keys.
//!
//! Keys are `lstb_<device_uuid>_<64 hex>`; only a SHA-256 hash and a short
//! display prefix are persisted. The full key is returned exactly once by
//! [`create`] and [`rotate`].

use std::fmt;

use getrandom::fill as random_fill;
use sha2::{Digest, Sha256};
use sqlx::{query::query, query_as::query_as, row::Row};
use sqlx_sqlite::{SqliteConnection, SqliteRow};
use subtle::ConstantTimeEq;
use thiserror::Error;
use uuid::Uuid;

use super::now_rfc3339;

/// Length of the non-secret prefix shown in lists and logs.
pub const KEY_PREFIX_LEN: usize = 12;
/// Device display names are capped at this many characters.
pub const MAX_DEVICE_NAME_CHARS: usize = 80;
const KEY_SECRET_BYTES: usize = 32;
const KEY_SECRET_HEX_LEN: usize = KEY_SECRET_BYTES * 2;
const KEY_PREFIX: &str = "lstb_";

/// Fixed hash used to keep the comparison constant-time for unknown devices.
const DUMMY_HASH: [u8; 32] = [0x5a; 32];

/// One registered device. Never contains the full key.
#[derive(Clone, PartialEq, Eq)]
pub struct Device {
    pub id: Uuid,
    pub name: String,
    pub key_prefix: String,
    pub key_hash: String,
    pub created_at: String,
    pub last_seen_at: Option<String>,
    pub last_ack_seq: u64,
    pub revoked_at: Option<String>,
}

impl Device {
    pub fn is_revoked(&self) -> bool {
        self.revoked_at.is_some()
    }
}

impl fmt::Debug for Device {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Device")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("key_prefix", &self.key_prefix)
            .field("revoked", &self.is_revoked())
            .finish_non_exhaustive()
    }
}

/// Errors specific to device administration.
#[derive(Debug, Error)]
pub enum DeviceError {
    #[error("device name must be 1-{MAX_DEVICE_NAME_CHARS} characters")]
    InvalidName,
    #[error("device {0} was not found")]
    NotFound(String),
    #[error("device {0} is revoked")]
    Revoked(String),
    #[error("more than one device is named {0:?}; use the device id")]
    AmbiguousName(String),
    #[error("failed to generate a device key: {0}")]
    Random(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Creates a device and returns its one-time full key.
///
/// # Errors
///
/// Returns an error for an invalid name, unavailable randomness, or a failed
/// insert.
pub async fn create(
    connection: &mut SqliteConnection,
    name: &str,
) -> Result<(Device, String), DeviceError> {
    let name = normalize_name(name)?;
    let id = Uuid::now_v7();
    let (key, prefix, hash) = generate_key(id)?;
    let created_at = now_rfc3339();

    query(
        "INSERT INTO device (id, name, key_prefix, key_hash, created_at)
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(id.to_string())
    .bind(&name)
    .bind(&prefix)
    .bind(&hash)
    .bind(&created_at)
    .execute(&mut *connection)
    .await?;

    Ok((
        Device {
            id,
            name,
            key_prefix: prefix,
            key_hash: hash,
            created_at,
            last_seen_at: None,
            last_ack_seq: 0,
            revoked_at: None,
        },
        key,
    ))
}

/// Lists every device, revoked ones included.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn list(connection: &mut SqliteConnection) -> Result<Vec<Device>, sqlx::Error> {
    let rows = query_as::<_, DeviceRow>(
        "SELECT id, name, key_prefix, key_hash, created_at, last_seen_at,
                last_ack_seq, revoked_at
         FROM device
         ORDER BY created_at, id",
    )
    .fetch_all(&mut *connection)
    .await?;
    rows.into_iter().map(Device::try_from).collect()
}

/// Number of registered devices, revoked ones included.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn count(connection: &mut SqliteConnection) -> Result<u64, sqlx::Error> {
    let count: i64 = sqlx::query_scalar::query_scalar("SELECT COUNT(*) FROM device")
        .fetch_one(&mut *connection)
        .await?;
    Ok(u64::try_from(count).unwrap_or(0))
}

/// Looks up a device by id.
///
/// # Errors
///
/// Returns an error when the database cannot be queried or a stored id is not
/// a UUID.
pub async fn find(
    connection: &mut SqliteConnection,
    id: Uuid,
) -> Result<Option<Device>, sqlx::Error> {
    let row = query_as::<_, DeviceRow>(
        "SELECT id, name, key_prefix, key_hash, created_at, last_seen_at,
                last_ack_seq, revoked_at
         FROM device WHERE id = ?",
    )
    .bind(id.to_string())
    .fetch_optional(&mut *connection)
    .await?;
    row.map(Device::try_from).transpose()
}

/// Finds devices by exact display name.
///
/// # Errors
///
/// Returns an error when the database cannot be queried.
pub async fn find_by_name(
    connection: &mut SqliteConnection,
    name: &str,
) -> Result<Vec<Device>, sqlx::Error> {
    let rows = query_as::<_, DeviceRow>(
        "SELECT id, name, key_prefix, key_hash, created_at, last_seen_at,
                last_ack_seq, revoked_at
         FROM device WHERE name = ? ORDER BY created_at, id",
    )
    .bind(name)
    .fetch_all(&mut *connection)
    .await?;
    rows.into_iter().map(Device::try_from).collect()
}

/// Issues a new key for the same device id and returns it once.
///
/// # Errors
///
/// Returns an error when the device is missing or revoked.
pub async fn rotate(
    connection: &mut SqliteConnection,
    id: Uuid,
) -> Result<(Device, String), DeviceError> {
    let mut device = find(&mut *connection, id)
        .await?
        .ok_or_else(|| DeviceError::NotFound(id.to_string()))?;
    if device.is_revoked() {
        return Err(DeviceError::Revoked(device.name));
    }

    let (key, prefix, hash) = generate_key(id)?;
    query("UPDATE device SET key_prefix = ?, key_hash = ? WHERE id = ?")
        .bind(&prefix)
        .bind(&hash)
        .bind(id.to_string())
        .execute(&mut *connection)
        .await?;

    device.key_prefix = prefix;
    device.key_hash = hash;
    Ok((device, key))
}

/// Revokes a device. Repeating the call keeps the original timestamp.
///
/// # Errors
///
/// Returns an error when the device does not exist.
pub async fn revoke(connection: &mut SqliteConnection, id: Uuid) -> Result<Device, DeviceError> {
    let revoked_at = now_rfc3339();
    let result = query("UPDATE device SET revoked_at = COALESCE(revoked_at, ?) WHERE id = ?")
        .bind(&revoked_at)
        .bind(id.to_string())
        .execute(&mut *connection)
        .await?;

    if result.rows_affected() == 0 {
        return Err(DeviceError::NotFound(id.to_string()));
    }

    find(&mut *connection, id)
        .await?
        .ok_or_else(|| DeviceError::NotFound(id.to_string()))
}

/// Updates the display name while keeping id and number blocks untouched.
///
/// # Errors
///
/// Returns an error for an invalid name or a missing device.
pub async fn update_name(
    connection: &mut SqliteConnection,
    id: Uuid,
    name: &str,
) -> Result<Device, DeviceError> {
    let name = normalize_name(name)?;
    let result = query("UPDATE device SET name = ? WHERE id = ?")
        .bind(&name)
        .bind(id.to_string())
        .execute(&mut *connection)
        .await?;
    if result.rows_affected() == 0 {
        return Err(DeviceError::NotFound(id.to_string()));
    }

    find(&mut *connection, id)
        .await?
        .ok_or_else(|| DeviceError::NotFound(id.to_string()))
}

/// Records that the device just made an authenticated request.
///
/// # Errors
///
/// Returns an error when the database cannot be written.
pub async fn update_last_seen(
    connection: &mut SqliteConnection,
    id: Uuid,
    seen_at: &str,
) -> Result<(), sqlx::Error> {
    query("UPDATE device SET last_seen_at = ? WHERE id = ?")
        .bind(seen_at)
        .bind(id.to_string())
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// Advances the device's acknowledged cursor, never moving it backwards.
///
/// # Errors
///
/// Returns an error when the database cannot be written.
pub async fn update_ack(
    connection: &mut SqliteConnection,
    id: Uuid,
    cursor: u64,
) -> Result<(), sqlx::Error> {
    query("UPDATE device SET last_ack_seq = MAX(last_ack_seq, ?) WHERE id = ?")
        .bind(i64::try_from(cursor).unwrap_or(i64::MAX))
        .bind(id.to_string())
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// Extracts the device id from a well-formed key, if the format is valid.
pub fn parse_key(key: &str) -> Option<Uuid> {
    let rest = key.strip_prefix(KEY_PREFIX)?;
    let (id, secret) = rest.rsplit_once('_')?;
    if secret.len() != KEY_SECRET_HEX_LEN
        || !secret
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return None;
    }
    Uuid::parse_str(id).ok()
}

/// Compares a candidate key with the stored hash in constant time.
///
/// A missing device still performs one comparison against a fixed hash so the
/// response time does not reveal whether the device exists.
pub fn verify_key(device: Option<&Device>, candidate: &str) -> bool {
    let candidate_hash = hash_key(candidate);
    let stored_hash = device
        .and_then(|device| hex::decode(&device.key_hash).ok())
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
        .unwrap_or(DUMMY_HASH);
    let matches: bool = candidate_hash.ct_eq(&stored_hash).into();
    device.is_some() && matches
}

/// Hash used for last-seen/HLC bookkeeping; exposes no key material.
pub fn hash_key(key: &str) -> [u8; 32] {
    Sha256::digest(key.as_bytes()).into()
}

fn generate_key(device_id: Uuid) -> Result<(String, String, String), DeviceError> {
    let mut secret = [0_u8; KEY_SECRET_BYTES];
    random_fill(&mut secret).map_err(|error| DeviceError::Random(error.to_string()))?;
    let key = format!("{KEY_PREFIX}{device_id}_{}", hex::encode(secret));
    let prefix = key[..KEY_PREFIX_LEN].to_owned();
    let hash = hex::encode(hash_key(&key));
    Ok((key, prefix, hash))
}

fn normalize_name(name: &str) -> Result<String, DeviceError> {
    let name = name.trim();
    let length = name.chars().count();
    if length == 0 || length > MAX_DEVICE_NAME_CHARS {
        return Err(DeviceError::InvalidName);
    }
    Ok(name.to_owned())
}

struct DeviceRow {
    id: String,
    name: String,
    key_prefix: String,
    key_hash: String,
    created_at: String,
    last_seen_at: Option<String>,
    last_ack_seq: i64,
    revoked_at: Option<String>,
}

impl sqlx::from_row::FromRow<'_, SqliteRow> for DeviceRow {
    fn from_row(row: &SqliteRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            key_prefix: row.try_get("key_prefix")?,
            key_hash: row.try_get("key_hash")?,
            created_at: row.try_get("created_at")?,
            last_seen_at: row.try_get("last_seen_at")?,
            last_ack_seq: row.try_get("last_ack_seq")?,
            revoked_at: row.try_get("revoked_at")?,
        })
    }
}

impl TryFrom<DeviceRow> for Device {
    type Error = sqlx::Error;

    fn try_from(row: DeviceRow) -> Result<Self, Self::Error> {
        Ok(Self {
            id: Uuid::parse_str(&row.id).map_err(super::decode_error)?,
            name: row.name,
            key_prefix: row.key_prefix,
            key_hash: row.key_hash,
            created_at: row.created_at,
            last_seen_at: row.last_seen_at,
            last_ack_seq: u64::try_from(row.last_ack_seq).unwrap_or(0),
            revoked_at: row.revoked_at,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_pool;

    fn assert_key_format(key: &str, id: Uuid) {
        assert!(key.starts_with("lstb_"));
        let rest = key.strip_prefix("lstb_").unwrap();
        let (key_id, secret) = rest.rsplit_once('_').unwrap();
        assert_eq!(key_id, id.to_string());
        assert_eq!(secret.len(), 64);
        assert!(
            secret
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        assert_eq!(key.len(), KEY_PREFIX.len() + 36 + 1 + 64);
    }

    #[tokio::test]
    async fn creates_a_device_and_stores_only_its_hash() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();

        let (device, key) = create(&mut connection, "  MacBook  ")
            .await
            .expect("device");
        assert_eq!(device.name, "MacBook");
        assert_eq!(device.key_prefix, key[..KEY_PREFIX_LEN]);
        assert_key_format(&key, device.id);
        assert!(verify_key(Some(&device), &key));
        assert!(!verify_key(Some(&device), "lstb_wrong"));

        let stored_hash: String =
            sqlx::query_scalar::query_scalar("SELECT key_hash FROM device WHERE id = ?")
                .bind(device.id.to_string())
                .fetch_one(&mut *connection)
                .await
                .unwrap();
        assert_eq!(stored_hash, hex::encode(hash_key(&key)));
        assert!(!stored_hash.contains(&key));

        let stored_prefix: String =
            sqlx::query_scalar::query_scalar("SELECT key_prefix FROM device WHERE id = ?")
                .bind(device.id.to_string())
                .fetch_one(&mut *connection)
                .await
                .unwrap();
        assert_eq!(stored_prefix, &key[..12]);
    }

    #[tokio::test]
    async fn rejects_invalid_names() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        assert!(matches!(
            create(&mut connection, "   ").await,
            Err(DeviceError::InvalidName)
        ));
        assert!(matches!(
            create(&mut connection, &"x".repeat(81)).await,
            Err(DeviceError::InvalidName)
        ));
    }

    #[tokio::test]
    async fn lists_and_finds_devices_by_id_and_name() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let (first, _) = create(&mut connection, "One").await.unwrap();
        let (second, _) = create(&mut connection, "Two").await.unwrap();

        let devices = list(&mut connection).await.unwrap();
        assert_eq!(devices.len(), 2);
        assert_eq!(
            find(&mut connection, first.id).await.unwrap(),
            Some(first.clone())
        );
        assert_eq!(
            find_by_name(&mut connection, "Two").await.unwrap(),
            vec![second]
        );
    }

    #[tokio::test]
    async fn rotate_replaces_the_key_and_invalidates_the_old_one() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let (device, old_key) = create(&mut connection, "Rotating").await.unwrap();

        let (rotated, new_key) = rotate(&mut connection, device.id).await.unwrap();
        assert_eq!(rotated.id, device.id);
        assert_eq!(rotated.created_at, device.created_at);
        assert_ne!(new_key, old_key);
        assert!(verify_key(Some(&rotated), &new_key));
        assert!(!verify_key(Some(&rotated), &old_key));
    }

    #[tokio::test]
    async fn revoke_is_idempotent_and_blocks_rotation() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let (device, key) = create(&mut connection, "Doomed").await.unwrap();

        let revoked = revoke(&mut connection, device.id).await.unwrap();
        assert!(revoked.is_revoked());
        assert!(verify_key(Some(&revoked), &key), "hash stays verifiable");

        let again = revoke(&mut connection, device.id).await.unwrap();
        assert_eq!(again.revoked_at, revoked.revoked_at);
        assert!(matches!(
            rotate(&mut connection, device.id).await,
            Err(DeviceError::Revoked(_))
        ));
    }

    #[tokio::test]
    async fn update_name_keeps_identity_and_ack_cursor_is_monotonic() {
        let (_temp_dir, pool) = test_pool().await;
        let mut connection = pool.acquire().await.unwrap();
        let (device, _) = create(&mut connection, "Before").await.unwrap();

        let renamed = update_name(&mut connection, device.id, "After")
            .await
            .unwrap();
        assert_eq!(renamed.id, device.id);
        assert_eq!(renamed.name, "After");
        assert_eq!(renamed.key_prefix, device.key_prefix);

        update_ack(&mut connection, device.id, 10).await.unwrap();
        update_ack(&mut connection, device.id, 4).await.unwrap();
        let found = find(&mut connection, device.id).await.unwrap().unwrap();
        assert_eq!(found.last_ack_seq, 10);

        update_last_seen(&mut connection, device.id, "2026-12-11T00:00:00Z")
            .await
            .unwrap();
        let found = find(&mut connection, device.id).await.unwrap().unwrap();
        assert_eq!(found.last_seen_at.as_deref(), Some("2026-12-11T00:00:00Z"));
    }

    #[test]
    fn parses_only_well_formed_keys() {
        let id = Uuid::now_v7();
        let key = format!("lstb_{id}_{}", "a".repeat(64));
        assert_eq!(parse_key(&key), Some(id));
        assert_eq!(parse_key("nope"), None);
        assert_eq!(parse_key(&format!("lstb_{id}_{}", "a".repeat(63))), None);
        assert_eq!(parse_key(&format!("lstb_{id}_{}", "A".repeat(64))), None);
        assert_eq!(
            parse_key(&format!("lstb_not-a-uuid_{}", "a".repeat(64))),
            None
        );
    }
}
