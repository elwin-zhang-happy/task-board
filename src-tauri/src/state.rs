use serde::Serialize;
use tokio::sync::watch;

/// Runtime configuration injected into the WebView through `api_config`.
#[derive(Clone, Serialize)]
pub struct ApiConfig {
    pub base_url: String,
    pub token: String,
    pub tenant_id: String,
}

impl ApiConfig {
    pub fn new(port: u16, token: String, tenant_id: String) -> Self {
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            token,
            tenant_id,
        }
    }
}

#[derive(Clone)]
pub(crate) enum StartupPhase {
    Starting,
    Ready(ApiConfig),
    Failed(String),
}

/// Managed state that lets `api_config` wait for the asynchronous API startup.
pub struct StartupState {
    receiver: watch::Receiver<StartupPhase>,
}

impl StartupState {
    pub fn new() -> (Self, watch::Sender<StartupPhase>) {
        let (sender, receiver) = watch::channel(StartupPhase::Starting);
        (Self { receiver }, sender)
    }

    pub async fn config(&self) -> Result<ApiConfig, String> {
        let mut receiver = self.receiver.clone();

        loop {
            let phase = receiver.borrow().clone();
            match phase {
                StartupPhase::Starting => {}
                StartupPhase::Ready(config) => return Ok(config),
                StartupPhase::Failed(error) => return Err(error),
            }

            receiver
                .changed()
                .await
                .map_err(|_| "API startup ended without a result".to_string())?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn api_config_waits_until_startup_is_ready() {
        let (state, sender) = StartupState::new();
        let expected = ApiConfig::new(
            17820,
            "test-token".to_string(),
            "00000000-0000-0000-0000-000000000001".to_string(),
        );
        let waiter = tokio::spawn(async move { state.config().await });

        tokio::task::yield_now().await;
        sender
            .send(StartupPhase::Ready(expected))
            .expect("startup channel should remain open");

        let config = waiter
            .await
            .expect("startup waiter should finish")
            .expect("startup should succeed");
        assert_eq!(config.base_url, "http://127.0.0.1:17820");
        assert_eq!(config.token, "test-token");
        assert_eq!(config.tenant_id, "00000000-0000-0000-0000-000000000001");
    }
}
