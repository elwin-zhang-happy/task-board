//! SQLite persistence for devices, entities, changes, metadata, and numbers.

pub mod changes;
pub mod devices;
pub mod entities;
pub mod meta;
pub mod numbers;

use lighthouse_task_board_sync_core::protocol::{ChangeOp, EntityType};

pub(crate) fn now_rfc3339() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

pub(crate) fn entity_type_from_str(value: &str) -> Option<EntityType> {
    match value {
        "project" => Some(EntityType::Project),
        "label" => Some(EntityType::Label),
        "issue" => Some(EntityType::Issue),
        "comment" => Some(EntityType::Comment),
        "activity" => Some(EntityType::Activity),
        _ => None,
    }
}

pub(crate) fn change_op_from_str(value: &str) -> Option<ChangeOp> {
    match value {
        "upsert" => Some(ChangeOp::Upsert),
        "delete" => Some(ChangeOp::Delete),
        _ => None,
    }
}

pub(crate) fn decode_error(error: impl std::error::Error + Send + Sync + 'static) -> sqlx::Error {
    sqlx::Error::Decode(Box::new(error))
}
