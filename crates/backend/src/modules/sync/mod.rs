//! Client-side sync capture and local sync API (M4).
//!
//! Network transport, push, pull, and snapshot handling arrive in M5; this
//! module deliberately owns no HTTP client and performs no network I/O.

pub mod api;
pub mod capture;
pub mod config;
pub mod documents;
pub mod dto;
pub mod lease;
pub mod service;
pub mod triggers;
