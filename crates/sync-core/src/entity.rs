//! Entity document schema and transport-level validation.
//!
//! Documents are the JSON contract from `docs/sync.md` §4. `validate_document`
//! enforces the required fields, types, lengths, and enums of the frozen
//! protocol. Unknown fields are kept in the document (and preserved by the
//! merge) but are not accepted in `field_hlcs`.

use std::collections::BTreeMap;

use serde_json::{Map, Value};
use thiserror::Error;

use crate::hlc::Hlc;
use crate::protocol::{Change, ChangeOp, EntityType};

pub const MAX_ENTITY_ID_CHARS: usize = 128;
pub const MAX_ISSUE_TITLE_CHARS: usize = 200;
pub const MAX_ISSUE_DESCRIPTION_CHARS: usize = 20_000;
pub const MAX_COMMENT_BODY_CHARS: usize = 20_000;
pub const MAX_PROJECT_NAME_CHARS: usize = 60;
pub const MAX_LABEL_NAME_CHARS: usize = 40;

pub const PROJECT_SYNC_FIELDS: &[&str] = &["id", "name", "color", "created_at"];
pub const LABEL_SYNC_FIELDS: &[&str] = &["id", "name", "color", "created_at"];
pub const ISSUE_SYNC_FIELDS: &[&str] = &[
    "id",
    "number",
    "title",
    "description",
    "status",
    "priority",
    "due_date",
    "position",
    "parent_id",
    "project_id",
    "archived_at",
    "label_ids",
    "created_at",
];
pub const COMMENT_SYNC_FIELDS: &[&str] = &[
    "id",
    "issue_id",
    "parent_id",
    "author_type",
    "author_name",
    "body",
    "metadata",
    "created_at",
];
pub const ACTIVITY_SYNC_FIELDS: &[&str] = &["id", "issue_id", "kind", "payload", "created_at"];

pub const PROJECT_REQUIRED_FIELDS: &[&str] = &["id", "name", "color", "created_at"];
pub const LABEL_REQUIRED_FIELDS: &[&str] = &["id", "name", "color", "created_at"];
pub const ISSUE_REQUIRED_FIELDS: &[&str] = &[
    "id",
    "number",
    "title",
    "description",
    "status",
    "priority",
    "position",
    "project_id",
    "label_ids",
    "created_at",
];
pub const COMMENT_REQUIRED_FIELDS: &[&str] =
    &["id", "issue_id", "author_type", "body", "created_at"];
pub const ACTIVITY_REQUIRED_FIELDS: &[&str] = &["id", "issue_id", "kind", "payload", "created_at"];

pub const ISSUE_STATUSES: &[&str] = &[
    "backlog",
    "todo",
    "in_progress",
    "in_review",
    "done",
    "blocked",
    "cancelled",
];
pub const ISSUE_PRIORITIES: &[&str] = &["urgent", "high", "medium", "low", "none"];
pub const COMMENT_AUTHOR_TYPES: &[&str] = &["user", "agent", "system"];

pub fn sync_fields(entity_type: EntityType) -> &'static [&'static str] {
    match entity_type {
        EntityType::Project => PROJECT_SYNC_FIELDS,
        EntityType::Label => LABEL_SYNC_FIELDS,
        EntityType::Issue => ISSUE_SYNC_FIELDS,
        EntityType::Comment => COMMENT_SYNC_FIELDS,
        EntityType::Activity => ACTIVITY_SYNC_FIELDS,
    }
}

pub fn required_fields(entity_type: EntityType) -> &'static [&'static str] {
    match entity_type {
        EntityType::Project => PROJECT_REQUIRED_FIELDS,
        EntityType::Label => LABEL_REQUIRED_FIELDS,
        EntityType::Issue => ISSUE_REQUIRED_FIELDS,
        EntityType::Comment => COMMENT_REQUIRED_FIELDS,
        EntityType::Activity => ACTIVITY_REQUIRED_FIELDS,
    }
}

