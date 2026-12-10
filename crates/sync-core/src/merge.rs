//! Field-level and record-level last-write-wins merge rules.
//!
//! Issues merge field by field: an incoming field is written only when its HLC
//! is strictly greater than the stored field HLC. Projects, labels, comments,
//! and activities merge as a whole record: the change wins only when its HLC
//! is strictly greater than the stored `updated_hlc`. Deletion is terminal.
//! `number` is not special-cased here; the sync hub owns numbering and rewrites
//! it before calling the merge.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::hlc::Hlc;
use crate::protocol::{Change, ChangeOp, EntityType};

/// Current state of one entity on a replica.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityState {
    pub payload: Value,
    pub field_hlcs: BTreeMap<String, Hlc>,
    pub updated_hlc: Hlc,
    pub deleted: bool,
}

impl EntityState {
    pub fn new(payload: Value, field_hlcs: BTreeMap<String, Hlc>, updated_hlc: Hlc) -> EntityState {
        EntityState {
            payload,
            field_hlcs,
            updated_hlc,
            deleted: false,
        }
    }

    fn tombstone(payload: Value, updated_hlc: Hlc) -> EntityState {
        EntityState {
            payload,
            field_hlcs: BTreeMap::new(),
            updated_hlc,
            deleted: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    /// The entity is already deleted; deletion is terminal.
    Deleted,
    /// Issue and activity documents cannot be deleted.
    DeleteNotAllowed,
    /// An upsert change arrived without its document.
    MissingPayload,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UpsertOutcome {
    pub state: EntityState,
    /// Fields this change wrote.
    pub winning_fields: Vec<String>,
    /// Fields whose stored HLC is newer than the incoming one.
    pub stale_fields: Vec<String>,
    pub rejected: Option<RejectReason>,
}

impl UpsertOutcome {
    pub fn applied(&self) -> bool {
        !self.winning_fields.is_empty()
    }

    /// True when nothing won and at least one field lost: the hub rejects such
    /// a change with `stale`.
    pub fn is_stale(&self) -> bool {
        self.rejected.is_none() && self.winning_fields.is_empty() && !self.stale_fields.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeleteOutcome {
    /// State to persist. `None` only when a delete is rejected for an entity
    /// that has no local state.
    pub state: Option<EntityState>,
    pub applied: bool,
    /// The delete HLC is not newer than the stored state.
    pub stale: bool,
    pub rejected: Option<RejectReason>,
}

impl DeleteOutcome {
    pub fn is_stale(&self) -> bool {
        self.stale
    }
}

/// Applies an upsert change to `current` (or creates the entity when `None`).
///
/// This function assumes the change was validated with
/// [`crate::entity::validate_change`]. Created fields (`id`, `created_at`) are
/// never rewritten by a later change; unknown fields in the stored payload are
/// preserved.
pub fn merge_upsert(current: Option<&EntityState>, change: &Change) -> UpsertOutcome {
    debug_assert_eq!(change.op, ChangeOp::Upsert);
    if let Some(current) = current
        && current.deleted
    {
        return UpsertOutcome {
            state: current.clone(),
            winning_fields: Vec::new(),
            stale_fields: Vec::new(),
            rejected: Some(RejectReason::Deleted),
        };
    }
    let Some(payload) = change.payload.as_ref() else {
        return UpsertOutcome {
            state: current.cloned().unwrap_or_else(|| {
                EntityState::new(Value::Object(Map::new()), BTreeMap::new(), change.hlc)
            }),
            winning_fields: Vec::new(),
            stale_fields: Vec::new(),
            rejected: Some(RejectReason::MissingPayload),
        };
    };

    match current {
        None => UpsertOutcome {
            state: EntityState {
                payload: payload.clone(),
                field_hlcs: change.field_hlcs.clone(),
                updated_hlc: change.hlc,
                deleted: false,
            },
            winning_fields: payload_keys(payload),
            stale_fields: Vec::new(),
            rejected: None,
        },
        Some(current) if change.entity_type == EntityType::Issue => {
            merge_issue_fields(current, change, payload)
        }
        Some(current) => merge_record(current, change, payload),
    }
}

/// Applies a delete change. Deleting an entity the replica has never seen
/// leaves a tombstone so a late upsert cannot resurrect it.
pub fn merge_delete(
    entity_type: EntityType,
    current: Option<&EntityState>,
    hlc: Hlc,
) -> DeleteOutcome {
    if matches!(entity_type, EntityType::Issue | EntityType::Activity) {
        return DeleteOutcome {
            state: current.cloned(),
            applied: false,
            stale: false,
            rejected: Some(RejectReason::DeleteNotAllowed),
        };
    }
    match current {
        Some(current) if current.deleted => DeleteOutcome {
            state: Some(current.clone()),
            applied: false,
            stale: false,
            rejected: None,
        },
        Some(current) => match hlc.cmp(&current.updated_hlc) {
            Ordering::Greater => DeleteOutcome {
                state: Some(EntityState::tombstone(current.payload.clone(), hlc)),
                applied: true,
                stale: false,
                rejected: None,
            },
            _ => DeleteOutcome {
                state: Some(current.clone()),
                applied: false,
                stale: true,
                rejected: None,
            },
        },
        None => DeleteOutcome {
            state: Some(EntityState::tombstone(Value::Object(Map::new()), hlc)),
            applied: true,
            stale: false,
            rejected: None,
        },
    }
}

fn merge_issue_fields(current: &EntityState, change: &Change, incoming: &Value) -> UpsertOutcome {
    let mut payload = current.payload.clone();
    let mut field_hlcs = current.field_hlcs.clone();
    let mut winning_fields = Vec::new();
    let mut stale_fields = Vec::new();

    for (field, incoming_hlc) in &change.field_hlcs {
        if is_created_field(field) {
            continue;
        }
        match current.field_hlcs.get(field) {
            Some(stored) if incoming_hlc < stored => stale_fields.push(field.clone()),
            Some(stored) if incoming_hlc == stored => {}
            _ => {
                let value = incoming.get(field).cloned().unwrap_or(Value::Null);
                set_field(&mut payload, field, value);
                field_hlcs.insert(field.clone(), *incoming_hlc);
                winning_fields.push(field.clone());
            }
        }
    }

    if winning_fields.is_empty() {
        return UpsertOutcome {
            state: current.clone(),
            winning_fields,
            stale_fields,
            rejected: None,
        };
    }
    UpsertOutcome {
        state: EntityState {
            payload,
            field_hlcs,
            updated_hlc: current.updated_hlc.max(change.hlc),
            deleted: false,
        },
        winning_fields,
        stale_fields,
        rejected: None,
    }
}

fn merge_record(current: &EntityState, change: &Change, incoming: &Value) -> UpsertOutcome {
    match change.hlc.cmp(&current.updated_hlc) {
        Ordering::Greater => {
            let mut payload = incoming.clone();
            preserve_field(&mut payload, &current.payload, "id");
            preserve_field(&mut payload, &current.payload, "created_at");
            UpsertOutcome {
                state: EntityState {
                    payload,
                    field_hlcs: change.field_hlcs.clone(),
                    updated_hlc: change.hlc,
                    deleted: false,
                },
                winning_fields: payload_keys(incoming),
                stale_fields: Vec::new(),
                rejected: None,
            }
        }
        Ordering::Equal => UpsertOutcome {
            state: current.clone(),
            winning_fields: Vec::new(),
            stale_fields: Vec::new(),
            rejected: None,
        },
        Ordering::Less => UpsertOutcome {
            state: current.clone(),
            winning_fields: Vec::new(),
            stale_fields: payload_keys(incoming),
            rejected: None,
        },
    }
}

fn is_created_field(field: &str) -> bool {
    field == "id" || field == "created_at"
}

fn payload_keys(payload: &Value) -> Vec<String> {
    match payload {
        Value::Object(map) => {
            let mut keys: Vec<String> = map.keys().cloned().collect();
            keys.sort();
            keys
        }
        _ => Vec::new(),
    }
}

fn set_field(payload: &mut Value, field: &str, value: Value) {
    if !payload.is_object() {
        *payload = Value::Object(Map::new());
    }
    if let Value::Object(map) = payload {
        map.insert(field.to_owned(), value);
    }
}

fn preserve_field(target: &mut Value, source: &Value, field: &str) {
    if let Some(value) = source.get(field) {
        set_field(target, field, value.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn node(byte: u8) -> Uuid {
        let mut bytes = [0u8; 16];
        bytes[15] = byte;
        Uuid::from_bytes(bytes)
    }

    fn hlc(physical: u64, counter: u32, byte: u8) -> Hlc {
        Hlc::new(physical, counter, node(byte))
    }

    fn issue_document(number: u64, title: &str, description: &str) -> Value {
        serde_json::json!({
            "id": "01932f7c-0000-7000-8000-000000000001",
            "number": number,
            "title": title,
            "description": description,
            "status": "todo",
            "priority": "none",
            "due_date": null,
            "position": 1024.0,
            "parent_id": null,
            "project_id": "default-00000000-0000-0000-0000-000000000001",
            "archived_at": null,
            "label_ids": [],
            "created_at": "2026-12-10T09:00:00Z"
        })
    }

    fn issue_change(op_id: u128, hlc_value: Hlc, payload: Value, fields: &[(&str, Hlc)]) -> Change {
        Change {
            seq: None,
            device_id: None,
            op_id: Uuid::from_u128(op_id),
            entity_type: EntityType::Issue,
            entity_id: "01932f7c-0000-7000-8000-000000000001".to_owned(),
            op: ChangeOp::Upsert,
            hlc: hlc_value,
            payload: Some(payload),
            field_hlcs: fields
                .iter()
                .map(|(field, hlc)| ((*field).to_owned(), *hlc))
                .collect(),
            received_at: None,
        }
    }

    fn project_change(hlc_value: Hlc, payload: Value) -> Change {
        Change {
            seq: None,
            device_id: None,
            op_id: Uuid::from_u128(99),
            entity_type: EntityType::Project,
            entity_id: "default-00000000-0000-0000-0000-000000000001".to_owned(),
            op: ChangeOp::Upsert,
            hlc: hlc_value,
            payload: Some(payload),
            field_hlcs: BTreeMap::new(),
            received_at: None,
        }
    }

    fn project_document(name: &str) -> Value {
        serde_json::json!({
            "id": "default-00000000-0000-0000-0000-000000000001",
            "name": name,
            "color": "#64748b",
            "created_at": "2026-12-09T00:00:00Z"
        })
    }

    #[test]
    fn creates_new_issue_with_its_field_hlcs() {
        let title_hlc = hlc(10, 0, 1);
        let change = issue_change(
            1,
            hlc(10, 1, 1),
            issue_document(1, "New", ""),
            &[("title", title_hlc)],
        );
        let outcome = merge_upsert(None, &change);
        assert_eq!(outcome.rejected, None);
        assert_eq!(
            outcome.winning_fields,
            issue_document(1, "New", "")
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
        );
        assert_eq!(outcome.state.updated_hlc, change.hlc);
        assert!(!outcome.state.deleted);
        assert_eq!(outcome.state.field_hlcs.get("title"), Some(&title_hlc));
    }

    #[test]
    fn issue_fields_merge_independently() {
        let created = issue_change(
            1,
            hlc(10, 0, 1),
            issue_document(1, "Title A", "Desc A"),
            &[("title", hlc(10, 0, 1)), ("description", hlc(10, 0, 1))],
        );
        let state = merge_upsert(None, &created).state;

        let mut second_payload = issue_document(1, "Title B", "Desc A");
        second_payload["status"] = Value::String("done".to_owned());
        let second = issue_change(
            2,
            hlc(11, 0, 1),
            second_payload,
            &[("status", hlc(11, 0, 1))],
        );
        let outcome = merge_upsert(Some(&state), &second);
        assert_eq!(outcome.winning_fields, vec!["status".to_owned()]);
        assert_eq!(outcome.state.payload["title"], "Title A");
        assert_eq!(outcome.state.payload["description"], "Desc A");
        assert_eq!(outcome.state.payload["status"], "done");

        let mut third_payload = issue_document(1, "Title B", "Desc B");
        third_payload["status"] = Value::String("todo".to_owned());
        let third = issue_change(
            3,
            hlc(12, 0, 1),
            third_payload,
            &[
                ("title", hlc(12, 0, 1)),
                ("description", hlc(12, 0, 1)),
                ("status", hlc(9, 0, 1)),
            ],
        );
        let outcome = merge_upsert(Some(&outcome.state), &third);
        assert_eq!(
            outcome.winning_fields,
            vec!["description".to_owned(), "title".to_owned()]
        );
        assert_eq!(outcome.stale_fields, vec!["status".to_owned()]);
        assert_eq!(outcome.state.payload["title"], "Title B");
        assert_eq!(outcome.state.payload["description"], "Desc B");
        assert_eq!(outcome.state.payload["status"], "done");
    }

    #[test]
    fn equal_field_hlc_is_idempotent_and_older_is_stale() {
        let change = issue_change(
            1,
            hlc(10, 0, 1),
            issue_document(1, "Same", ""),
            &[("title", hlc(10, 0, 1))],
        );
        let state = merge_upsert(None, &change).state;
        let repeated = merge_upsert(Some(&state), &change);
        assert!(!repeated.applied());
        assert!(!repeated.is_stale());
        assert_eq!(repeated.state, state);

        let mut older_payload = issue_document(1, "Older", "");
        older_payload["status"] = Value::String("done".to_owned());
        let older = issue_change(2, hlc(9, 0, 2), older_payload, &[("title", hlc(9, 0, 2))]);
        let outcome = merge_upsert(Some(&state), &older);
        assert!(outcome.is_stale());
        assert_eq!(outcome.stale_fields, vec!["title".to_owned()]);
        assert_eq!(outcome.state, state);
    }

    #[test]
    fn created_at_is_never_rewritten() {
        let base = issue_change(
            1,
            hlc(10, 0, 1),
            issue_document(1, "Title", ""),
            &[("title", hlc(10, 0, 1))],
        );
        let state = merge_upsert(None, &base).state;
        let mut payload = issue_document(1, "Title 2", "");
        payload["created_at"] = Value::String("2030-01-01T00:00:00Z".to_owned());
        let update = issue_change(
            2,
            hlc(11, 0, 1),
            payload,
            &[("title", hlc(11, 0, 1)), ("created_at", hlc(11, 0, 1))],
        );
        let outcome = merge_upsert(Some(&state), &update);
        assert_eq!(outcome.winning_fields, vec!["title".to_owned()]);
        assert_eq!(outcome.state.payload["created_at"], "2026-12-10T09:00:00Z");
        assert_eq!(
            outcome.state.field_hlcs.get("created_at"),
            state.field_hlcs.get("created_at")
        );
    }

    #[test]
    fn unknown_fields_and_unsent_fields_are_preserved() {
        let mut document = issue_document(1, "Title", "");
        document["future_field"] = serde_json::json!({"kept": true});
        let base = issue_change(1, hlc(10, 0, 1), document, &[("title", hlc(10, 0, 1))]);
        let state = merge_upsert(None, &base).state;

        let update = issue_change(
            2,
            hlc(11, 0, 1),
            issue_document(1, "Title 2", "Desc"),
            &[("title", hlc(11, 0, 1))],
        );
        let outcome = merge_upsert(Some(&state), &update);
        assert_eq!(
            outcome.state.payload["future_field"],
            serde_json::json!({"kept": true})
        );
        assert_eq!(outcome.state.payload["description"], "");
    }

    #[test]
    fn label_ids_win_as_one_set() {
        let mut document = issue_document(1, "Title", "");
        document["label_ids"] = serde_json::json!(["a"]);
        let base = issue_change(1, hlc(10, 0, 1), document, &[("label_ids", hlc(10, 0, 1))]);
        let state = merge_upsert(None, &base).state;

        let mut newer = issue_document(1, "Title", "");
        newer["label_ids"] = serde_json::json!(["b"]);
        let update = issue_change(2, hlc(11, 0, 1), newer, &[("label_ids", hlc(11, 0, 1))]);
        let outcome = merge_upsert(Some(&state), &update);
        assert_eq!(outcome.state.payload["label_ids"], serde_json::json!(["b"]));
    }

    #[test]
    fn record_level_lww_uses_updated_hlc() {
        let base = project_change(hlc(10, 0, 1), project_document("Old"));
        let state = merge_upsert(None, &base).state;

        let older = project_change(hlc(9, 0, 1), project_document("Older"));
        let outcome = merge_upsert(Some(&state), &older);
        assert!(outcome.is_stale());
        assert_eq!(outcome.state.payload["name"], "Old");

        let equal = project_change(hlc(10, 0, 1), project_document("Same"));
        let outcome = merge_upsert(Some(&state), &equal);
        assert_eq!(outcome.state, state);
        assert!(!outcome.is_stale());

        let newer = project_change(hlc(11, 0, 1), project_document("New"));
        let outcome = merge_upsert(Some(&state), &newer);
        assert!(outcome.applied());
        assert_eq!(outcome.state.payload["name"], "New");
        assert_eq!(outcome.state.updated_hlc, hlc(11, 0, 1));
        assert_eq!(outcome.state.payload["created_at"], "2026-12-09T00:00:00Z");
    }

    #[test]
    fn delete_is_terminal_and_older_deletes_are_stale() {
        let base = project_change(hlc(10, 0, 1), project_document("Alive"));
        let state = merge_upsert(None, &base).state;

        let stale_delete = merge_delete(EntityType::Project, Some(&state), hlc(5, 0, 1));
        assert!(stale_delete.is_stale());
        assert!(!stale_delete.applied);
        assert_eq!(stale_delete.state.as_ref(), Some(&state));

        let delete = merge_delete(EntityType::Project, Some(&state), hlc(11, 0, 1));
        assert!(delete.applied);
        let tombstone = delete.state.expect("tombstone");
        assert!(tombstone.deleted);
        assert!(tombstone.field_hlcs.is_empty());
        assert_eq!(tombstone.updated_hlc, hlc(11, 0, 1));

        let repeated = merge_delete(EntityType::Project, Some(&tombstone), hlc(11, 0, 1));
        assert!(!repeated.applied);
        assert!(!repeated.is_stale());

        let resurrect = merge_upsert(
            Some(&tombstone),
            &project_change(hlc(12, 0, 1), project_document("Back")),
        );
        assert_eq!(resurrect.rejected, Some(RejectReason::Deleted));
        assert_eq!(resurrect.state, tombstone);
    }

    #[test]
    fn deleting_an_unknown_entity_leaves_a_tombstone() {
        let delete = merge_delete(EntityType::Label, None, hlc(10, 0, 1));
        assert!(delete.applied);
        let tombstone = delete.state.expect("tombstone");
        assert!(tombstone.deleted);
        assert_eq!(tombstone.payload, serde_json::json!({}));
        assert!(tombstone.field_hlcs.is_empty());
    }

    #[test]
    fn every_deletable_entity_ends_in_a_terminal_tombstone() {
        for entity_type in [EntityType::Project, EntityType::Label, EntityType::Comment] {
            let document = serde_json::json!({"id": "entity-1"});
            let base = record_change(entity_type, "entity-1", document.clone(), hlc(10, 0, 1));
            let state = merge_upsert(None, &base).state;

            let delete = merge_delete(entity_type, Some(&state), hlc(11, 0, 1));
            assert!(delete.applied, "{entity_type:?} delete should apply");
            let tombstone = delete.state.expect("tombstone");
            assert!(tombstone.deleted);
            assert!(tombstone.field_hlcs.is_empty());

            let resurrect = merge_upsert(
                Some(&tombstone),
                &record_change(entity_type, "entity-1", document, hlc(12, 0, 1)),
            );
            assert_eq!(resurrect.rejected, Some(RejectReason::Deleted));
        }
    }

    #[test]
    fn issue_and_activity_deletes_are_rejected() {
        for entity_type in [EntityType::Issue, EntityType::Activity] {
            let outcome = merge_delete(entity_type, None, hlc(10, 0, 1));
            assert_eq!(outcome.rejected, Some(RejectReason::DeleteNotAllowed));
            assert!(!outcome.applied);
            assert!(outcome.state.is_none());
        }
    }

    #[test]
    fn record_level_lww_applies_to_every_record_entity() {
        let cases = [
            (
                EntityType::Label,
                "label-1",
                serde_json::json!({
                    "id": "label-1", "name": "old", "color": "#64748b",
                    "created_at": "2026-12-09T00:00:00Z"
                }),
                serde_json::json!({
                    "id": "label-1", "name": "new", "color": "#64748b",
                    "created_at": "2026-12-09T00:00:00Z"
                }),
            ),
            (
                EntityType::Comment,
                "comment-1",
                serde_json::json!({
                    "id": "comment-1", "issue_id": "issue-1", "parent_id": null,
                    "author_type": "user", "author_name": null, "body": "old",
                    "metadata": null, "created_at": "2026-12-09T00:00:00Z"
                }),
                serde_json::json!({
                    "id": "comment-1", "issue_id": "issue-1", "parent_id": null,
                    "author_type": "user", "author_name": null, "body": "new",
                    "metadata": null, "created_at": "2026-12-09T00:00:00Z"
                }),
            ),
            (
                EntityType::Activity,
                "activity-1",
                serde_json::json!({
                    "id": "activity-1", "issue_id": "issue-1", "kind": "created",
                    "payload": "{}", "created_at": "2026-12-09T00:00:00Z"
                }),
                serde_json::json!({
                    "id": "activity-1", "issue_id": "issue-1", "kind": "moved",
                    "payload": "{}", "created_at": "2026-12-09T00:00:00Z"
                }),
            ),
        ];
        for (entity_type, entity_id, old_document, new_document) in cases {
            let base = record_change(entity_type, entity_id, old_document.clone(), hlc(10, 0, 1));
            let state = merge_upsert(None, &base).state;

            let older = record_change(entity_type, entity_id, old_document, hlc(9, 0, 1));
            let outcome = merge_upsert(Some(&state), &older);
            assert!(
                outcome.is_stale(),
                "{entity_type:?} older change should be stale"
            );

            let newer = record_change(entity_type, entity_id, new_document.clone(), hlc(11, 0, 1));
            let outcome = merge_upsert(Some(&state), &newer);
            assert!(outcome.applied(), "{entity_type:?} newer change should win");
            assert_eq!(outcome.state.payload, new_document);
            assert_eq!(outcome.state.updated_hlc, hlc(11, 0, 1));
        }
    }

    fn record_change(
        entity_type: EntityType,
        entity_id: &str,
        payload: Value,
        hlc_value: Hlc,
    ) -> Change {
        let field_hlcs = match payload.as_object() {
            Some(map) => map.keys().map(|field| (field.clone(), hlc_value)).collect(),
            None => BTreeMap::new(),
        };
        Change {
            seq: None,
            device_id: None,
            op_id: Uuid::from_u128(500),
            entity_type,
            entity_id: entity_id.to_owned(),
            op: ChangeOp::Upsert,
            hlc: hlc_value,
            payload: Some(payload),
            field_hlcs,
            received_at: None,
        }
    }

    #[test]
    fn missing_payload_is_rejected() {
        let mut change = issue_change(1, hlc(10, 0, 1), issue_document(1, "Title", ""), &[]);
        change.payload = None;
        let outcome = merge_upsert(None, &change);
        assert_eq!(outcome.rejected, Some(RejectReason::MissingPayload));
        assert!(!outcome.applied());
    }
}
