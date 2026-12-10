//! Wire types exchanged by the desktop client and the sync hub.
//!
//! The JSON field names in this module are the frozen `protocol = 1` contract
//! described in `docs/sync.md` §7.4. Serde ignores unknown fields, so newer
//! servers can add fields without breaking older clients.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::hlc::Hlc;

/// Protocol version frozen by M1. Any wire change must bump this value.
pub const PROTOCOL_VERSION: u32 = 1;
/// Request/response header carrying the protocol version.
pub const PROTOCOL_HEADER: &str = "x-sync-protocol";

pub const MAX_PUSH_CHANGES: usize = 500;
pub const MAX_PULL_CHANGES: usize = 500;
pub const MAX_PUSH_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_PULL_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_DOCUMENT_BYTES: usize = 256 * 1024;
pub const MAX_NUMBER_RESERVATION: u32 = 1_000;
pub const DEFAULT_NUMBER_RESERVATION: u32 = 100;

/// Wire error codes documented in `docs/sync.md` §7.8.
pub mod error_code {
    pub const BAD_REQUEST: &str = "bad_request";
    pub const UNAUTHORIZED: &str = "unauthorized";
    pub const DEVICE_REVOKED: &str = "device_revoked";
    pub const RESET_REQUIRED: &str = "reset_required";
    pub const WORKSPACE_INITIALIZED: &str = "workspace_initialized";
    pub const STALE: &str = "stale";
    pub const DELETED: &str = "deleted";
    pub const INVALID: &str = "invalid";
    pub const INVALID_DOCUMENT: &str = "invalid_document";
    pub const PAYLOAD_TOO_LARGE: &str = "payload_too_large";
    pub const PROTOCOL_MISMATCH: &str = "protocol_mismatch";
    pub const RATE_LIMITED: &str = "rate_limited";
    pub const INTERNAL: &str = "internal";
}

/// Kinds of documents the sync protocol carries. Declaration order is also the
/// order clients apply dependencies in (project, label, issue, comment,
/// activity).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityType {
    Project,
    Label,
    Issue,
    Comment,
    Activity,
}

impl EntityType {
    pub const ALL: [EntityType; 5] = [
        EntityType::Project,
        EntityType::Label,
        EntityType::Issue,
        EntityType::Comment,
        EntityType::Activity,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            EntityType::Project => "project",
            EntityType::Label => "label",
            EntityType::Issue => "issue",
            EntityType::Comment => "comment",
            EntityType::Activity => "activity",
        }
    }
}

impl fmt::Display for EntityType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeOp {
    Upsert,
    Delete,
}

impl ChangeOp {
    pub fn as_str(self) -> &'static str {
        match self {
            ChangeOp::Upsert => "upsert",
            ChangeOp::Delete => "delete",
        }
    }
}