/// Entity ids are opaque strings: UUIDs for ordinary rows, but also seeded
/// identifiers such as `default-<tenant>`. Only emptiness and length are
/// constrained.
pub fn validate_entity_id(entity_id: &str) -> Result<(), EntityError> {
    let len = entity_id.chars().count();
    if len == 0 || len > MAX_ENTITY_ID_CHARS {
        return Err(EntityError::InvalidEntityId {
            len,
            max: MAX_ENTITY_ID_CHARS,
        });
    }
    Ok(())
}

/// Validates the JSON document for one entity type.
///
/// Unknown fields are allowed and must be kept by callers.
pub fn validate_document(entity_type: EntityType, document: &Value) -> Result<(), EntityError> {
    let object = document.as_object().ok_or(EntityError::NotAnObject)?;
    for field in required_fields(entity_type) {
        if !object.contains_key(*field) {
            return Err(EntityError::MissingField { field });
        }
    }
    match entity_type {
        EntityType::Project => {
            check_id(object, "id")?;
            check_trimmed_text(object, "name", MAX_PROJECT_NAME_CHARS)?;
            check_color(object, "color")?;
            check_non_empty_text(object, "created_at")?;
        }
        EntityType::Label => {
            check_id(object, "id")?;
            check_trimmed_text(object, "name", MAX_LABEL_NAME_CHARS)?;
            check_color(object, "color")?;
            check_non_empty_text(object, "created_at")?;
        }
        EntityType::Issue => {
            check_id(object, "id")?;
            check_unsigned_integer(object, "number")?;
            check_trimmed_text(object, "title", MAX_ISSUE_TITLE_CHARS)?;
            check_text(object, "description", MAX_ISSUE_DESCRIPTION_CHARS)?;
            check_enum(object, "status", ISSUE_STATUSES)?;
            check_enum(object, "priority", ISSUE_PRIORITIES)?;
            check_optional_date(object, "due_date")?;
            check_position(object, "position")?;
            check_optional_id(object, "parent_id")?;
            check_id(object, "project_id")?;
            check_optional_string(object, "archived_at")?;
            check_label_ids(object, "label_ids")?;
            check_non_empty_text(object, "created_at")?;
        }
        EntityType::Comment => {
            check_id(object, "id")?;
            check_id(object, "issue_id")?;
            check_optional_id(object, "parent_id")?;
            check_enum(object, "author_type", COMMENT_AUTHOR_TYPES)?;
            check_optional_string(object, "author_name")?;
            check_trimmed_text(object, "body", MAX_COMMENT_BODY_CHARS)?;
            check_optional_string(object, "metadata")?;
            check_non_empty_text(object, "created_at")?;
        }
        EntityType::Activity => {
            check_id(object, "id")?;
            check_id(object, "issue_id")?;
            check_non_empty_text(object, "kind")?;
            check_string(object, "payload")?;
            check_non_empty_text(object, "created_at")?;
        }
    }
    Ok(())
}

/// Validates a change before it is merged: the entity id, the document (for
/// upserts), and the field HLC whitelist. Delete is only legal for project,
/// label, and comment.
pub fn validate_change(change: &Change) -> Result<(), EntityError> {
    validate_entity_id(&change.entity_id)?;
    match change.op {
        ChangeOp::Upsert => {
            let payload = change.payload.as_ref().ok_or(EntityError::MissingPayload)?;
            validate_document(change.entity_type, payload)?;
            if payload.get("id").and_then(Value::as_str) != Some(change.entity_id.as_str()) {
                return Err(EntityError::IdMismatch);
            }
            validate_field_hlcs(change.entity_type, &change.field_hlcs)?;
        }
        ChangeOp::Delete => {
            if !matches!(
                change.entity_type,
                EntityType::Project | EntityType::Label | EntityType::Comment
            ) {
                return Err(EntityError::DeleteNotAllowed);
            }
        }
    }
    Ok(())
}

