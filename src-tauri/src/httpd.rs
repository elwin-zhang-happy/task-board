use axum::Router;
use tauri::{AppHandle, Runtime};
use tauri_plugin_httpd::{Error as HttpdError, HttpdExt};

pub const START_PORT: u16 = 17820;
const PORT_END: u16 = 17840;
const SERVICE_LABEL: &str = "api";

/// Starts the local API on the first free port in `17820..17840`.
pub async fn start<R: Runtime>(app: &AppHandle<R>, router: Router) -> Result<u16, String> {
    let mut last_error = None;

    for port in START_PORT..PORT_END {
        match app
            .httpd()
            .listen(SERVICE_LABEL, port, router.clone())
            .await
        {
            Ok(()) => return Ok(port),
            Err(error) => last_error = Some(error),
        }
    }

    Err(match last_error {
        Some(error) => format!("no free port in {START_PORT}-{}: {error}", PORT_END - 1),
        None => "no candidate ports configured".to_string(),
    })
}

/// Stops the local API service and releases its listening port.
pub fn stop<R: Runtime>(app: &AppHandle<R>) {
    if let Err(error) = app.httpd().stop_service(SERVICE_LABEL)
        && !matches!(error, HttpdError::ServiceNotFound(_))
    {
        tracing::error!(%error, "failed to stop local API service");
    }
}

#[cfg(test)]
mod tests {
    use std::{net::TcpListener, thread, time::Duration, time::Instant};

    use backend::{
        AppState,
        platform::{auth::ApiToken, config::AppConfig},
    };
    use tauri::test::{mock_builder, mock_context, noop_assets};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
        sync::Mutex,
    };

    use super::*;

    static PORT_TEST_LOCK: Mutex<()> = Mutex::const_new(());

    struct ServiceGuard<R: Runtime> {
        app: AppHandle<R>,
        port: u16,
    }

    impl<R: Runtime> Drop for ServiceGuard<R> {
        fn drop(&mut self) {
            stop(&self.app);
            wait_until_port_is_free(self.port);
        }
    }

    #[test]
    fn falls_back_when_first_port_is_occupied_and_releases_chosen_port() {
        let _guard = tauri::async_runtime::block_on(PORT_TEST_LOCK.lock());
        let occupied = TcpListener::bind(("127.0.0.1", START_PORT))
            .expect("first API port should be available for the test");
        let app = mock_builder()
            .plugin(tauri_plugin_httpd::init())
            .build(mock_context(noop_assets()))
            .expect("mock app should build");

        let port = tauri::async_runtime::block_on(start(app.handle(), Router::new()))
            .expect("a fallback API port should start");
        assert_eq!(port, START_PORT + 1);

        stop(app.handle());
        drop(occupied);
        wait_until_port_is_free(port);
    }

    #[tokio::test]
    async fn serves_backend_health_with_cors_over_real_http() {
        let _guard = PORT_TEST_LOCK.lock().await;
        let temp_dir = tempfile::tempdir().expect("temporary data directory should be created");
        let database_url = format!(
            "sqlite://{}?mode=rwc",
            temp_dir.path().join("lighthouse-task-board.db").display()
        );
        let config = AppConfig::new(
            database_url,
            std::net::SocketAddr::from(([127, 0, 0, 1], START_PORT)),
        );
        let token = "test-token";
        let state = AppState::initialize_with_token(config, ApiToken::from_secret(token))
            .await
            .expect("backend should initialize");
        let app = mock_builder()
            .plugin(tauri_plugin_httpd::init())
            .build(mock_context(noop_assets()))
            .expect("mock app should build");
        let port = start(app.handle(), backend::router(state))
            .await
            .expect("API should start on an available port");
        let _service = ServiceGuard {
            app: app.handle().clone(),
            port,
        };

        let health = get(port, "/api/health", &[("Origin", "tauri://localhost")]).await;
        assert!(health.starts_with("HTTP/1.1 200 OK"), "{health}");
        assert!(health.contains("\"status\":\"ok\""), "{health}");
        assert!(
            health
                .to_ascii_lowercase()
                .contains("access-control-allow-origin: tauri://localhost"),
            "{health}"
        );
    }

    async fn get(port: u16, path: &str, headers: &[(&str, &str)]) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("API should accept TCP connections");
        let mut request =
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .await
            .expect("request should be written");

        let mut response = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut response))
            .await
            .expect("response should arrive before the timeout")
            .expect("response should be readable");
        String::from_utf8(response).expect("response should be UTF-8")
    }

    fn wait_until_port_is_free(port: u16) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if TcpListener::bind(("127.0.0.1", port)).is_ok() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "API port {port} was not released after stop_service"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}
