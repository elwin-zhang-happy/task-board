mod api_config;
mod httpd;
mod state;

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use backend::{
    AppState,
    modules::runs::RunService,
    platform::{auth::ApiToken, config::AppConfig, tenant::LOCAL_TENANT_ID},
};
use tauri::{AppHandle, Manager, RunEvent};

use crate::state::{ApiConfig, StartupPhase, StartupState};

/// Installs the process-wide tracing subscriber used by the desktop process.
///
/// Without this, `tracing` events emitted by the backend are silently dropped.
fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn,task_board=info"));
    if let Err(error) = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .with_writer(std::io::stderr)
        .try_init()
    {
        eprintln!("failed to initialize tracing: {error}");
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    init_tracing();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            focus_main_window(app);
        }))
        .plugin(tauri_plugin_httpd::init())
        .invoke_handler(tauri::generate_handler![api_config::api_config])
        .setup(|app| {
            let app_data_dir = app.path().app_data_dir()?;
            let database_url = format!(
                "sqlite://{}?mode=rwc",
                app_data_dir.join("task-board.db").display()
            );
            let backend_config = AppConfig::new(
                database_url,
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), httpd::START_PORT),
            );
            let (startup_state, startup_sender) = StartupState::new();
            app.manage(startup_state);

            let app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                match start_api(&app_handle, backend_config).await {
                    Ok(config) => {
                        tracing::info!(base_url = %config.base_url, "Task Board API listening");
                        let _ = startup_sender.send(StartupPhase::Ready(config));
                    }
                    Err(error) => {
                        tracing::error!(%error, "Task Board API startup failed");
                        let _ = startup_sender.send(StartupPhase::Failed(error));
                    }
                }
            });

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Task Board");

    app.run(|app, event| {
        if matches!(event, RunEvent::ExitRequested { .. }) {
            shutdown_runs(app);
            httpd::stop(app);
        }
    });
}

/// Marks active runs interrupted before the process exits.
///
/// Startup recovery covers hard kills; this makes a graceful exit produce the
/// same state immediately.
fn shutdown_runs(app: &AppHandle) {
    let Some(runs) = app.try_state::<Arc<RunService>>() else {
        return;
    };
    let manager = Arc::clone(&runs);
    let reconciled = tauri::async_runtime::block_on(async {
        tokio::time::timeout(Duration::from_secs(3), manager.shutdown()).await
    });

    match reconciled {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "failed to reconcile runs on exit"),
        Err(_) => tracing::warn!("timed out reconciling runs on exit"),
    }
}

async fn start_api(app: &AppHandle, config: AppConfig) -> Result<ApiConfig, String> {
    let token =
        ApiToken::generate().map_err(|error| format!("failed to generate API token: {error}"))?;
    let backend_state = AppState::initialize_with_token(config, token)
        .await
        .map_err(|error| format!("failed to initialize backend: {error}"))?;
    let token = backend_state.api_token().expose().to_owned();
    app.manage(Arc::clone(&backend_state.runs));
    let port = httpd::start(app, backend::router(backend_state)).await?;

    Ok(ApiConfig::new(port, token, LOCAL_TENANT_ID.to_string()))
}

fn focus_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}
