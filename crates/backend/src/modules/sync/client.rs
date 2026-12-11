//! HTTP transport for the sync hub (docs/sync.md §5.3 and §7.4).
//!
//! One [`SyncClient`] carries one device key. Redirects are never followed so
//! a compromised hub cannot bounce credentials to another host. Timeouts follow
//! the sizes of the payload: 5 s to connect, 30 s for ordinary calls, and 5 min
//! for the streamed snapshot.

use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt, stream::BoxStream};
use lighthouse_task_board_sync_core::protocol::{
    AckRequest, AckResponse, ApiErrorBody, Change, DeviceInfo, EntityResponse, EntityType,
    InfoResponse, PROTOCOL_HEADER, PROTOCOL_VERSION, PullResponse, PushRequest, PushResponse,
    ReserveRequest, ReserveResponse, SnapshotLine, error_code,
};
use reqwest::{
    Client, Response, StatusCode,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE},
    redirect::Policy,
};
use serde::Deserialize;
use thiserror::Error;

use crate::modules::sync::config::DeviceKey;

/// Connection timeout from docs/sync.md §5.2/M5-01.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Timeout for ordinary JSON calls.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Timeout for the streamed snapshot download.
pub const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

const NDJSON_CONTENT_TYPE: &str = "application/x-ndjson";

/// Response body of `POST /api/sync/bootstrap` (docs/sync.md §7.4).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BootstrapResponse {
    /// Cursor covering every imported line.
    pub cursor: u64,
    /// Next issue number the server will hand out.
    pub next_number: u64,
    /// Number of imported entities.
    pub accepted: u64,
}

/// Envelope returned by `PATCH /api/sync/device`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct DeviceEnvelope {
    device: DeviceInfo,
}

/// Transport failure. Retryable variants leave the outbox untouched; fatal
/// variants stop the worker until the user changes the configuration.
#[derive(Debug, Error)]
pub enum SyncClientError {
    /// The request never produced a usable HTTP response.
    #[error("sync server request failed: {0}")]
    Network(#[from] reqwest::Error),

    /// The key is unknown or malformed.
    #[error("sync server rejected the device key")]
    Unauthorized,

    /// The key was revoked.
    #[error("sync server revoked this device")]
    DeviceRevoked,

    /// The server speaks another protocol version.
    #[error("sync server requires another protocol version")]
    ProtocolMismatch,

    /// The cursor predates the pruned history; take a snapshot.
    #[error("sync history was pruned; a snapshot is required")]
    ResetRequired {
        /// First cursor the server can still serve.
        pruned_through: u64,
        /// Latest cursor at rejection time.
        latest: u64,
    },

    /// Bootstrap was attempted against a workspace that already has data.
    #[error("the sync workspace already contains data")]
    WorkspaceInitialized,

    /// Too many failed authentication attempts.
    #[error("sync server rate limited the request")]
    RateLimited,

    /// Any other non-success status.
    #[error("sync server returned {status} ({code}): {message}")]
    Server {
        /// HTTP status code.
        status: u16,
        /// Machine-readable code from the error body.
        code: String,
        /// Human-readable message.
        message: String,
    },

    /// A success response could not be decoded.
    #[error("sync server returned an invalid response: {0}")]
    Decode(#[from] serde_json::Error),

    /// A local snapshot/bootstrap stream failed.
    #[error("sync stream file error: {0}")]
    Io(#[from] std::io::Error),
}

impl SyncClientError {
    /// Whether the worker should keep the outbox and back off.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Network(_) | Self::RateLimited => true,
            Self::Server { status, .. } => *status >= 500,
            _ => false,
        }
    }

    /// Whether the error requires the user to change configuration or restore.
    pub fn is_fatal(&self) -> bool {
        matches!(
            self,
            Self::Unauthorized
                | Self::DeviceRevoked
                | Self::ProtocolMismatch
                | Self::ResetRequired { .. }
                | Self::WorkspaceInitialized
        )
    }
}

/// HTTP client for one hub and one device key.
pub struct SyncClient {
    base_url: String,
    key: String,
    http: Client,
}

impl SyncClient {
    /// Builds a client for a normalized server URL and a device key.
    pub fn new(server_url: &str, key: &DeviceKey) -> Result<Self, SyncClientError> {
        let http = Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(Policy::none())
            .user_agent(concat!("lighthouse-task-board/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            base_url: server_url.trim_end_matches('/').to_owned(),
            key: key.expose().to_owned(),
            http,
        })
    }

    /// Returns the normalized base URL (mostly for diagnostics).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// `GET /api/sync/info`.
    pub async fn info(&self) -> Result<InfoResponse, SyncClientError> {
        let response = self
            .send(self.http.get(self.url("/api/sync/info")), REQUEST_TIMEOUT)
            .await?;
        decode(response).await
    }

