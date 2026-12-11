//! Applying pulled changes and rejected push state (docs/sync.md §5.3–§5.6).
//!
//! A page is applied in one `BEGIN IMMEDIATE` transaction that first captures
//! local dirty rows, then sets `sync_guard.applying` for the whole batch. All
//! HTTP needed to fill in missing references happens *before* the write lock is
//! taken, so the transaction never waits on the network.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use lighthouse_task_board_sync_core::{
    entity,
    hlc::Hlc,
    merge::{self, EntityState},
    protocol::{Change, ChangeOp, EntityResponse, EntityType, SnapshotLine},
};
use serde_json::{Value, json};
use sqlx::{query::query, query_scalar::query_scalar, row::Row};
use sqlx_sqlite::SqliteConnection;
use thiserror::Error;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::{
    modules::{
        projects::service::ensure_default_project,
        runs::EventBus,
        sync::{
            capture::{self, LAST_HLC_KEY, LAST_PULL_CURSOR_KEY},
            client::{SyncClient, SyncClientError},
            documents,
        },
    },
    platform::{
        clock::now_rfc3339,
        db::DatabasePool,
        error::AppError,
        tenant::{LOCAL_TENANT_ID, TenantId},
    },
};

/// Largest value stored in a conflict row (docs/sync.md §5.5).
pub const MAX_CONFLICT_VALUE_BYTES: usize = 4 * 1024;
/// Maximum dependency hops fetched while filling references.
const MAX_PREFETCH_DEPTH: usize = 6;
/// Maximum parent chain followed while checking for a cycle.
const MAX_PARENT_DEPTH: usize = 64;

/// Result of applying one page or one group of rejected changes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ApplyStats {
    /// Entities whose business row changed.
    pub applied: usize,
    /// Changes ignored as stale, idempotent, or invalid.
    pub skipped: usize,
    /// Conflict rows written.
    pub conflicts: usize,
}

/// A page could not be applied without another push first.
#[derive(Debug, Error)]
pub enum ApplyError {
    /// Storage or validation failure.
    #[error(transparent)]
    App(#[from] AppError),
    /// The hub call needed to fill references failed.
    #[error(transparent)]
    Client(#[from] SyncClientError),
    /// Applying now would violate local uniqueness (for example a number
    /// collision); retry after the next push.
    #[error("sync page must be retried: {0}")]
    Retry(String),
}

impl From<sqlx::Error> for ApplyError {
    fn from(error: sqlx::Error) -> Self {
        Self::App(AppError::from(error))
    }
}

/// One entity as the hub described it.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteEntity {
    /// Entity kind.
    pub entity_type: EntityType,
    /// Entity id.
    pub entity_id: String,
    /// Tombstone flag.
    pub deleted: bool,
    /// Current document (empty for tombstones).
    pub payload: Value,
    /// Field winners.
    pub field_hlcs: BTreeMap<String, Hlc>,
    /// Whole-entity winner.
    pub updated_hlc: Hlc,
    /// Device that produced the value, when known.
    pub device_id: Option<Uuid>,
    /// A hub `current`/snapshot state rather than a change; tombstones in this
    /// form are terminal even when their HLC is older than a pending local
    /// edit, because the hub has already arbitrated the entity.
    pub authoritative: bool,
}

impl RemoteEntity {
    /// Converts a pulled change, rejecting malformed documents.
    pub fn from_change(change: &Change) -> Result<Self, AppError> {
        match change.op {
            ChangeOp::Delete => Ok(Self {
                entity_type: change.entity_type,
                entity_id: change.entity_id.clone(),
                deleted: true,
                payload: Value::Null,
                field_hlcs: BTreeMap::new(),
                updated_hlc: change.hlc,
                device_id: change.device_id,
                authoritative: false,
            }),
            ChangeOp::Upsert => {
                entity::validate_change(change)
                    .map_err(|error| invalid(format!("invalid change: {error}")))?;
                let payload = change.payload.clone().unwrap_or(Value::Null);
                Ok(Self {
                    entity_type: change.entity_type,
                    entity_id: change.entity_id.clone(),
                    deleted: false,
                    payload,
                    field_hlcs: change.field_hlcs.clone(),
                    updated_hlc: change.hlc,
                    device_id: change.device_id,
                    authoritative: false,
                })
            }
        }
    }