/// Every key in `field_hlcs` must be a protocol field for the entity type.
/// HLC strings are parsed by the `Hlc` deserializer before this runs.
pub fn validate_field_hlcs(
    entity_type: EntityType,
    field_hlcs: &BTreeMap<String, Hlc>,
) -> Result<(), EntityError> {
    let fields = sync_fields(entity_type);
    for field in field_hlcs.keys() {
        if !fields.contains(&field.as_str()) {
            return Err(EntityError::UnknownField {
                field: field.clone(),
            });
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EntityError {
    #[error("entity document must be a JSON object")]
    NotAnObject,
    #[error("missing required field `{field}`")]
    MissingField { field: &'static str },
    #[error("invalid field `{field}`: {problem}")]
    InvalidField {
        field: &'static str,
        problem: FieldProblem,
    },
    #[error("field `{field}` is not part of the sync protocol")]
    UnknownField { field: String },
    #[error("entity id must be 1-{max} characters, got {len}")]
    InvalidEntityId { len: usize, max: usize },
    #[error("upsert change is missing its payload")]
    MissingPayload,
    #[error("payload id does not match entity_id")]
    IdMismatch,
    #[error("entity type does not support delete")]
    DeleteNotAllowed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FieldProblem {
    #[error("expected {expected}")]
    WrongType { expected: &'static str },
    #[error("must not be empty")]
    Empty,
    #[error("must be at most {max} characters")]
    TooLong { max: usize },
    #[error("must be a non-empty string of at most {max} characters")]
    InvalidId { max: usize },
    #[error("has an invalid format")]
    InvalidFormat,
    #[error("is not an allowed value")]
    InvalidValue,
    #[error("must not contain duplicate ids")]
    Duplicate,
}

fn invalid(field: &'static str, problem: FieldProblem) -> EntityError {
    EntityError::InvalidField { field, problem }
}

fn text<'a>(object: &'a Map<String, Value>, field: &'static str) -> Result<&'a str, EntityError> {
    match object.get(field) {
        None => Err(EntityError::MissingField { field }),
        Some(Value::String(value)) => Ok(value),
        Some(_) => Err(invalid(
            field,
            FieldProblem::WrongType { expected: "string" },
        )),
    }
}

fn check_id(object: &Map<String, Value>, field: &'static str) -> Result<(), EntityError> {
    let value = text(object, field)?;
    let len = value.chars().count();
    if len == 0 || len > MAX_ENTITY_ID_CHARS {
        return Err(invalid(
            field,
            FieldProblem::InvalidId {
                max: MAX_ENTITY_ID_CHARS,
            },
        ));
    }
    Ok(())
}

fn check_optional_id(object: &Map<String, Value>, field: &'static str) -> Result<(), EntityError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(value)) => {
            let len = value.chars().count();
            if len == 0 || len > MAX_ENTITY_ID_CHARS {
                Err(invalid(
                    field,
                    FieldProblem::InvalidId {
                        max: MAX_ENTITY_ID_CHARS,
                    },
                ))
            } else {
                Ok(())
            }
        }
        Some(_) => Err(invalid(
            field,
            FieldProblem::WrongType {
                expected: "string or null",
            },
        )),
    }
}

fn check_string(object: &Map<String, Value>, field: &'static str) -> Result<(), EntityError> {
    text(object, field).map(|_| ())
}

fn check_optional_string(
    object: &Map<String, Value>,
    field: &'static str,
) -> Result<(), EntityError> {
    match object.get(field) {
        None | Some(Value::Null) | Some(Value::String(_)) => Ok(()),
        Some(_) => Err(invalid(
            field,
            FieldProblem::WrongType {
                expected: "string or null",
            },
        )),
    }
}

fn check_non_empty_text(
    object: &Map<String, Value>,
    field: &'static str,
) -> Result<(), EntityError> {
    let value = text(object, field)?;
    if value.trim().is_empty() {
        return Err(invalid(field, FieldProblem::Empty));
    }
    Ok(())
}

/// For fields the local backend limits by trimmed character count (title,
/// names, comment body).
fn check_trimmed_text(
    object: &Map<String, Value>,
    field: &'static str,
    max_chars: usize,
) -> Result<(), EntityError> {
    let value = text(object, field)?;
    let len = value.trim().chars().count();
    if len == 0 {
        return Err(invalid(field, FieldProblem::Empty));
    }
    if len > max_chars {
        return Err(invalid(field, FieldProblem::TooLong { max: max_chars }));
    }
    Ok(())
}

/// For fields limited by their raw character count (issue description).
fn check_text(
    object: &Map<String, Value>,
    field: &'static str,
    max_chars: usize,
) -> Result<(), EntityError> {
    let value = text(object, field)?;
    if value.chars().count() > max_chars {
        return Err(invalid(field, FieldProblem::TooLong { max: max_chars }));
    }
    Ok(())
}

fn check_color(object: &Map<String, Value>, field: &'static str) -> Result<(), EntityError> {
    let value = text(object, field)?;
    let bytes = value.as_bytes();
    let valid =
        bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit);
    if valid {
        Ok(())
    } else {
        Err(invalid(field, FieldProblem::InvalidFormat))
    }
}

fn check_enum(
    object: &Map<String, Value>,
    field: &'static str,
    allowed: &[&str],
) -> Result<(), EntityError> {
    let value = text(object, field)?;
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(invalid(field, FieldProblem::InvalidValue))
    }
}

fn check_unsigned_integer(
    object: &Map<String, Value>,
    field: &'static str,
) -> Result<(), EntityError> {
    match object.get(field) {
        None => Err(EntityError::MissingField { field }),
        Some(Value::Number(number)) if number.as_u64().is_some() => Ok(()),
        Some(Value::Number(_)) => Err(invalid(field, FieldProblem::InvalidFormat)),
        Some(_) => Err(invalid(
            field,
            FieldProblem::WrongType {
                expected: "integer",
            },
        )),
    }
}

fn check_position(object: &Map<String, Value>, field: &'static str) -> Result<(), EntityError> {
    match object.get(field) {
        None => Err(EntityError::MissingField { field }),
        Some(Value::Number(number)) if number.as_f64().is_some_and(f64::is_finite) => Ok(()),
        Some(Value::Number(_)) => Err(invalid(field, FieldProblem::InvalidFormat)),
        Some(_) => Err(invalid(
            field,
            FieldProblem::WrongType { expected: "number" },
        )),
    }
}

fn check_optional_date(
    object: &Map<String, Value>,
    field: &'static str,
) -> Result<(), EntityError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(value)) if is_date(value) => Ok(()),
        Some(Value::String(_)) => Err(invalid(field, FieldProblem::InvalidFormat)),
        Some(_) => Err(invalid(
            field,
            FieldProblem::WrongType {
                expected: "string or null",
            },
        )),
    }
}