    /// `POST /api/sync/push`.
    pub async fn push(&self, request: &PushRequest) -> Result<PushResponse, SyncClientError> {
        let response = self
            .send(
                self.http.post(self.url("/api/sync/push")).json(request),
                REQUEST_TIMEOUT,
            )
            .await?;
        decode(response).await
    }

    /// `GET /api/sync/pull`.
    pub async fn pull(&self, since: u64, limit: u32) -> Result<PullResponse, SyncClientError> {
        let response = self
            .send(
                self.http
                    .get(self.url("/api/sync/pull"))
                    .query(&[("since", since.to_string()), ("limit", limit.to_string())]),
                REQUEST_TIMEOUT,
            )
            .await?;
        decode(response).await
    }

    /// `POST /api/sync/ack`.
    pub async fn ack(&self, cursor: u64) -> Result<AckResponse, SyncClientError> {
        let response = self
            .send(
                self.http
                    .post(self.url("/api/sync/ack"))
                    .json(&AckRequest { cursor }),
                REQUEST_TIMEOUT,
            )
            .await?;
        decode(response).await
    }

    /// `GET /api/sync/entity`; a missing entity is `None`.
    pub async fn entity(
        &self,
        entity_type: EntityType,
        entity_id: &str,
    ) -> Result<Option<EntityResponse>, SyncClientError> {
        let response = self
            .send(
                self.http.get(self.url("/api/sync/entity")).query(&[
                    ("entity_type", entity_type.as_str().to_owned()),
                    ("entity_id", entity_id.to_owned()),
                ]),
                REQUEST_TIMEOUT,
            )
            .await;

        match response {
            Ok(response) => decode(response).await.map(Some),
            Err(SyncClientError::Server { status: 404, .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `POST /api/sync/numbers/reserve`.
    pub async fn reserve(
        &self,
        reservation_id: uuid::Uuid,
        count: u32,
    ) -> Result<ReserveResponse, SyncClientError> {
        let response = self
            .send(
                self.http
                    .post(self.url("/api/sync/numbers/reserve"))
                    .json(&ReserveRequest {
                        reservation_id,
                        count,
                    }),
                REQUEST_TIMEOUT,
            )
            .await?;
        decode(response).await
    }

    /// `PATCH /api/sync/device`.
    pub async fn rename_device(&self, name: &str) -> Result<DeviceInfo, SyncClientError> {
        let response = self
            .send(
                self.http
                    .patch(self.url("/api/sync/device"))
                    .json(&serde_json::json!({ "name": name })),
                REQUEST_TIMEOUT,
            )
            .await?;
        let envelope: DeviceEnvelope = decode(response).await?;
        Ok(envelope.device)
    }

    /// Opens the long-lived `GET /api/sync/events` stream (docs/sync.md §7.4).
    ///
    /// The response has no overall timeout: the caller stops reading when the
    /// worker shuts down or the connection breaks, then reconnects.
    pub async fn events(&self) -> Result<EventReader, SyncClientError> {
        let response = self
            .http
            .get(self.url("/api/sync/events"))
            .header(AUTHORIZATION, format!("Bearer {}", self.key))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .header(ACCEPT, "text/event-stream")
            .send()
            .await?;
        let response = check_status(response).await?;
        Ok(EventReader {
            stream: response.bytes_stream().boxed(),
            buffer: Vec::new(),
            decoder: SseDecoder::default(),
            done: false,
        })
    }

    /// Streams the workspace snapshot as NDJSON lines (docs/sync.md §7.4).
    pub async fn snapshot(&self) -> Result<SnapshotReader, SyncClientError> {
        let response = self
            .send(
                self.http.get(self.url("/api/sync/snapshot")),
                SNAPSHOT_TIMEOUT,
            )
            .await?;
        Ok(SnapshotReader {
            stream: response.bytes_stream().boxed(),
            buffer: Vec::new(),
            done: false,
        })
    }

    /// Uploads an NDJSON bootstrap stream.
    pub async fn bootstrap<S>(&self, body: S) -> Result<BootstrapResponse, SyncClientError>
    where
        S: Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
    {
        let response = self
            .send(
                self.http
                    .post(self.url("/api/sync/bootstrap"))
                    .header(CONTENT_TYPE, NDJSON_CONTENT_TYPE)
                    .body(reqwest::Body::wrap_stream(body)),
                SNAPSHOT_TIMEOUT,
            )
            .await?;
        decode(response).await
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
        timeout: Duration,
    ) -> Result<Response, SyncClientError> {
        let response = request
            .header(AUTHORIZATION, format!("Bearer {}", self.key))
            .header(PROTOCOL_HEADER, PROTOCOL_VERSION.to_string())
            .header(ACCEPT, "application/json, application/x-ndjson")
            .timeout(timeout)
            .send()
            .await?;
        check_status(response).await
    }
}

impl std::fmt::Debug for SyncClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SyncClient")
            .field("base_url", &self.base_url)
            .field("key", &"[REDACTED]")
            .field(
                "user_agent",
                &concat!("lighthouse-task-board/", env!("CARGO_PKG_VERSION")),
            )
            .finish_non_exhaustive()
    }
}

/// Incremental NDJSON reader over the snapshot response.
pub struct SnapshotReader {
    stream: BoxStream<'static, Result<Bytes, reqwest::Error>>,
    buffer: Vec<u8>,
    done: bool,
}

impl SnapshotReader {
    /// Returns the next snapshot line, or `None` at the end of the stream.
    pub async fn next_line(&mut self) -> Result<Option<SnapshotLine>, SyncClientError> {
        loop {
            if let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=position).collect();
                let line = trim_ascii(&line[..line.len() - 1]);
                if line.is_empty() {
                    continue;
                }
                return serde_json::from_slice(line)
                    .map(Some)
                    .map_err(SyncClientError::Decode);
            }

            if self.done {
                if self.buffer.is_empty() {
                    return Ok(None);
                }
                let line = std::mem::take(&mut self.buffer);
                let line = trim_ascii(&line);
                if line.is_empty() {
                    return Ok(None);
                }
                return serde_json::from_slice(line)
                    .map(Some)
                    .map_err(SyncClientError::Decode);
            }

            match self.stream.next().await {
                Some(Ok(chunk)) => self.buffer.extend_from_slice(&chunk),
                Some(Err(error)) => return Err(SyncClientError::Network(error)),
                None => self.done = true,
            }
        }
    }
}

async fn decode<T: serde::de::DeserializeOwned>(response: Response) -> Result<T, SyncClientError> {
    let bytes = response.bytes().await?;
    serde_json::from_slice(&bytes).map_err(SyncClientError::Decode)
}

/// Incremental reader over the `text/event-stream` sync notification endpoint.
pub struct EventReader {
    stream: BoxStream<'static, Result<Bytes, reqwest::Error>>,
    buffer: Vec<u8>,
    decoder: SseDecoder,
    done: bool,
}

impl EventReader {
    /// Returns the next cursor advertised by the hub, or `None` at end of stream.
    pub async fn next_cursor(&mut self) -> Result<Option<u64>, SyncClientError> {
        loop {
            if let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=position).collect();
                if let Some(event) = self.decoder.push_line(&line[..line.len() - 1])
                    && let Some(cursor) = event_cursor(&event)
                {
                    return Ok(Some(cursor));
                }
                continue;
            }

