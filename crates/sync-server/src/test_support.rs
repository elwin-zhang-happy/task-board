//! Test harness for the sync hub.
//!
//! `TestHub` starts the real router on `127.0.0.1:0` so M3/M5 clients can use
//! a real socket, and exposes the SQLite pool plus the keys created for tests.
//! Its tiny HTTP/1.1 client avoids pulling a full client stack into dev-deps.

use std::{collections::HashMap, net::SocketAddr, path::Path};

use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    task::JoinHandle,
};
use uuid::Uuid;

use crate::{
    config::Config,
    db::{self, DatabasePool},
    request_id::REQUEST_ID_HEADER,
    router,
    state::AppState,
    store::devices,
};

/// Opens a migrated, empty database in a temporary directory.
///
/// The temporary directory must stay alive for the duration of the pool.
pub async fn test_pool() -> (TempDir, DatabasePool) {
    let temp_dir = TempDir::new().expect("temporary directory");
    let pool = db::initialize_data_dir(temp_dir.path())
        .await
        .expect("test database should initialize");
    (temp_dir, pool)
}

/// A device created by [`TestHub`], including its one-time key.
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceKey {
    pub id: Uuid,
    pub name: String,
    pub key: String,
}

impl std::fmt::Debug for DeviceKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DeviceKey")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("key", &"[REDACTED]")
            .finish()
    }
}

/// A running server, its data directory, and two pre-created devices.
pub struct TestHub {
    pub base_url: String,
    pub keys: Vec<DeviceKey>,
    pub pool: DatabasePool,
    pub config: Config,
    temp_dir: TempDir,
    address: SocketAddr,
    handle: axum_server::Handle,
    task: Option<JoinHandle<()>>,
}

impl TestHub {
    /// Starts a hub with devices `test-device-a` and `test-device-b`.
    pub async fn start() -> Self {
        let temp_dir = TempDir::new().expect("temporary directory");
        let pool = db::initialize_data_dir(temp_dir.path())
            .await
            .expect("test database should initialize");

        let mut config = Config::new(temp_dir.path()).expect("config");
        config.bind = "127.0.0.1:0".parse().expect("loopback address");
        config.allow_insecure_http = true;

        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind test listener");
        listener
            .set_nonblocking(true)
            .expect("set listener nonblocking");
        let address = listener.local_addr().expect("local address");
        config.bind = address;

        let state = AppState::new(pool.clone(), config.clone());
        let handle = axum_server::Handle::new();
        let server_handle = handle.clone();
        let task = tokio::spawn(async move {
            let service = router(state).into_make_service_with_connect_info::<SocketAddr>();
            if let Err(error) = axum_server::from_tcp(listener)
                .handle(server_handle)
                .serve(service)
                .await
            {
                tracing::error!(%error, "test hub stopped");
            }
        });

        let mut hub = Self {
            base_url: format!("http://{address}"),
            keys: Vec::new(),
            pool,
            config,
            temp_dir,
            address,
            handle,
            task: Some(task),
        };
        hub.add_device("test-device-a").await;
        hub.add_device("test-device-b").await;
        hub
    }

    /// Creates another device against the same database while serving.
    pub async fn add_device(&mut self, name: &str) -> DeviceKey {
        let key = self.create_device(name).await;
        self.keys.push(key.clone());
        key
    }

    /// Creates a device without recording it in [`Self::keys`].
    pub async fn create_device(&self, name: &str) -> DeviceKey {
        let mut connection = self.pool.acquire().await.expect("pool connection");
        let (device, key) = devices::create(&mut connection, name)
            .await
            .expect("device should be created");
        DeviceKey {
            id: device.id,
            name: device.name,
            key,
        }
    }

