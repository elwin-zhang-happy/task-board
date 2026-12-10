//! Property tests for the merge rules: order independence, idempotence, and
//! terminal deletes.

use std::collections::BTreeMap;

use lighthouse_task_board_sync_core::hlc::Hlc;
use lighthouse_task_board_sync_core::merge::{
    EntityState, RejectReason, merge_delete, merge_upsert,
};
use lighthouse_task_board_sync_core::protocol::{Change, ChangeOp, EntityType};
use proptest::prelude::*;
use serde_json::{Value, json};
use uuid::Uuid;

const ISSUE_ID: &str = "01932f7c-0000-7000-8000-000000000001";
const PROJECT_ID: &str = "default-00000000-0000-0000-0000-000000000001";

const ISSUE_MUTABLE_FIELDS: [&str; 11] = [
    "title",
    "description",
    "status",
    "priority",
    "position",
    "project_id",
    "label_ids",
    "due_date",
    "parent_id",
    "archived_at",
    "number",
];

const STATUSES: [&str; 7] = [
    "backlog",
    "todo",
    "in_progress",
    "in_review",
    "done",
    "blocked",
    "cancelled",
];
const PRIORITIES: [&str; 5] = ["urgent", "high", "medium", "low", "none"];
const IDS: [&str; 3] = [
    "01932f80-0000-7000-8000-000000000002",
    "01932f81-0000-7000-8000-000000000003",
    "01932f82-0000-7000-8000-000000000004",
];
const DATES: [&str; 3] = ["2026-12-20", "2027-01-01", "2027-06-30"];

