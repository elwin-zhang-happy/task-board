use tauri::State;

use crate::state::{ApiConfig, StartupState};

/// Returns the local API address and credentials to the trusted WebView.
#[tauri::command]
pub async fn api_config(state: State<'_, StartupState>) -> Result<ApiConfig, String> {
    state.config().await
}

#[cfg(test)]
mod tests {
    use tauri::{
        ipc::CallbackFn,
        test::{INVOKE_KEY, get_ipc_response, mock_builder, mock_context, noop_assets},
        webview::InvokeRequest,
    };

    use super::*;

    #[test]
    fn invoke_returns_ready_api_config() {
        let expected = ApiConfig::new(
            17821,
            "test-token".to_string(),
            "00000000-0000-0000-0000-000000000001".to_string(),
        );
        let (state, sender) = StartupState::new();
        sender
            .send(crate::state::StartupPhase::Ready(expected))
            .expect("startup channel should be open");
        let app = mock_builder()
            .manage(state)
            .invoke_handler(tauri::generate_handler![api_config])
            .build(mock_context(noop_assets()))
            .expect("mock app should build");
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview should build");

        let response = get_ipc_response(
            &webview,
            InvokeRequest {
                cmd: "api_config".into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: if cfg!(windows) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .expect("invoke URL should be valid"),
                body: Default::default(),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        )
        .expect("api_config command should succeed");
        let payload = response
            .deserialize::<serde_json::Value>()
            .expect("api_config response should be JSON");

        assert_eq!(
            payload,
            serde_json::json!({
                "base_url": "http://127.0.0.1:17821",
                "token": "test-token",
                "tenant_id": "00000000-0000-0000-0000-000000000001"
            })
        );
    }

    #[test]
    fn invoke_surfaces_api_startup_errors() {
        let (state, sender) = StartupState::new();
        sender
            .send(crate::state::StartupPhase::Failed(
                "no free port".to_string(),
            ))
            .expect("startup channel should be open");
        let app = mock_builder()
            .manage(state)
            .invoke_handler(tauri::generate_handler![api_config])
            .build(mock_context(noop_assets()))
            .expect("mock app should build");
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview should build");

        let response = get_ipc_response(
            &webview,
            InvokeRequest {
                cmd: "api_config".into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: if cfg!(windows) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .expect("invoke URL should be valid"),
                body: Default::default(),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        );

        assert_eq!(
            response.expect_err("startup errors should cross the IPC boundary"),
            serde_json::json!("no free port")
        );
    }
}
