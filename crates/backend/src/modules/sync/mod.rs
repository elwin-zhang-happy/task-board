//! Client-side synchronization: capture, transport, push, pull, and local API.
//!
//! The module owns a single-writer lease, talks to the hub only through
//! [`client::SyncClient`], and never performs network I/O while holding the
//! application write lock.

pub mod api;
pub mod apply;
pub mod bootstrap;
pub mod capture;
pub mod client;
pub mod config;
pub mod documents;
pub mod dto;
pub mod lease;
pub mod numbers;
pub mod push;
pub mod restore;
pub mod service;
pub mod triggers;