/// One entity mutation.
///
/// Push requests carry `op_id` through `field_hlcs`; the server fills `seq`,
/// `device_id`, and `received_at` when the change is stored and pulled.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<Uuid>,
    pub op_id: Uuid,
    pub entity_type: EntityType,
    pub entity_id: String,
    pub op: ChangeOp,
    pub hlc: Hlc,
    pub payload: Option<Value>,
    #[serde(default)]
    pub field_hlcs: BTreeMap<String, Hlc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushRequest {
    pub protocol: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_cursor: Option<u64>,
    pub changes: Vec<Change>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PushResponse {
    pub cursor: u64,
    pub accepted: Vec<Uuid>,
    #[serde(default)]
    pub rejected: Vec<RejectedChange>,
    #[serde(default)]
    pub number_reassignments: Vec<NumberReassignment>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RejectedChange {
    pub op_id: Uuid,
    /// `stale`, `deleted`, or `invalid`.
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<EntityResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NumberReassignment {
    pub entity_id: String,
    pub old: u64,
    pub new: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PullResponse {
    pub changes: Vec<Change>,
    pub next_cursor: u64,
    pub latest_cursor: u64,
    pub has_more: bool,
    #[serde(default)]
    pub pruned_through: u64,
}

/// One NDJSON line of a snapshot stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SnapshotLine {
    Entity {
        entity_type: EntityType,
        entity_id: String,
        deleted: bool,
        payload: Value,
        field_hlcs: BTreeMap<String, Hlc>,
        updated_hlc: Hlc,
    },
    End {
        cursor: u64,
        next_number: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InfoResponse {
    pub workspace: WorkspaceInfo,
    pub device: DeviceInfo,
    pub protocol: u32,
    pub server_time: String,
    pub cursor: CursorInfo,
    pub counts: CountsInfo,
    pub limits: LimitsInfo,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    pub id: String,
    pub name: String,
    pub initialized: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: Uuid,
    pub name: String,
    pub key_prefix: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CursorInfo {
    pub latest: u64,
    pub pruned_through: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CountsInfo {
    pub entities: u64,
    pub changes: u64,
    pub devices: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LimitsInfo {
    pub push_changes: u64,
    pub pull_changes: u64,
    pub push_bytes: u64,
    pub pull_bytes: u64,
}

/// Current server-side state of one entity, used in `push` rejections and
/// single-entity lookups.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntityResponse {
    pub entity_type: EntityType,
    pub entity_id: String,
    pub deleted: bool,
    pub payload: Value,
    pub field_hlcs: BTreeMap<String, Hlc>,
    pub updated_hlc: Hlc,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReserveRequest {
    pub reservation_id: Uuid,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReserveResponse {
    pub reservation_id: Uuid,
    pub start: u64,
    pub end: u64,
    pub next: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AckRequest {
    pub cursor: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AckResponse {
    pub pruned_through: u64,
    pub latest: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiErrorBody {
    pub error: ApiErrorDetail,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApiErrorDetail {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(byte: u8) -> Uuid {
        let mut bytes = [0u8; 16];
        bytes[15] = byte;
        Uuid::from_bytes(bytes)
    }

    fn op_id(number: u128) -> Uuid {
        Uuid::from_u128(number)
    }

    fn hlc(physical: u64, counter: u32) -> Hlc {
        Hlc::new(physical, counter, node(1))
    }

    fn field_hlcs() -> BTreeMap<String, Hlc> {
        BTreeMap::from([
            ("status".to_owned(), hlc(2, 0)),
            ("title".to_owned(), hlc(1, 0)),
        ])
    }

    fn payload() -> Value {
        serde_json::json!({
            "id": "01932f7c-0000-7000-8000-000000000001",
            "number": 42,
            "title": "Fix flicker",
            "description": "",
            "status": "in_progress",
            "priority": "high",
            "due_date": null,
            "position": 1024.0,
            "parent_id": null,
            "project_id": "default-00000000-0000-0000-0000-000000000001",
            "archived_at": null,
            "label_ids": ["01932f80-0000-7000-8000-000000000002"],
            "created_at": "2026-12-10T09:00:00Z"
        })
    }

    fn change() -> Change {
        Change {
            seq: Some(58),
            device_id: Some(node(3)),
            op_id: op_id(1),
            entity_type: EntityType::Issue,
            entity_id: "01932f7c-0000-7000-8000-000000000001".to_owned(),
            op: ChangeOp::Upsert,
            hlc: hlc(2, 1),
            payload: Some(payload()),
            field_hlcs: field_hlcs(),
            received_at: Some("2026-12-10T12:00:01Z".to_owned()),
        }
    }

    fn assert_roundtrip<T>(value: &T)
    where
        T: Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_string(value).expect("serialize");
        let parsed: T = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(&parsed, value);
    }

    #[test]
    fn protocol_version_is_frozen_at_one() {
        assert_eq!(PROTOCOL_VERSION, 1);
    }

    #[test]
    fn entity_types_use_snake_case_on_the_wire() {
        for (entity_type, wire) in [
            (EntityType::Project, "project"),
            (EntityType::Label, "label"),
            (EntityType::Issue, "issue"),
            (EntityType::Comment, "comment"),
            (EntityType::Activity, "activity"),
        ] {
            assert_eq!(serde_json::to_value(entity_type).unwrap(), wire);
            assert_eq!(entity_type.to_string(), wire);
            assert_eq!(entity_type.as_str(), wire);
            let parsed: EntityType =
                serde_json::from_value(Value::String(wire.to_owned())).unwrap();
            assert_eq!(parsed, entity_type);
        }
    }

    #[test]
    fn change_roundtrips_without_server_fields() {
        let mut incoming = change();
        incoming.seq = None;
        incoming.device_id = None;
        incoming.received_at = None;
        let json = serde_json::to_value(&incoming).unwrap();
        assert!(json.get("seq").is_none());
        assert!(json.get("device_id").is_none());
        assert!(json.get("received_at").is_none());
        assert_roundtrip(&incoming);
        assert_roundtrip(&change());
    }

    #[test]
    fn delete_changes_serialize_a_null_payload() {
        let mut deleted = change();
        deleted.op = ChangeOp::Delete;
        deleted.payload = None;
        deleted.field_hlcs.clear();
        let json = serde_json::to_value(&deleted).unwrap();
        assert!(json.get("payload").is_some_and(Value::is_null));
        assert_eq!(json["field_hlcs"], serde_json::json!({}));
        assert_roundtrip(&deleted);
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let mut json = serde_json::to_value(change()).unwrap();
        json.as_object_mut()
            .unwrap()
            .insert("future_flag".to_owned(), Value::Bool(true));
        let parsed: Change = serde_json::from_value(json).unwrap();
        assert_eq!(parsed, change());
        let reserialized = serde_json::to_value(&parsed).unwrap();
        assert!(reserialized.get("future_flag").is_none());
    }

    #[test]
    fn field_hlcs_are_a_sorted_map() {
        let json = serde_json::to_string(&change()).unwrap();
        let status = json.find("\"status\"").unwrap();
        let title = json.find("\"title\"").unwrap();
        assert!(status < title, "BTreeMap keys should serialize sorted");
    }

    #[test]
    fn push_types_roundtrip() {
        let request = PushRequest {
            protocol: PROTOCOL_VERSION,
            base_cursor: Some(57),
            changes: vec![change()],
        };
        assert_roundtrip(&request);
        let response = PushResponse {
            cursor: 58,
            accepted: vec![op_id(1)],
            rejected: vec![RejectedChange {
                op_id: op_id(2),
                code: error_code::STALE.to_owned(),
                current: Some(EntityResponse {
                    entity_type: EntityType::Issue,
                    entity_id: change().entity_id,
                    deleted: false,
                    payload: payload(),
                    field_hlcs: field_hlcs(),
                    updated_hlc: hlc(3, 0),
                }),
            }],
            number_reassignments: vec![NumberReassignment {
                entity_id: "01932f7c-0000-7000-8000-000000000001".to_owned(),
                old: 42,
                new: 143,
            }],
        };
        assert_roundtrip(&response);
    }

    #[test]
    fn pull_response_roundtrips() {
        assert_roundtrip(&PullResponse {
            changes: vec![change()],
            next_cursor: 58,
            latest_cursor: 60,
            has_more: true,
            pruned_through: 0,
        });
    }

    #[test]
    fn snapshot_lines_use_the_type_tag() {
        let entity = SnapshotLine::Entity {
            entity_type: EntityType::Issue,
            entity_id: change().entity_id,
            deleted: false,
            payload: payload(),
            field_hlcs: field_hlcs(),
            updated_hlc: hlc(3, 0),
        };
        let json = serde_json::to_value(&entity).unwrap();
        assert_eq!(json["type"], "entity");
        assert_eq!(json["entity_type"], "issue");
        assert_roundtrip(&entity);

        let end = SnapshotLine::End {
            cursor: 57,
            next_number: 143,
        };
        let json = serde_json::to_value(&end).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"type": "end", "cursor": 57, "next_number": 143})
        );
        assert_roundtrip(&end);
    }

    #[test]
    fn info_response_roundtrips() {
        assert_roundtrip(&InfoResponse {
            workspace: WorkspaceInfo {
                id: "01932f00-0000-7000-8000-000000000001".to_owned(),
                name: "Board".to_owned(),
                initialized: true,
            },
            device: DeviceInfo {
                id: node(2),
                name: "MacBook".to_owned(),
                key_prefix: "lstb_01932f7c".to_owned(),
            },
            protocol: PROTOCOL_VERSION,
            server_time: "2026-12-10T12:00:00Z".to_owned(),
            cursor: CursorInfo {
                latest: 57,
                pruned_through: 0,
            },
            counts: CountsInfo {
                entities: 120,
                changes: 57,
                devices: 3,
            },
            limits: LimitsInfo {
                push_changes: MAX_PUSH_CHANGES as u64,
                pull_changes: MAX_PULL_CHANGES as u64,
                push_bytes: MAX_PUSH_BYTES as u64,
                pull_bytes: MAX_PULL_BYTES as u64,
            },
        });
    }

    #[test]
    fn entity_response_roundtrips() {
        assert_roundtrip(&EntityResponse {
            entity_type: EntityType::Comment,
            entity_id: "comment-1".to_owned(),
            deleted: true,
            payload: serde_json::json!({}),
            field_hlcs: BTreeMap::new(),
            updated_hlc: hlc(4, 0),
        });
    }

    #[test]
    fn number_and_ack_roundtrip() {
        assert_roundtrip(&ReserveRequest {
            reservation_id: op_id(5),
            count: DEFAULT_NUMBER_RESERVATION,
        });
        assert_roundtrip(&ReserveResponse {
            reservation_id: op_id(5),
            start: 143,
            end: 242,
            next: 143,
        });
        assert_roundtrip(&AckRequest { cursor: 58 });
        assert_roundtrip(&AckResponse {
            pruned_through: 0,
            latest: 58,
        });
    }

    #[test]
    fn api_error_body_roundtrips() {
        assert_roundtrip(&ApiErrorBody {
            error: ApiErrorDetail {
                code: error_code::INVALID_DOCUMENT.to_owned(),
                message: "title is too long".to_owned(),
                request_id: Some("req-1".to_owned()),
                fields: BTreeMap::from([(
                    "title".to_owned(),
                    Value::String("too_long".to_owned()),
                )]),
            },
        });
    }
}
