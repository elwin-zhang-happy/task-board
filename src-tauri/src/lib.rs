mod api_config;
mod autostart;
mod httpd;
mod state;
#[cfg(desktop)]
mod tray;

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
use tauri::{AppHandle, Manager, RunEvent, WindowEvent};

use crate::state::{ApiConfig, StartupPhase, StartupState};

/// Label of the window declared in `tauri.conf.json`.
const MAIN_WINDOW: &str = "main";
/// Starts the process without showing the board; used by the login item.
const BACKGROUND_FLAG: &str = "--background";

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let start_background = std::env::args().skip(1).any(|arg| arg == BACKGROUND_FLAG);

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // A login-item launch must not steal focus from an instance the
            // user already has open.
            if !args.iter().any(|arg| arg == BACKGROUND_FLAG) {
                show_main_window(app);
            }
        }))
        .plugin(tauri_plugin_httpd::init())
        .invoke_handler(tauri::generate_handler![api_config::api_config])
        .setup(move |app| {
            let app_data_dir = app.path().app_data_dir()?;
            if let Err(error) =
                backend::platform::logging::init_logging(&app_data_dir, "warn,task_board=info")
            {
                eprintln!("failed to initialize file logging: {error}");
            }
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

            #[cfg(desktop)]
            if let Err(error) = tray::setup(app.handle()) {
                // The board still works without a tray; do not brick startup.
                tracing::error!(%error, "failed to create the menu bar icon");
            }

            if start_background {
                // Login launches stay out of the Dock and never take focus.
                #[cfg(target_os = "macos")]
                let _ = app
                    .handle()
                    .set_activation_policy(tauri::ActivationPolicy::Accessory);
            } else {
                show_main_window(app.handle());
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                // Close-to-tray: keep the process (and its agent runs) alive.
                // Without a tray icon there would be no way back in, so only
                // intercept the close when the tray exists.
                #[cfg(desktop)]
                if window.app_handle().tray_by_id(tray::TRAY_ID).is_some() {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building Task Board");

    app.run(|app, event| match event {
        RunEvent::ExitRequested { .. } => {
            shutdown_runs(app);
            httpd::stop(app);
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen {
            has_visible_windows: false,
            ..
        } => show_main_window(app),
        _ => {}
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
        tokio::time::timeout(Duration::from_secs(6), manager.shutdown()).await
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

/// Shows, unminimizes, and focuses the board window.
///
/// Also restores a normal Dock presence when the process was started by the
/// login item in background mode.
pub(crate) fn show_main_window(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);

    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}