    pub fn data_dir(&self) -> &Path {
        self.temp_dir.path()
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn key(&self, name: &str) -> &str {
        self.keys
            .iter()
            .find(|device| device.name == name)
            .map(|device| device.key.as_str())
            .unwrap_or_else(|| panic!("no test device named {name}"))
    }

    /// Sends an HTTP/1.1 request with `Connection: close` and reads the reply.
    pub async fn request(
        &self,
        method: &str,
        path: &str,
        key: Option<&str>,
        body: Option<&str>,
    ) -> TestResponse {
        self.request_with_headers(method, path, key, &[], body)
            .await
    }

    /// Like [`Self::request`], with additional request headers.
    pub async fn request_with_headers(
        &self,
        method: &str,
        path: &str,
        key: Option<&str>,
        headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> TestResponse {
        let mut stream = tokio::net::TcpStream::connect(self.address)
            .await
            .expect("connect to test hub");

        let body = body.unwrap_or("");
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
            self.address
        );
        if let Some(key) = key {
            request.push_str(&format!("Authorization: Bearer {key}\r\n"));
        }
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        if !body.is_empty() {
            request.push_str("Content-Type: application/json\r\n");
        }
        request.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
        request.push_str(body);

        stream
            .write_all(request.as_bytes())
            .await
            .expect("write request");
        stream.flush().await.expect("flush request");

        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).await.expect("read response");
        TestResponse::parse(&bytes)
    }

    /// `GET` with an optional key.
    pub async fn get(&self, path: &str, key: Option<&str>) -> TestResponse {
        self.request("GET", path, key, None).await
    }

    /// `PATCH` a JSON body with a key.
    pub async fn patch_json(&self, path: &str, key: &str, body: &str) -> TestResponse {
        self.request("PATCH", path, Some(key), Some(body)).await
    }

    /// Stops accepting connections and waits for in-flight requests.
    pub async fn shutdown(mut self) {
        self.handle.shutdown();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for TestHub {
    fn drop(&mut self) {
        self.handle.shutdown();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Parsed HTTP response returned by [`TestHub`].
#[derive(Debug, Clone)]
pub struct TestResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl TestResponse {
    fn parse(bytes: &[u8]) -> Self {
        let header_end = find(bytes, b"\r\n\r\n").expect("complete HTTP response");
        let head = String::from_utf8_lossy(&bytes[..header_end]);
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse().ok())
            .expect("HTTP status line");

        let mut headers = HashMap::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
            }
        }

        let raw_body = &bytes[header_end + 4..];
        let body = if headers
            .get("transfer-encoding")
            .is_some_and(|value| value.eq_ignore_ascii_case("chunked"))
        {
            decode_chunked(raw_body)
        } else {
            raw_body.to_vec()
        };

        Self {
            status,
            headers,
            body,
        }
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|error| {
            panic!(
                "response body is not JSON ({error}): {}",
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    pub fn request_id(&self) -> Option<&str> {
        self.headers.get(REQUEST_ID_HEADER).map(String::as_str)
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn decode_chunked(mut data: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::new();
    while let Some(line_end) = find(data, b"\r\n") {
        let size_line = String::from_utf8_lossy(&data[..line_end]);
        let size = usize::from_str_radix(size_line.trim().split(';').next().unwrap_or("0"), 16)
            .unwrap_or(0);
        data = &data[line_end + 2..];
        if size == 0 || data.len() < size + 2 {
            decoded.extend_from_slice(data.get(..size).unwrap_or(data));
            break;
        }
        decoded.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    decoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hub_serves_health_over_a_real_socket() {
        let hub = TestHub::start().await;
        let response = hub.get("/api/health", None).await;
        assert_eq!(response.status, 200);
        assert_eq!(response.json()["status"], "ok");
        assert_eq!(response.json()["storage"], "ok");
        assert!(response.request_id().is_some());
        hub.shutdown().await;
    }

    #[tokio::test]
    async fn test_pool_has_a_workspace() {
        let (temp_dir, pool) = test_pool().await;
        assert!(temp_dir.path().join(db::DATABASE_FILE).is_file());
        pool.close().await;
    }
}
