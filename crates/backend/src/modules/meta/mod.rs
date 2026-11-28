//! System metadata such as the seven fixed issue statuses.

pub mod api;
pub mod repo;

/// Fixed priority values exposed by `/api/meta`, highest first.
pub const PRIORITIES: [&str; 5] = ["urgent", "high", "medium", "low", "none"];
