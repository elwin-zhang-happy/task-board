//! Shared protocol, HLC, entity schema, and merge rules for multi-device sync.
//!
//! The crate is intentionally free of HTTP, SQL, and Tauri dependencies so the
//! desktop backend and the standalone sync hub can share the same semantics.

pub mod entity;
pub mod hlc;
pub mod merge;
pub mod protocol;