    /// Converts a current-entity response.
    pub fn from_response(response: EntityResponse) -> Result<Self, AppError> {
        if response.deleted {
            return Ok(Self {
                entity_type: response.entity_type,
                entity_id: response.entity_id,
                deleted: true,
                payload: response.payload,
                field_hlcs: BTreeMap::new(),
                updated_hlc: response.updated_hlc,
                device_id: None,
                authoritative: true,
            });
        }
        entity::validate_document(response.entity_type, &response.payload)
            .map_err(|error| invalid(format!("invalid entity response: {error}")))?;
        if response.payload.get("id").and_then(Value::as_str) != Some(response.entity_id.as_str()) {
            return Err(invalid(
                "entity response id does not match its document".to_owned(),
            ));
        }
        Ok(Self {
            entity_type: response.entity_type,
            entity_id: response.entity_id,
            deleted: false,
            payload: response.payload,
            field_hlcs: response.field_hlcs,
            updated_hlc: response.updated_hlc,
            device_id: None,
            authoritative: true,
        })
    }

    /// Converts one snapshot line, ignoring the `end` marker.
    pub fn from_snapshot(line: SnapshotLine) -> Option<Result<Self, AppError>> {
        match line {
            SnapshotLine::Entity {
                entity_type,
                entity_id,
                deleted,
                payload,
                field_hlcs,
                updated_hlc,
            } => {
                if deleted {
                    return Some(Ok(Self {
                        entity_type,
                        entity_id,
                        deleted: true,
                        payload,
                        field_hlcs: BTreeMap::new(),
                        updated_hlc,
                        device_id: None,
                        authoritative: true,
                    }));
                }
                let check = entity::validate_document(entity_type, &payload).and_then(|()| {
                    if payload.get("id").and_then(Value::as_str) == Some(entity_id.as_str()) {
                        Ok(())
                    } else {
                        Err(entity::EntityError::IdMismatch)
                    }
                });
                Some(
                    check
                        .map(|()| Self {
                            entity_type,
                            entity_id,
                            deleted: false,
                            payload,
                            field_hlcs,
                            updated_hlc,
                            device_id: None,
                            authoritative: true,
                        })
                        .map_err(|error| invalid(format!("invalid snapshot entity: {error}"))),
                )
            }
            SnapshotLine::End { .. } => None,
        }
    }

    /// Dependency key for the referenced entity.
    fn key(&self) -> (EntityType, String) {
        (self.entity_type, self.entity_id.clone())
    }

    /// Entities this document references.
    fn references(&self) -> Vec<(EntityType, String)> {
        if self.deleted {
            return Vec::new();
        }
        let mut references = Vec::new();
        match self.entity_type {
            EntityType::Issue => {
                if let Some(project_id) = string_field(&self.payload, "project_id") {
                    references.push((EntityType::Project, project_id.to_owned()));
                }
                if let Some(parent_id) = string_field(&self.payload, "parent_id") {
                    references.push((EntityType::Issue, parent_id.to_owned()));
                }
                if let Some(Value::Array(labels)) = self.payload.get("label_ids") {
                    for label in labels.iter().filter_map(Value::as_str) {
                        references.push((EntityType::Label, label.to_owned()));
                    }
                }
            }
            EntityType::Comment => {
                if let Some(issue_id) = string_field(&self.payload, "issue_id") {
                    references.push((EntityType::Issue, issue_id.to_owned()));
                }
                if let Some(parent_id) = string_field(&self.payload, "parent_id") {
                    references.push((EntityType::Comment, parent_id.to_owned()));
                }
            }
            EntityType::Activity => {
                if let Some(issue_id) = string_field(&self.payload, "issue_id") {
                    references.push((EntityType::Issue, issue_id.to_owned()));
                }
            }
            EntityType::Project | EntityType::Label => {}
        }
        references
    }

    fn max_hlc(&self) -> Hlc {
        let mut maximum = self.updated_hlc;
        for hlc in self.field_hlcs.values() {
            maximum = maximum.max(*hlc);
        }
        maximum
    }
}

/// Applies pulled pages and rejected push state to the local database.
pub struct Applier<'a> {
    pool: &'a DatabasePool,
    write_lock: &'a Arc<Mutex<()>>,
    events: &'a EventBus,
    client: &'a SyncClient,
    device_id: Uuid,
    clock_offset_ms: i64,
}

impl<'a> Applier<'a> {
    /// Creates an applier for one synchronization round.
    pub fn new(
        pool: &'a DatabasePool,
        write_lock: &'a Arc<Mutex<()>>,
        events: &'a EventBus,
        client: &'a SyncClient,
        device_id: Uuid,
        clock_offset_ms: i64,
    ) -> Self {
        Self {
            pool,
            write_lock,
            events,
            client,
            device_id,
            clock_offset_ms,
        }
    }

    fn tenant(&self) -> TenantId {
        LOCAL_TENANT_ID
    }

    /// Applies one pull page and advances the cursor.
    pub async fn apply_page(
        &self,
        changes: Vec<Change>,
        cursor: u64,
    ) -> Result<ApplyStats, ApplyError> {
        let mut entities = Vec::with_capacity(changes.len());
        let mut skipped = 0;
        for change in &changes {
            match RemoteEntity::from_change(change) {
                Ok(entity) => entities.push(entity),
                Err(error) => {
                    tracing::warn!(%error, "skipping an invalid pulled change");
                    skipped += 1;
                }
            }
        }

        let mut stats = self.apply_entities(entities, Some(cursor)).await?;
        stats.skipped += skipped;
        Ok(stats)
    }