fn mix(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

fn node(index: usize) -> Uuid {
    Uuid::from_u128(index as u128 + 1)
}

/// Distinct, totally ordered HLC per (change, field): the node is unique, so
/// two fields can never share an HLC even when the random parts collide.
fn field_hlc(tick: u64, change_index: usize, field_index: usize) -> Hlc {
    let seed = mix(tick
        ^ (change_index as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93)
        ^ (field_index as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let physical = seed & 0x00FF_FFFF_FFFF_FFFF;
    let counter = ((seed >> 56) as u32) & 0x7;
    let node = Uuid::from_u128(((change_index as u128) << 64) | (field_index as u128 + 1));
    Hlc::new(physical, counter, node)
}

fn record_hlc(tick: u64, change_index: usize) -> Hlc {
    let seed = mix(tick ^ (change_index as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93));
    Hlc::new(seed & 0x00FF_FFFF_FFFF_FFFF, 0, node(change_index))
}

fn arb_text(max_chars: usize) -> impl Strategy<Value = String> {
    prop::string::string_regex(&format!(
        "[A-Za-z0-9][A-Za-z0-9 ]{{0,{}}}",
        max_chars.saturating_sub(1)
    ))
    .expect("valid text pattern")
}

fn arb_issue_seed() -> impl Strategy<Value = IssueSeed> {
    (
        any::<u64>(),
        arb_text(40),
        prop::string::string_regex("[A-Za-z0-9 ]{0,80}").expect("valid description pattern"),
        prop::sample::select(STATUSES.to_vec()),
        prop::sample::select(PRIORITIES.to_vec()),
        -1_000_000.0f64..1_000_000.0,
        prop::sample::select(vec![PROJECT_ID, IDS[0]]),
        prop::collection::vec(prop::sample::select(IDS.to_vec()), 0..3),
        prop::option::of(prop::sample::select(DATES.to_vec())),
        prop::option::of(prop::sample::select(IDS.to_vec())),
        prop::option::of(prop::sample::select(vec![
            "2026-12-10T00:00:00Z",
            "2026-12-11T12:00:00Z",
        ])),
        1u64..10_000,
    )
        .prop_map(
            |(
                tick,
                title,
                description,
                status,
                priority,
                position,
                project_id,
                label_ids,
                due_date,
                parent_id,
                archived_at,
                number,
            )| IssueSeed {
                tick,
                title,
                description,
                status,
                priority,
                position,
                project_id,
                label_ids,
                due_date,
                parent_id,
                archived_at,
                number,
            },
        )
}

#[derive(Debug, Clone)]
struct IssueSeed {
    tick: u64,
    title: String,
    description: String,
    status: &'static str,
    priority: &'static str,
    position: f64,
    project_id: &'static str,
    label_ids: Vec<&'static str>,
    due_date: Option<&'static str>,
    parent_id: Option<&'static str>,
    archived_at: Option<&'static str>,
    number: u64,
}

impl IssueSeed {
    fn value(&self, field: &str) -> Value {
        match field {
            "title" => Value::String(self.title.clone()),
            "description" => Value::String(self.description.clone()),
            "status" => Value::String(self.status.to_owned()),
            "priority" => Value::String(self.priority.to_owned()),
            "position" => json!(self.position),
            "project_id" => Value::String(self.project_id.to_owned()),
            "label_ids" => json!(self.label_ids),
            "due_date" => self.due_date.map_or(Value::Null, |date| json!(date)),
            "parent_id" => self.parent_id.map_or(Value::Null, |id| json!(id)),
            "archived_at" => self.archived_at.map_or(Value::Null, |at| json!(at)),
            "number" => json!(self.number),
            other => panic!("unhandled issue field {other}"),
        }
    }
}

fn build_issue_change(seed: &IssueSeed, change_index: usize) -> Change {
    let mut payload = json!({
        "id": ISSUE_ID,
        "created_at": "2026-12-10T09:00:00Z",
    });
    let mut field_hlcs = BTreeMap::new();
    for (field_index, field) in ISSUE_MUTABLE_FIELDS.iter().enumerate() {
        payload[*field] = seed.value(field);
        field_hlcs.insert(
            (*field).to_owned(),
            field_hlc(seed.tick, change_index, field_index),
        );
    }
    let entity_hlc = field_hlcs
        .values()
        .copied()
        .max()
        .expect("every change asserts fields");
    Change {
        seq: None,
        device_id: None,
        op_id: Uuid::from_u128(change_index as u128 + 1),
        entity_type: EntityType::Issue,
        entity_id: ISSUE_ID.to_owned(),
        op: ChangeOp::Upsert,
        hlc: entity_hlc,
        payload: Some(payload),
        field_hlcs,
        received_at: None,
    }
}

fn apply_issue_changes(changes: &[Change]) -> EntityState {
    let mut state: Option<EntityState> = None;
    for change in changes {
        let outcome = merge_upsert(state.as_ref(), change);
        if outcome.rejected.is_none() {
            state = Some(outcome.state);
        }
    }
    state.expect("at least one change")
}

fn shuffled(changes: &[Change], seed: u64) -> Vec<Change> {
    let mut keyed: Vec<(u64, Change)> = changes
        .iter()
        .cloned()
        .enumerate()
        .map(|(index, change)| (mix(seed ^ index as u64), change))
        .collect();
    keyed.sort_by_key(|(key, _)| *key);
    keyed.into_iter().map(|(_, change)| change).collect()
}

proptest! {
    #[test]
    fn issue_merge_is_order_independent_and_idempotent(
        seeds in prop::collection::vec(arb_issue_seed(), 1..10),
        shuffle_seed in any::<u64>(),
    ) {
        let changes: Vec<Change> = seeds
            .iter()
            .enumerate()
            .map(|(index, seed)| build_issue_change(seed, index))
            .collect();
        let forward = apply_issue_changes(&changes);

        let mut reversed_changes = changes.clone();
        reversed_changes.reverse();
        prop_assert_eq!(&forward, &apply_issue_changes(&reversed_changes));

        prop_assert_eq!(&forward, &apply_issue_changes(&shuffled(&changes, shuffle_seed)));

        let doubled: Vec<Change> = changes
            .iter()
            .flat_map(|change| [change.clone(), change.clone()])
            .collect();
        prop_assert_eq!(&forward, &apply_issue_changes(&doubled));
    }
}

#[derive(Debug, Clone)]
struct ProjectSeed {
    tick: u64,
    name: String,
    color: String,
}

fn arb_project_seed() -> impl Strategy<Value = ProjectSeed> {
    (
        any::<u64>(),
        arb_text(60),
        prop::sample::select(vec!["#64748b", "#EF4444"]),
    )
        .prop_map(|(tick, name, color)| ProjectSeed {
            tick,
            name,
            color: color.to_owned(),
        })
}

fn build_project_change(seed: &ProjectSeed, change_index: usize) -> Change {
    let hlc = record_hlc(seed.tick, change_index);
    let mut field_hlcs = BTreeMap::new();
    for field in ["id", "name", "color", "created_at"] {
        field_hlcs.insert(field.to_owned(), hlc);
    }
    Change {
        seq: None,
        device_id: None,
        op_id: Uuid::from_u128(10_000 + change_index as u128),
        entity_type: EntityType::Project,
        entity_id: PROJECT_ID.to_owned(),
        op: ChangeOp::Upsert,
        hlc,
        payload: Some(json!({
            "id": PROJECT_ID,
            "name": seed.name,
            "color": seed.color,
            "created_at": "2026-12-09T00:00:00Z",
        })),
        field_hlcs,
        received_at: None,
    }
}

fn apply_project_changes(changes: &[Change]) -> EntityState {
    let mut state: Option<EntityState> = None;
    for change in changes {
        let outcome = merge_upsert(state.as_ref(), change);
        if outcome.rejected.is_none() {
            state = Some(outcome.state);
        }
    }
    state.expect("at least one change")
}

proptest! {
    #[test]
    fn record_level_merge_is_order_independent_and_idempotent(
        seeds in prop::collection::vec(arb_project_seed(), 1..10),
        shuffle_seed in any::<u64>(),
    ) {
        let changes: Vec<Change> = seeds
            .iter()
            .enumerate()
            .map(|(index, seed)| build_project_change(seed, index))
            .collect();
        let forward = apply_project_changes(&changes);

        let mut reversed_changes = changes.clone();
        reversed_changes.reverse();
        prop_assert_eq!(&forward, &apply_project_changes(&reversed_changes));
        prop_assert_eq!(&forward, &apply_project_changes(&shuffled(&changes, shuffle_seed)));

        let doubled: Vec<Change> = changes
            .iter()
            .flat_map(|change| [change.clone(), change.clone()])
            .collect();
        prop_assert_eq!(&forward, &apply_project_changes(&doubled));
    }

    #[test]
    fn delete_is_terminal_in_any_order(
        seeds in prop::collection::vec(arb_project_seed(), 0..6),
        delete_node in any::<u8>(),
    ) {
        let upserts: Vec<Change> = seeds
            .iter()
            .enumerate()
            .map(|(index, seed)| build_project_change(seed, index))
            .collect();
        let delete_hlc = Hlc::new(u64::MAX - 1, 0, Uuid::from_bytes([delete_node; 16]));

        let after_upserts = {
            let mut state: Option<EntityState> = None;
            for change in &upserts {
                state = Some(merge_upsert(state.as_ref(), change).state);
            }
            state
        };
        let delete_after_upserts = merge_delete(EntityType::Project, after_upserts.as_ref(), delete_hlc);
        prop_assert!(delete_after_upserts.applied);
        let tombstone = delete_after_upserts.state.expect("tombstone");
        prop_assert!(tombstone.deleted);
        prop_assert!(tombstone.field_hlcs.is_empty());
        prop_assert_eq!(tombstone.updated_hlc, delete_hlc);

        let delete_first = merge_delete(EntityType::Project, None, delete_hlc);
        prop_assert!(delete_first.applied);
        let mut delete_then_upserts = delete_first.state.expect("tombstone");
        for change in &upserts {
            let outcome = merge_upsert(Some(&delete_then_upserts), change);
            prop_assert_eq!(outcome.rejected, Some(RejectReason::Deleted));
            delete_then_upserts = outcome.state;
        }
        prop_assert!(delete_then_upserts.deleted);
        prop_assert!(delete_then_upserts.field_hlcs.is_empty());
        prop_assert_eq!(delete_then_upserts.updated_hlc, delete_hlc);

        let repeated = merge_delete(EntityType::Project, Some(&delete_then_upserts), delete_hlc);
        prop_assert!(!repeated.applied);
        prop_assert!(!repeated.is_stale());
    }
}