fn is_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 4 | 7) || byte.is_ascii_digit())
        && bytes[4] == b'-'
        && bytes[7] == b'-'
}

fn check_label_ids(object: &Map<String, Value>, field: &'static str) -> Result<(), EntityError> {
    let Some(value) = object.get(field) else {
        return Err(EntityError::MissingField { field });
    };
    let Value::Array(items) = value else {
        return Err(invalid(
            field,
            FieldProblem::WrongType {
                expected: "array of strings",
            },
        ));
    };
    let mut seen = std::collections::HashSet::with_capacity(items.len());
    for item in items {
        let Some(id) = item.as_str() else {
            return Err(invalid(
                field,
                FieldProblem::WrongType {
                    expected: "array of strings",
                },
            ));
        };
        let len = id.chars().count();
        if len == 0 || len > MAX_ENTITY_ID_CHARS {
            return Err(invalid(
                field,
                FieldProblem::InvalidId {
                    max: MAX_ENTITY_ID_CHARS,
                },
            ));
        }
        if !seen.insert(id) {
            return Err(invalid(field, FieldProblem::Duplicate));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue() -> Value {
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

    fn project() -> Value {
        serde_json::json!({
            "id": "default-00000000-0000-0000-0000-000000000001",
            "name": "Default",
            "color": "#64748b",
            "created_at": "2026-12-09T00:00:00Z"
        })
    }

    fn label() -> Value {
        serde_json::json!({
            "id": "01932f80-0000-7000-8000-000000000002",
            "name": "bug",
            "color": "#EF4444",
            "created_at": "2026-12-09T00:00:00Z"
        })
    }

    fn comment() -> Value {
        serde_json::json!({
            "id": "01932f90-0000-7000-8000-000000000003",
            "issue_id": "01932f7c-0000-7000-8000-000000000001",
            "parent_id": null,
            "author_type": "user",
            "author_name": null,
            "body": "Looks good",
            "metadata": null,
            "created_at": "2026-12-09T00:00:00Z"
        })
    }

    fn activity() -> Value {
        serde_json::json!({
            "id": "01932fa0-0000-7000-8000-000000000004",
            "issue_id": "01932f7c-0000-7000-8000-000000000001",
            "kind": "created",
            "payload": "{}",
            "created_at": "2026-12-09T00:00:00Z"
        })
    }

    fn assert_invalid(
        entity_type: EntityType,
        document: Value,
        field: &'static str,
        problem: FieldProblem,
    ) {
        assert_eq!(
            validate_document(entity_type, &document),
            Err(EntityError::InvalidField { field, problem })
        );
    }

    #[test]
    fn accepts_valid_documents() {
        assert_eq!(validate_document(EntityType::Project, &project()), Ok(()));
        assert_eq!(validate_document(EntityType::Label, &label()), Ok(()));
        assert_eq!(validate_document(EntityType::Issue, &issue()), Ok(()));
        assert_eq!(validate_document(EntityType::Comment, &comment()), Ok(()));
        assert_eq!(validate_document(EntityType::Activity, &activity()), Ok(()));
    }

    #[test]
    fn rejects_duplicate_label_ids() {
        let mut document = issue();
        document["label_ids"] = serde_json::json!([
            "01932f80-0000-7000-8000-000000000002",
            "01932f80-0000-7000-8000-000000000002"
        ]);
        assert_invalid(
            EntityType::Issue,
            document,
            "label_ids",
            FieldProblem::Duplicate,
        );
    }

    #[test]
    fn accepts_non_uuid_ids_and_unknown_fields() {
        let mut document = project();
        document["future_field"] = serde_json::json!({"nested": true});
        assert_eq!(validate_document(EntityType::Project, &document), Ok(()));
        assert_eq!(
            validate_entity_id("default-00000000-0000-0000-0000-000000000001"),
            Ok(())
        );
    }

    #[test]
    fn rejects_empty_and_overlong_entity_ids() {
        assert_eq!(
            validate_entity_id(""),
            Err(EntityError::InvalidEntityId {
                len: 0,
                max: MAX_ENTITY_ID_CHARS
            })
        );
        let long = "x".repeat(MAX_ENTITY_ID_CHARS + 1);
        assert_eq!(
            validate_entity_id(&long),
            Err(EntityError::InvalidEntityId {
                len: MAX_ENTITY_ID_CHARS + 1,
                max: MAX_ENTITY_ID_CHARS
            })
        );
    }

    #[test]
    fn rejects_missing_required_fields() {
        for (entity_type, mut document, field) in [
            (EntityType::Project, project(), "name"),
            (EntityType::Label, label(), "color"),
            (EntityType::Issue, issue(), "title"),
            (EntityType::Comment, comment(), "body"),
            (EntityType::Activity, activity(), "payload"),
        ] {
            document.as_object_mut().unwrap().remove(field);
            assert_eq!(
                validate_document(entity_type, &document),
                Err(EntityError::MissingField { field })
            );
        }
    }

    #[test]
    fn rejects_non_object_documents() {
        assert_eq!(
            validate_document(EntityType::Issue, &Value::Null),
            Err(EntityError::NotAnObject)
        );
        assert_eq!(
            validate_document(EntityType::Issue, &serde_json::json!([])),
            Err(EntityError::NotAnObject)
        );
    }

    #[test]
    fn enforces_issue_length_limits() {
        let mut document = issue();
        document["title"] = Value::String("a".repeat(MAX_ISSUE_TITLE_CHARS));
        assert_eq!(validate_document(EntityType::Issue, &document), Ok(()));
        document["title"] = Value::String("a".repeat(MAX_ISSUE_TITLE_CHARS + 1));
        assert_invalid(
            EntityType::Issue,
            document.clone(),
            "title",
            FieldProblem::TooLong {
                max: MAX_ISSUE_TITLE_CHARS,
            },
        );
        document["title"] = Value::String("   ".to_owned());
        assert_invalid(EntityType::Issue, document, "title", FieldProblem::Empty);

        let mut document = issue();
        document["description"] = Value::String("d".repeat(MAX_ISSUE_DESCRIPTION_CHARS));
        assert_eq!(validate_document(EntityType::Issue, &document), Ok(()));
        document["description"] = Value::String("d".repeat(MAX_ISSUE_DESCRIPTION_CHARS + 1));
        assert_invalid(
            EntityType::Issue,
            document,
            "description",
            FieldProblem::TooLong {
                max: MAX_ISSUE_DESCRIPTION_CHARS,
            },
        );
    }

    #[test]
    fn enforces_comment_and_name_limits() {
        let mut document = comment();
        document["body"] = Value::String("b".repeat(MAX_COMMENT_BODY_CHARS + 1));
        assert_invalid(
            EntityType::Comment,
            document,
            "body",
            FieldProblem::TooLong {
                max: MAX_COMMENT_BODY_CHARS,
            },
        );

        let mut document = project();
        document["name"] = Value::String("p".repeat(MAX_PROJECT_NAME_CHARS + 1));
        assert_invalid(
            EntityType::Project,
            document,
            "name",
            FieldProblem::TooLong {
                max: MAX_PROJECT_NAME_CHARS,
            },
        );

        let mut document = label();
        document["name"] = Value::String("l".repeat(MAX_LABEL_NAME_CHARS + 1));
        assert_invalid(
            EntityType::Label,
            document,
            "name",
            FieldProblem::TooLong {
                max: MAX_LABEL_NAME_CHARS,
            },
        );
    }

    #[test]
    fn rejects_bad_enums_and_formats() {
        let mut document = issue();
        document["status"] = Value::String("doing".to_owned());
        assert_invalid(
            EntityType::Issue,
            document,
            "status",
            FieldProblem::InvalidValue,
        );

        let mut document = issue();
        document["priority"] = Value::String("critical".to_owned());
        assert_invalid(
            EntityType::Issue,
            document,
            "priority",
            FieldProblem::InvalidValue,
        );

        let mut document = issue();
        document["due_date"] = Value::String("2026/12/20".to_owned());
        assert_invalid(
            EntityType::Issue,
            document,
            "due_date",
            FieldProblem::InvalidFormat,
        );

        let mut document = issue();
        document["position"] = Value::String("first".to_owned());
        assert_invalid(
            EntityType::Issue,
            document,
            "position",
            FieldProblem::WrongType { expected: "number" },
        );

        let mut document = label();
        document["color"] = Value::String("#12345".to_owned());
        assert_invalid(
            EntityType::Label,
            document,
            "color",
            FieldProblem::InvalidFormat,
        );

        let mut document = comment();
        document["author_type"] = Value::String("bot".to_owned());
        assert_invalid(
            EntityType::Comment,
            document,
            "author_type",
            FieldProblem::InvalidValue,
        );

        let mut document = activity();
        document["payload"] = serde_json::json!({"kind": "created"});
        assert_invalid(
            EntityType::Activity,
            document,
            "payload",
            FieldProblem::WrongType { expected: "string" },
        );
    }

    #[test]
    fn rejects_bad_references_and_label_lists() {
        let mut document = issue();
        document["project_id"] = Value::String(String::new());
        assert_invalid(
            EntityType::Issue,
            document,
            "project_id",
            FieldProblem::InvalidId {
                max: MAX_ENTITY_ID_CHARS,
            },
        );

        let mut document = issue();
        document["parent_id"] = Value::String("x".repeat(MAX_ENTITY_ID_CHARS + 1));
        assert_invalid(
            EntityType::Issue,
            document,
            "parent_id",
            FieldProblem::InvalidId {
                max: MAX_ENTITY_ID_CHARS,
            },
        );

        let mut document = issue();
        document["label_ids"] = serde_json::json!(["ok", 7]);
        assert_invalid(
            EntityType::Issue,
            document,
            "label_ids",
            FieldProblem::WrongType {
                expected: "array of strings",
            },
        );

        let mut document = issue();
        document["number"] = Value::String("42".to_owned());
        assert_invalid(
            EntityType::Issue,
            document,
            "number",
            FieldProblem::WrongType {
                expected: "integer",
            },
        );
    }

    #[test]
    fn field_hlcs_must_use_protocol_fields() {
        let hlc = Hlc::new(1, 0, uuid::Uuid::nil());
        let known = BTreeMap::from([("title".to_owned(), hlc)]);
        assert_eq!(validate_field_hlcs(EntityType::Issue, &known), Ok(()));
        let unknown = BTreeMap::from([("secret".to_owned(), hlc)]);
        assert_eq!(
            validate_field_hlcs(EntityType::Issue, &unknown),
            Err(EntityError::UnknownField {
                field: "secret".to_owned()
            })
        );
    }

    fn change(entity_type: EntityType, op: ChangeOp, payload: Option<Value>) -> Change {
        let entity_id = payload
            .as_ref()
            .and_then(|value| value.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("01932f7c-0000-7000-8000-000000000001")
            .to_owned();
        Change {
            seq: None,
            device_id: None,
            op_id: uuid::Uuid::nil(),
            entity_type,
            entity_id,
            op,
            hlc: Hlc::new(1, 0, uuid::Uuid::nil()),
            payload,
            field_hlcs: BTreeMap::new(),
            received_at: None,
        }
    }

    #[test]
    fn validate_change_checks_document_id_and_delete_rules() {
        let mut new_issue = change(EntityType::Issue, ChangeOp::Upsert, Some(issue()));
        new_issue.field_hlcs =
            BTreeMap::from([("title".to_owned(), Hlc::new(1, 0, uuid::Uuid::nil()))]);
        assert_eq!(validate_change(&new_issue), Ok(()));

        let mut mismatched = new_issue.clone();
        mismatched.entity_id = "01932f7c-0000-7000-8000-000000000099".to_owned();
        assert_eq!(validate_change(&mismatched), Err(EntityError::IdMismatch));

        let missing_payload = change(EntityType::Issue, ChangeOp::Upsert, None);
        assert_eq!(
            validate_change(&missing_payload),
            Err(EntityError::MissingPayload)
        );

        let delete_project = change(EntityType::Project, ChangeOp::Delete, None);
        assert_eq!(validate_change(&delete_project), Ok(()));

        for entity_type in [EntityType::Issue, EntityType::Activity] {
            let delete = change(entity_type, ChangeOp::Delete, None);
            assert_eq!(validate_change(&delete), Err(EntityError::DeleteNotAllowed));
        }
    }
}