    /// Applies rejected push state (the hub's current documents win).
    pub async fn apply_currents(
        &self,
        currents: Vec<EntityResponse>,
    ) -> Result<ApplyStats, ApplyError> {
        let mut entities = Vec::with_capacity(currents.len());
        let mut skipped = 0;
        for current in currents {
            match RemoteEntity::from_response(current) {
                Ok(entity) => entities.push(entity),
                Err(error) => {
                    tracing::warn!(%error, "skipping an invalid rejected entity");
                    skipped += 1;
                }
            }
        }
        let mut stats = self.apply_entities(entities, None).await?;
        stats.skipped += skipped;
        Ok(stats)
    }

    async fn apply_entities(
        &self,
        mut entities: Vec<RemoteEntity>,
        cursor: Option<u64>,
    ) -> Result<ApplyStats, ApplyError> {
        if entities.is_empty() && cursor.is_none() {
            return Ok(ApplyStats::default());
        }

        // Network I/O happens before the write lock. Fetched dependencies are
        // applied before the page they belong to.
        let dependencies = self.prefetch_dependencies(&entities).await?;
        let mut batch = dependencies;
        batch.append(&mut entities);
        sort_for_apply(&mut batch);

        let stats = self.apply_batch(batch, cursor, true).await?;
        if stats.applied > 0 {
            self.publish_board_changed().await?;
        }
        Ok(stats)
    }

    /// Applies one snapshot batch without capturing or advancing the cursor.
    pub async fn apply_snapshot_batch(
        &self,
        entities: Vec<RemoteEntity>,
    ) -> Result<usize, ApplyError> {
        let mut batch = entities;
        sort_for_apply(&mut batch);
        let mut applied = 0;
        let _guard = self.write_lock.lock().await;
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let result = async {
            let conn = &mut *transaction;
            documents::set_applying(conn, true).await?;
            let now = now_rfc3339()?;
            let mut max_hlc = None;
            for entity in &batch {
                if entity.deleted {
                    documents::apply_delete_unchecked(
                        conn,
                        entity.entity_type,
                        &entity.entity_id,
                        &now,
                    )
                    .await?;
                } else {
                    documents::apply_upsert_unchecked(
                        conn,
                        self.tenant(),
                        entity.entity_type,
                        &entity.payload,
                        &now,
                    )
                    .await?;
                }
                let state = EntityState {
                    payload: entity.payload.clone(),
                    field_hlcs: entity.field_hlcs.clone(),
                    updated_hlc: entity.updated_hlc,
                    deleted: entity.deleted,
                };
                documents::write_state(conn, entity.entity_type, &entity.entity_id, &state, &now)
                    .await?;
                max_hlc =
                    Some(max_hlc.map_or(entity.max_hlc(), |seen: Hlc| seen.max(entity.max_hlc())));
                applied += 1;
            }
            if let Some(max_hlc) = max_hlc {
                observe_last_hlc(conn, max_hlc, self.clock_offset_ms).await?;
            }
            documents::set_applying(conn, false).await?;
            Ok::<(), ApplyError>(())
        }
        .await;

        match result {
            Ok(()) => {
                transaction.commit().await?;
                if applied > 0 {
                    self.publish_board_changed().await?;
                }
                Ok(applied)
            }
            Err(error) => {
                if let Err(rollback_error) = transaction.rollback().await {
                    tracing::warn!(%rollback_error, "failed to roll back snapshot apply");
                }
                Err(error)
            }
        }
    }

    async fn apply_batch(
        &self,
        batch: Vec<RemoteEntity>,
        cursor: Option<u64>,
        capture_local: bool,
    ) -> Result<ApplyStats, ApplyError> {
        let _guard = self.write_lock.lock().await;
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let result = async {
            let conn = &mut *transaction;

            if capture_local {
                capture::capture_in_tx_at(conn, self.device_id, self.clock_offset_ms).await?;
            }
            documents::set_applying(conn, true).await?;

            let now = now_rfc3339()?;
            let mut stats = ApplyStats::default();
            let mut conflicts: HashSet<(String, Option<String>)> = HashSet::new();
            let mut max_hlc: Option<Hlc> = None;

            for entity in &batch {
                max_hlc =
                    Some(max_hlc.map_or(entity.max_hlc(), |seen: Hlc| seen.max(entity.max_hlc())));
                self.apply_one(conn, entity, &now, &mut conflicts, &mut stats)
                    .await?;
            }

            if let Some(cursor) = cursor {
                let stored = capture::read_meta(conn, LAST_PULL_CURSOR_KEY)
                    .await?
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0);
                if cursor > stored {
                    capture::write_meta(conn, LAST_PULL_CURSOR_KEY, &cursor.to_string()).await?;
                }
            }
            if let Some(max_hlc) = max_hlc {
                observe_last_hlc(conn, max_hlc, self.clock_offset_ms).await?;
            }

            documents::set_applying(conn, false).await?;
            Ok::<ApplyStats, ApplyError>(stats)
        }
        .await;

