//! Run queue: trigger, history, cancellation, and scheduling.

pub mod api;
pub mod claude;
pub mod dto;
pub mod event_repo;
pub mod event_store;
pub mod events;
pub mod executor;
pub mod redact;
pub mod repo;
pub mod service;
pub mod stream;
pub mod worktree;

pub use claude::ClaudeRuntime;
pub use event_store::RunEventStore;
pub use events::{NullEventSink, RunEvent, RunEventSink};
pub use service::RunService;
pub use stream::{EventBus, spawn_external_watch};
pub use worktree::{CleanupPolicy, WorktreeManager};
