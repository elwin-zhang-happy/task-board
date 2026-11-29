//! Event sink seam between the CLI runtime and whatever persists or streams
//! run output.
//!
//! V1.1-03 only emits events; V1.1-04 replaces [`NullEventSink`] with a
//! batched `run_event` writer and broadcasts them over SSE. The sink must not
//! fail a run, so emission returns nothing and implementations are expected to
//! log their own errors.

use serde_json::Value;

use crate::platform::tenant::TenantId;

/// One parsed runtime event, already redacted.
#[derive(Clone, Debug)]
pub struct RunEvent {
    /// Event kind (`init`, `assistant`, `tool_result`, `delta`, `result`,
    /// `stderr`, or the CLI's own unknown type).
    pub kind: String,
    /// Redacted JSON payload.
    pub payload: Value,
}

/// Receives runtime events as they are produced.
pub trait RunEventSink: Send + Sync + 'static {
    /// Records one event. Implementations must not block the runtime.
    fn emit(&self, tenant: TenantId, run_id: &str, event: RunEvent);
}

/// Sink used until V1.1-04 adds persistence and broadcasting.
#[derive(Debug, Default)]
pub struct NullEventSink;

impl RunEventSink for NullEventSink {
    fn emit(&self, tenant: TenantId, run_id: &str, event: RunEvent) {
        tracing::trace!(%tenant, run_id, kind = %event.kind, "run event");
    }
}