        match result {
            Ok(stats) => {
                transaction.commit().await?;
                Ok(stats)
            }
            Err(error) => {
                if let Err(rollback_error) = transaction.rollback().await {
                    tracing::warn!(%rollback_error, "failed to roll back a sync page");
                }
                Err(error)
            }
        }
    }

    async fn apply_one(
        &self,
        conn: &mut SqliteConnection,
        remote: &RemoteEntity,
        now: &str,
        conflicts: &mut HashSet<(String, Option<String>)>,
        stats: &mut ApplyStats,
    ) -> Result<(), ApplyError> {
        let stored = documents::read_state(conn, remote.entity_type, &remote.entity_id).await?;
        let local_document =
            documents::document_for(conn, remote.entity_type, &remote.entity_id).await?;

        if remote.deleted {
            let current = match (&stored, &local_document) {
                (None, None) => None,
                (stored, document) => Some(EntityState {
                    payload: document
                        .clone()
                        .unwrap_or(Value::Object(Default::default())),
                    field_hlcs: stored
                        .as_ref()
                        .map(|state| state.field_hlcs.clone())
                        .unwrap_or_default(),
                    updated_hlc: stored
                        .as_ref()
                        .map(|state| state.updated_hlc)
                        .unwrap_or_else(|| Hlc::new(0, 0, Uuid::nil())),
                    deleted: stored.as_ref().is_some_and(|state| state.deleted),
                }),
            };
            let outcome =
                merge::merge_delete(remote.entity_type, current.as_ref(), remote.updated_hlc);
            let state = if remote.authoritative {
                // The hub already decided this entity is deleted; its tombstone
                // wins even when a local pending edit has a newer HLC.
                if stored.as_ref().is_some_and(|state| state.deleted) {
                    stats.skipped += 1;
                    return Ok(());
                }
                let updated = stored.as_ref().map_or(remote.updated_hlc, |state| {
                    state.updated_hlc.max(remote.updated_hlc)
                });
                Some(EntityState {
                    payload: local_document
                        .clone()
                        .unwrap_or_else(|| Value::Object(Default::default())),
                    field_hlcs: BTreeMap::new(),
                    updated_hlc: updated,
                    deleted: true,
                })
            } else {
                if outcome.rejected.is_some() || outcome.is_stale() || !outcome.applied {
                    stats.skipped += 1;
                    return Ok(());
                }
                outcome.state
            };
            let Some(state) = state else {
                stats.skipped += 1;
                return Ok(());
            };

            documents::apply_delete_unchecked(conn, remote.entity_type, &remote.entity_id, now)
                .await?;
            documents::write_state(conn, remote.entity_type, &remote.entity_id, &state, now)
                .await?;
            if let Some(pending) =
                pending_values(conn, remote.entity_type, &remote.entity_id).await?
                && (pending.deleted || !pending.fields.is_empty())
            {
                self.record_conflict(
                    conn,
                    remote,
                    None,
                    local_document.as_ref(),
                    Some(&Value::Null),
                    conflicts,
                    stats,
                    now,
                )
                .await?;
            }
            stats.applied += 1;
            return Ok(());
        }

        if stored.as_ref().is_some_and(|state| state.deleted) {
            stats.skipped += 1;
            return Ok(());
        }

        // Local unique issue numbers must not be overwritten by a server row
        // that arrives before this device's own push. Deferring lets the next
        // push reassign one side deterministically.
        if remote.entity_type == EntityType::Issue {
            let number = remote
                .payload
                .get("number")
                .and_then(Value::as_u64)
                .unwrap_or_default();
            if let Some((other_id, archived)) =
                conflicting_issue_number(conn, &remote.entity_id, number).await?
            {
                if archived {
                    // Local-only archived cards never reach the hub; move them
                    // aside instead of blocking every future page.
                    let highest: i64 = query_scalar("SELECT COALESCE(MAX(number), 0) FROM issue")
                        .fetch_one(&mut *conn)
                        .await?;
                    query("UPDATE issue SET number = ?, updated_at = ? WHERE id = ?")
                        .bind(highest.saturating_add(1))
                        .bind(now)
                        .bind(&other_id)
                        .execute(&mut *conn)
                        .await?;
                    tracing::warn!(
                        issue_id = other_id,
                        number,
                        "renumbered an archived local card to free a server number"
                    );
                } else {
                    return Err(ApplyError::Retry(format!(
                        "issue number {number} is still used by a local card"
                    )));
                }
            }
        }

        let current = match (&stored, &local_document) {
            (None, None) => None,
            (stored, document) => Some(EntityState {
                payload: document
                    .clone()
                    .unwrap_or(Value::Object(Default::default())),
                field_hlcs: stored
                    .as_ref()
                    .map(|state| state.field_hlcs.clone())
                    .unwrap_or_default(),
                updated_hlc: stored
                    .as_ref()
                    .map(|state| state.updated_hlc)
                    .unwrap_or_else(|| Hlc::new(0, 0, Uuid::nil())),
                deleted: false,
            }),
        };
        let change = upsert_change(remote);
        let outcome = merge::merge_upsert(current.as_ref(), &change);
        if outcome.rejected.is_some() || !outcome.applied() {
            stats.skipped += 1;
            return Ok(());
        }

        let pending = pending_values(conn, remote.entity_type, &remote.entity_id).await?;
        if let Some(pending) = &pending {
            if pending.deleted {
                self.record_conflict(
                    conn,
                    remote,
                    None,
                    local_document.as_ref(),
                    Some(&remote.payload),
                    conflicts,
                    stats,
                    now,
                )
                .await?;
            } else {
                for field in &outcome.winning_fields {
                    if !pending.covers(field) {
                        continue;
                    }
                    let local_value = local_document
                        .as_ref()
                        .and_then(|document| document.get(field))
                        .unwrap_or(&Value::Null);
                    let remote_value = outcome.state.payload.get(field).unwrap_or(&Value::Null);
                    if local_value != remote_value {
                        self.record_conflict(
                            conn,
                            remote,
                            Some(field.clone()),
                            Some(local_value),
                            Some(remote_value),
                            conflicts,
                            stats,
                            now,
                        )
                        .await?;
                    }
                }
            }
        }

        let mut document = outcome.state.payload.clone();
        if remote.entity_type == EntityType::Issue {
            resolve_issue_references(conn, &remote.entity_id, &mut document).await?;
            if document != outcome.state.payload {
                let changed = changed_fields(&outcome.state.payload, &document);
                for field in changed {
                    documents::mark_dirty(
                        conn,
                        "issue",
                        &remote.entity_id,
                        &serde_json::to_string(std::slice::from_ref(&field))
                            .unwrap_or_else(|_| "[\"*\"]".to_owned()),
                    )
                    .await?;
                    let remote_value = outcome.state.payload.get(&field);
                    self.record_conflict(
                        conn,
                        remote,
                        Some(field),
                        None,
                        remote_value,
                        conflicts,
                        stats,
                        now,
                    )
                    .await?;
                }
            }
        }
        if remote.entity_type == EntityType::Comment {
            let issue_id = string_field(&document, "issue_id").unwrap_or_default();
            if !row_exists(conn, "issue", issue_id).await? {
                tracing::warn!(
                    comment_id = remote.entity_id,
                    issue_id,
                    "dropping a comment whose issue is unknown"
                );
                stats.skipped += 1;
                return Ok(());
            }
            let parent = string_field(&document, "parent_id").map(str::to_owned);
            if let Some(parent) = parent
                && !row_exists(conn, "issue_comment", &parent).await?
            {
                document["parent_id"] = Value::Null;
                documents::mark_dirty(conn, "comment", &remote.entity_id, "[\"parent_id\"]")
                    .await?;
                self.record_conflict(
                    conn,
                    remote,
                    Some("parent_id".to_owned()),
                    Some(&Value::String(parent)),
                    Some(&Value::Null),
                    conflicts,
                    stats,
                    now,
                )
                .await?;
            }
        }
        if remote.entity_type == EntityType::Activity {
            let issue_id = string_field(&document, "issue_id").unwrap_or_default();
            if !row_exists(conn, "issue", issue_id).await? {
                tracing::warn!(
                    activity_id = remote.entity_id,
                    issue_id,
                    "dropping an activity whose issue is unknown"
                );
                stats.skipped += 1;
                return Ok(());
            }
        }

        let effects = documents::apply_upsert_unchecked(
            conn,
            self.tenant(),
            remote.entity_type,
            &document,
            now,
        )
        .await?;
        documents::write_state(
            conn,
            remote.entity_type,
            &remote.entity_id,
            &outcome.state,
            now,
        )
        .await?;

        if let Some(renamed_to) = effects.renamed_to {
            let entity_type = match remote.entity_type {
                EntityType::Project => "project",
                EntityType::Label => "label",
                _ => unreachable!("only projects and labels are renamed"),
            };
            documents::mark_dirty(conn, entity_type, &remote.entity_id, "[\"name\"]").await?;
            self.record_conflict(
                conn,
                remote,
                Some("name".to_owned()),
                local_document.as_ref().and_then(|doc| doc.get("name")),
                Some(&Value::String(renamed_to)),
                conflicts,
                stats,
                now,
            )
            .await?;
        }

        stats.applied += 1;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_conflict(
        &self,
        conn: &mut SqliteConnection,
        remote: &RemoteEntity,
        field: Option<String>,
        local_value: Option<&Value>,
        remote_value: Option<&Value>,
        conflicts: &mut HashSet<(String, Option<String>)>,
        stats: &mut ApplyStats,
        now: &str,
    ) -> Result<(), ApplyError> {
        let key = (remote.entity_id.clone(), field.clone());
        if !conflicts.insert(key) {
            return Ok(());
        }
        let local_text = local_value.map(truncated);
        let remote_text = remote_value.map(truncated);
        query(
            "INSERT INTO sync_conflict \
             (id, entity_type, entity_id, field, local_value, remote_value, winner, \
              remote_device, detected_at) \
             VALUES (?, ?, ?, ?, ?, ?, 'remote', ?, ?)",
        )
        .bind(Uuid::now_v7().to_string())
        .bind(remote.entity_type.as_str())
        .bind(&remote.entity_id)
        .bind(field)
        .bind(local_text)
        .bind(remote_text)
        .bind(remote.device_id.map(|device| device.to_string()))
        .bind(now)
        .execute(&mut *conn)
        .await?;
        stats.conflicts += 1;
        Ok(())
    }

    async fn prefetch_dependencies(
        &self,
        entities: &[RemoteEntity],
    ) -> Result<Vec<RemoteEntity>, ApplyError> {
        let page_keys: HashSet<(EntityType, String)> =
            entities.iter().map(RemoteEntity::key).collect();
        let mut extras: HashMap<(EntityType, String), RemoteEntity> = HashMap::new();
        let mut queue: Vec<(EntityType, String)> =
            entities.iter().flat_map(RemoteEntity::references).collect();
        queue.sort();
        queue.dedup();

        let mut conn = self.pool.acquire().await?;
        for _ in 0..MAX_PREFETCH_DEPTH {
            let mut missing = Vec::new();
            for (entity_type, entity_id) in queue.drain(..) {
                let key = (entity_type, entity_id);
                if page_keys.contains(&key) || extras.contains_key(&key) {
                    continue;
                }
                if documents::entity_exists(&mut conn, key.0, &key.1).await? {
                    continue;
                }
                missing.push(key);
            }
            if missing.is_empty() {
                break;
            }

            let mut next = Vec::new();
            for (entity_type, entity_id) in missing {
                match self.client.entity(entity_type, &entity_id).await {
                    Ok(Some(response)) => {
                        if response.deleted {
                            continue;
                        }
                        match RemoteEntity::from_response(response) {
                            Ok(entity) => {
                                next.extend(entity.references());
                                extras.insert(entity.key(), entity);
                            }
                            Err(error) => {
                                tracing::warn!(%error, "invalid fetched dependency");
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(error) if error.is_retryable() => {
                        drop(conn);
                        return Err(ApplyError::Client(error));
                    }
                    Err(error) => return Err(ApplyError::Client(error)),
                }
            }
            queue = next;
        }

        Ok(extras.into_values().collect())
    }

    async fn publish_board_changed(&self) -> Result<(), AppError> {
        query("UPDATE board_revision SET revision = revision + 1 WHERE id = 1")
            .execute(self.pool)
            .await?;
        let revision: i64 = query_scalar("SELECT revision FROM board_revision WHERE id = 1")
            .fetch_one(self.pool)
            .await?;
        self.events
            .publish_all("board.changed", json!({ "revision": revision }));
        Ok(())
    }
}

#[derive(Debug, Default)]
struct PendingValues {
    fields: BTreeSet<String>,
    all: bool,
    deleted: bool,
}

impl PendingValues {
    fn covers(&self, field: &str) -> bool {
        self.all || self.fields.contains(field)
    }
}

async fn pending_values(
    conn: &mut SqliteConnection,
    entity_type: EntityType,
    entity_id: &str,
) -> Result<Option<PendingValues>, AppError> {
    let mut pending = PendingValues::default();
    let mut found = false;

    if let Some(fields_text) = query_scalar::<_, String>(
        "SELECT fields FROM sync_dirty WHERE entity_type = ? AND entity_id = ?",
    )
    .bind(entity_type.as_str())
    .bind(entity_id)
    .fetch_optional(&mut *conn)
    .await?
    {
        found = true;
        if let Ok(fields) = serde_json::from_str::<Vec<String>>(&fields_text) {
            for field in fields {
                if field == "*" {
                    pending.all = true;
                } else if field == "__deleted__" {
                    pending.deleted = true;
                } else {
                    pending.fields.insert(field);
                }
            }
        }
    }

    let rows = query(
        "SELECT op, field_hlcs FROM sync_outbox \
         WHERE entity_type = ? AND entity_id = ?",
    )
    .bind(entity_type.as_str())
    .bind(entity_id)
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        found = true;
        if row.get::<String, _>("op") == "delete" {
            pending.deleted = true;
            continue;
        }
        let text: String = row.get("field_hlcs");
        if let Ok(fields) = serde_json::from_str::<BTreeMap<String, Hlc>>(&text) {
            pending.fields.extend(fields.into_keys());
        }
    }

    Ok(found.then_some(pending))
}

async fn resolve_issue_references(
    conn: &mut SqliteConnection,
    issue_id: &str,
    document: &mut Value,
) -> Result<(), AppError> {
    let tenant = LOCAL_TENANT_ID.to_string();
    if let Some(project_id) = string_field(document, "project_id") {
        let exists =
            query_scalar::<_, i64>("SELECT 1 FROM project WHERE tenant_id = ? AND id = ? LIMIT 1")
                .bind(&tenant)
                .bind(project_id)
                .fetch_optional(&mut *conn)
                .await?
                .is_some();
        if !exists {
            let default_id = ensure_default_project(conn, LOCAL_TENANT_ID).await?;
            documents::mark_dirty(conn, "project", &default_id, "[\"*\"]").await?;
            document["project_id"] = Value::String(default_id);
        }
    }

    if let Some(parent_id) = string_field(document, "parent_id") {
        let missing = !row_exists(conn, "issue", parent_id).await?
            || parent_cycle(conn, issue_id, parent_id).await?;
        if missing {
            document["parent_id"] = Value::Null;
        }
    }

    if let Some(Value::Array(labels)) = document.get("label_ids") {
        let mut existing = Vec::new();
        for label in labels.iter().filter_map(Value::as_str) {
            let found = query_scalar::<_, i64>(
                "SELECT 1 FROM label WHERE tenant_id = ? AND id = ? LIMIT 1",
            )
            .bind(&tenant)
            .bind(label)
            .fetch_optional(&mut *conn)
            .await?
            .is_some();
            if found {
                existing.push(Value::String(label.to_owned()));
            }
        }
        if existing.len() != labels.len() {
            document["label_ids"] = Value::Array(existing);
        }
    }
    Ok(())
}

async fn parent_cycle(
    conn: &mut SqliteConnection,
    issue_id: &str,
    parent_id: &str,
) -> Result<bool, AppError> {
    let tenant = LOCAL_TENANT_ID.to_string();
    let mut current = Some(parent_id.to_owned());
    for _ in 0..MAX_PARENT_DEPTH {
        let Some(candidate) = current else {
            return Ok(false);
        };
        if candidate == issue_id {
            return Ok(true);
        }
        current = query_scalar::<_, Option<String>>(
            "SELECT parent_id FROM issue WHERE tenant_id = ? AND id = ?",
        )
        .bind(&tenant)
        .bind(&candidate)
        .fetch_optional(&mut *conn)
        .await?
        .flatten();
    }
    // A chain longer than the limit is treated as unsafe.
    Ok(true)
}

async fn conflicting_issue_number(
    conn: &mut SqliteConnection,
    issue_id: &str,
    number: u64,
) -> Result<Option<(String, bool)>, AppError> {
    if number == 0 {
        return Ok(None);
    }
    let number = i64::try_from(number).unwrap_or(i64::MAX);
    let row = query(
        "SELECT id, archived_at FROM issue \
         WHERE tenant_id = ? AND number = ? AND id <> ? LIMIT 1",
    )
    .bind(LOCAL_TENANT_ID.to_string())
    .bind(number)
    .bind(issue_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(|row| {
        let id: String = row.get("id");
        let archived_at: Option<String> = row.get("archived_at");
        (id, archived_at.is_some())
    }))
}

async fn row_exists(
    conn: &mut SqliteConnection,
    table: &str,
    entity_id: &str,
) -> Result<bool, AppError> {
    let found = query_scalar::<_, i64>(&format!("SELECT 1 FROM {table} WHERE id = ? LIMIT 1"))
        .bind(entity_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(found.is_some())
}

async fn observe_last_hlc(
    conn: &mut SqliteConnection,
    seen: Hlc,
    clock_offset_ms: i64,
) -> Result<(), AppError> {
    let last = capture::read_meta(conn, LAST_HLC_KEY)
        .await?
        .and_then(|value| value.parse::<Hlc>().ok());
    let now = capture::corrected_now_ms(clock_offset_ms);
    let observed = Hlc::observe(last.as_ref(), &seen, now);
    if last != Some(observed) {
        capture::write_meta(conn, LAST_HLC_KEY, &observed.to_string()).await?;
    }
    Ok(())
}

fn sort_for_apply(entities: &mut [RemoteEntity]) {
    entities.sort_by_key(|entity| {
        let type_rank = match entity.entity_type {
            EntityType::Project => 0,
            EntityType::Label => 1,
            EntityType::Issue => 2,
            EntityType::Comment => 3,
            EntityType::Activity => 4,
        };
        if entity.deleted {
            (1, 4 - type_rank)
        } else {
            (0, type_rank)
        }
    });
}

fn upsert_change(remote: &RemoteEntity) -> Change {
    Change {
        seq: None,
        device_id: remote.device_id,
        op_id: Uuid::nil(),
        entity_type: remote.entity_type,
        entity_id: remote.entity_id.clone(),
        op: ChangeOp::Upsert,
        hlc: remote.updated_hlc,
        payload: Some(remote.payload.clone()),
        field_hlcs: remote.field_hlcs.clone(),
        received_at: None,
    }
}

fn changed_fields(before: &Value, after: &Value) -> Vec<String> {
    let mut fields = Vec::new();
    if let Some(object) = after.as_object() {
        for (field, value) in object {
            if before.get(field) != Some(value) {
                fields.push(field.clone());
            }
        }
    }
    fields
}

fn string_field<'a>(document: &'a Value, field: &str) -> Option<&'a str> {
    document.get(field).and_then(Value::as_str)
}

fn truncated(value: &Value) -> String {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned());
    if text.len() <= MAX_CONFLICT_VALUE_BYTES {
        return text;
    }
    let mut end = MAX_CONFLICT_VALUE_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn invalid(message: String) -> AppError {
    AppError::Unexpected(anyhow::anyhow!(message))
}

/// Returns the local clock offset persisted by the worker.
pub(crate) async fn read_clock_offset(conn: &mut SqliteConnection) -> Result<i64, AppError> {
    Ok(capture::read_meta(conn, capture::CLOCK_OFFSET_KEY)
        .await?
        .and_then(|value| value.parse().ok())
        .unwrap_or(0))
}

/// Maps an apply failure to the local API error contract.
pub(crate) fn apply_error_to_app(error: ApplyError) -> AppError {
    match error {
        ApplyError::App(error) => error,
        ApplyError::Client(error) => crate::modules::sync::service::client_error_to_app(error),
        ApplyError::Retry(message) => {
            tracing::warn!(%message, "deferring a sync page until the next push");
            AppError::Conflict {
                code: "sync_apply_deferred",
                message: "The sync page is waiting for a local push to finish",
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(entity_type: EntityType, id: &str, deleted: bool) -> RemoteEntity {
        RemoteEntity {
            entity_type,
            entity_id: id.to_owned(),
            deleted,
            payload: Value::Object(Default::default()),
            field_hlcs: BTreeMap::new(),
            updated_hlc: Hlc::new(1, 0, Uuid::nil()),
            device_id: None,
            authoritative: false,
        }
    }

    #[test]
    fn apply_order_is_dependency_order_with_deletes_reversed() {
        let mut batch = vec![
            entity(EntityType::Activity, "a", false),
            entity(EntityType::Comment, "c", false),
            entity(EntityType::Issue, "i", false),
            entity(EntityType::Label, "l", false),
            entity(EntityType::Project, "p", false),
            entity(EntityType::Project, "pd", true),
            entity(EntityType::Comment, "cd", true),
        ];
        sort_for_apply(&mut batch);
        let order = batch
            .iter()
            .map(|entity| (entity.entity_type.as_str(), entity.deleted))
            .collect::<Vec<_>>();
        assert_eq!(
            order,
            vec![
                ("project", false),
                ("label", false),
                ("issue", false),
                ("comment", false),
                ("activity", false),
                ("comment", true),
                ("project", true),
            ]
        );
    }

    #[test]
    fn conflict_values_are_capped_at_four_kibibytes() {
        let value = Value::String("x".repeat(MAX_CONFLICT_VALUE_BYTES * 2));
        let text = truncated(&value);
        assert!(text.len() <= MAX_CONFLICT_VALUE_BYTES);
        assert!(text.starts_with('"'));
    }

    #[test]
    fn hub_current_tombstones_are_authoritative() {
        let response = EntityResponse {
            entity_type: EntityType::Comment,
            entity_id: "comment-1".to_owned(),
            deleted: true,
            payload: Value::Null,
            field_hlcs: BTreeMap::new(),
            updated_hlc: Hlc::new(1, 0, Uuid::nil()),
        };
        let entity = RemoteEntity::from_response(response).expect("entity");
        assert!(entity.deleted);
        assert!(entity.authoritative);
    }
}