            if self.done {
                if self.buffer.is_empty() {
                    return Ok(None);
                }
                let line = std::mem::take(&mut self.buffer);
                let event = self.decoder.push_line(&line);
                return Ok(event.as_ref().and_then(event_cursor));
            }

            match self.stream.next().await {
                Some(Ok(chunk)) => self.buffer.extend_from_slice(&chunk),
                Some(Err(error)) => return Err(SyncClientError::Network(error)),
                None => self.done = true,
            }
        }
    }
}

/// Parses one `sync.available` event payload into its cursor.
fn event_cursor(event: &SseEvent) -> Option<u64> {
    if !event.event.is_empty() && event.event != "sync.available" {
        return None;
    }
    #[derive(Deserialize)]
    struct Payload {
        cursor: u64,
    }
    serde_json::from_str::<Payload>(&event.data)
        .ok()
        .map(|payload| payload.cursor)
}

/// One complete server-sent event.
#[derive(Debug, Default, PartialEq, Eq)]
struct SseEvent {
    event: String,
    data: String,
}

/// Line-oriented SSE decoder. Only named events and `data` fields are needed.
#[derive(Debug, Default)]
struct SseDecoder {
    event: String,
    data: String,
    has_data: bool,
}

impl SseDecoder {
    /// Feeds one line without its trailing newline and returns a completed event
    /// when the blank separator arrives.
    fn push_line(&mut self, line: &[u8]) -> Option<SseEvent> {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            if !self.has_data {
                self.event.clear();
                return None;
            }
            let event = SseEvent {
                event: std::mem::take(&mut self.event),
                data: std::mem::take(&mut self.data),
            };
            self.has_data = false;
            return Some(event);
        }
        if line.starts_with(b":") {
            return None;
        }
        let (field, value) = match line.iter().position(|byte| *byte == b':') {
            Some(index) => {
                let value = &line[index + 1..];
                let value = value.strip_prefix(b" ").unwrap_or(value);
                (&line[..index], value)
            }
            None => (line, &b""[..]),
        };
        match field {
            b"event" => self.event = String::from_utf8_lossy(value).into_owned(),
            b"data" => {
                if self.has_data {
                    self.data.push('\n');
                }
                self.data.push_str(&String::from_utf8_lossy(value));
                self.has_data = true;
            }
            _ => {}
        }
        None
    }
}

async fn check_status(response: Response) -> Result<Response, SyncClientError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }

    let bytes = response.bytes().await.unwrap_or_default();
    let body: Option<ApiErrorBody> = serde_json::from_slice(&bytes).ok();
    let code = body
        .as_ref()
        .map(|body| body.error.code.clone())
        .unwrap_or_else(|| status.as_str().to_ascii_lowercase());
    let message = body
        .as_ref()
        .map(|body| body.error.message.clone())
        .unwrap_or_else(|| String::from_utf8_lossy(&bytes).into_owned());
    let fields = body.as_ref().map(|body| &body.error.fields);

    match status {
        StatusCode::UNAUTHORIZED if code == error_code::DEVICE_REVOKED => {
            Err(SyncClientError::DeviceRevoked)
        }
        StatusCode::UNAUTHORIZED => Err(SyncClientError::Unauthorized),
        StatusCode::UPGRADE_REQUIRED => Err(SyncClientError::ProtocolMismatch),
        StatusCode::CONFLICT if code == error_code::RESET_REQUIRED => {
            Err(SyncClientError::ResetRequired {
                pruned_through: field_u64(fields, "pruned_through"),
                latest: field_u64(fields, "latest"),
            })
        }
        StatusCode::CONFLICT if code == error_code::WORKSPACE_INITIALIZED => {
            Err(SyncClientError::WorkspaceInitialized)
        }
        StatusCode::TOO_MANY_REQUESTS => Err(SyncClientError::RateLimited),
        _ => Err(SyncClientError::Server {
            status: status.as_u16(),
            code,
            message,
        }),
    }
}

fn field_u64(
    fields: Option<&std::collections::BTreeMap<String, serde_json::Value>>,
    name: &str,
) -> u64 {
    fields
        .and_then(|fields| fields.get(name))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
}

fn trim_ascii(mut bytes: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = bytes
        && first.is_ascii_whitespace()
    {
        bytes = rest;
    }
    while let [rest @ .., last] = bytes
        && last.is_ascii_whitespace()
    {
        bytes = rest;
    }
    bytes
}

/// Convenience for tests and callers that already have complete changes.
pub fn push_request(base_cursor: u64, changes: Vec<Change>) -> PushRequest {
    PushRequest {
        protocol: PROTOCOL_VERSION,
        base_cursor: Some(base_cursor),
        changes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_and_fatal_classification() {
        assert!(SyncClientError::RateLimited.is_retryable());
        assert!(
            SyncClientError::Server {
                status: 503,
                code: "internal".to_owned(),
                message: String::new(),
            }
            .is_retryable()
        );
        assert!(
            !SyncClientError::Server {
                status: 409,
                code: "stale".to_owned(),
                message: String::new(),
            }
            .is_retryable()
        );
        assert!(SyncClientError::Unauthorized.is_fatal());
        assert!(SyncClientError::DeviceRevoked.is_fatal());
        assert!(
            SyncClientError::ResetRequired {
                pruned_through: 1,
                latest: 9,
            }
            .is_fatal()
        );
    }

    #[test]
    fn trims_ascii_whitespace() {
        assert_eq!(trim_ascii(b"  line \r\n"), b"line");
        assert_eq!(trim_ascii(b""), b"");
        assert_eq!(trim_ascii(b"x"), b"x");
    }

    #[test]
    fn sse_decoder_ignores_comments_and_parses_sync_available() {
        let mut decoder = SseDecoder::default();
        assert_eq!(decoder.push_line(b": keep-alive"), None);
        assert_eq!(decoder.push_line(b"event: sync.available"), None);
        assert_eq!(decoder.push_line(b"data: {\"cursor\": 42}"), None);
        let event = decoder
            .push_line(b"")
            .expect("blank line completes the event");
        assert_eq!(event.event, "sync.available");
        assert_eq!(event_cursor(&event), Some(42));
        assert_eq!(decoder.push_line(b""), None, "empty events are dropped");
    }

    #[test]
    fn sse_decoder_handles_crlf_and_multiline_data() {
        let mut decoder = SseDecoder::default();
        assert_eq!(decoder.push_line(b"event: sync.available\r"), None);
        assert_eq!(decoder.push_line(b"data: {\"cursor\":\r"), None);
        assert_eq!(decoder.push_line(b"data: 7}\r"), None);
        let event = decoder.push_line(b"\r").expect("event");
        assert_eq!(event_cursor(&event), Some(7));
    }

    #[test]
    fn sse_decoder_skips_unknown_events() {
        let mut decoder = SseDecoder::default();
        decoder.push_line(b"event: other");
        decoder.push_line(b"data: {\"cursor\": 1}");
        let event = decoder.push_line(b"").expect("event");
        assert_eq!(event_cursor(&event), None);
    }
}
