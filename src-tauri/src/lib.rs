mod api_config;
mod autostart;
#[cfg(desktop)]
mod cli_install;
mod httpd;
mod lightweight;
mod state;
#[cfg(desktop)]
mod tray;

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    sync::Arc,
    time::Duration,
};

use backend::{
    AppState,
    modules::{runs::RunService, sync::service::SyncService},
    platform::{auth::ApiToken, config::AppConfig, tenant::LOCAL_TENANT_ID},
};
use tauri::{AppHandle, Manager, RunEvent, WindowEvent};

use crate::state::{ApiConfig, StartupPhase, StartupState};

/// Label of the window declared in `tauri.conf.json`.
const MAIN_WINDOW: &str = "main";
/// Starts the process without showing the board; used by the login item.
const BACKGROUND_FLAG: &str = "--background";

/// Database file kept in the app-data directory.
const DATABASE_FILE: &str = "lighthouse-task-board.db";
/// Bundle identifier used before the rename to Lighthouse Task Board.
const LEGACY_IDENTIFIER: &str = "com.taskboard.app";
/// Database file name used before the rename.
const LEGACY_DATABASE_FILE: &str = "task-board.db";

/// Copies a board created before the rename into the new app-data directory.
///
/// The rename changes the bundle identifier, and with it the app-data
/// directory, so without this the first launch would start with an empty
/// board. It runs once: a database that already exists is never overwritten.
fn migrate_legacy_data(new_dir: &Path) {
    let Some(parent) = new_dir.parent() else {
        return;
    };
    let legacy_dir = parent.join(LEGACY_IDENTIFIER);
    if !legacy_dir.is_dir() || new_dir.join(DATABASE_FILE).exists() {
        return;
    }
    if !legacy_dir.join(LEGACY_DATABASE_FILE).is_file() {
        return;
    }

    match copy_legacy_data(&legacy_dir, new_dir) {
        Ok(()) => tracing::info!(
            from = %legacy_dir.display(),
            to = %new_dir.display(),
            "migrated board data from before the rename"
        ),
        Err(error) => tracing::warn!(
            %error,
            from = %legacy_dir.display(),
            "failed to migrate the board from before the rename; starting fresh"
        ),
    }
}

/// Copies the database and the runtime files that belong to it.
fn copy_legacy_data(legacy_dir: &Path, new_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(new_dir)?;
    std::fs::copy(
        legacy_dir.join(LEGACY_DATABASE_FILE),
        new_dir.join(DATABASE_FILE),
    )?;

    // SQLite looks for sidecars next to the database, so they must be renamed
    // along with it or the copied WAL would be ignored.
    for suffix in ["-wal", "-shm"] {
        let source = legacy_dir.join(format!("{LEGACY_DATABASE_FILE}{suffix}"));
        if source.is_file() {
            std::fs::copy(source, new_dir.join(format!("{DATABASE_FILE}{suffix}")))?;
        }
    }

    // Keeping the token means agents that already know it do not need to
    // rediscover one after the rename.
    let token = legacy_dir.join("api-token");
    if token.is_file() {
        std::fs::copy(token, new_dir.join("api-token"))?;
    }

    for name in ["backups", "logs"] {
        copy_dir(&legacy_dir.join(name), &new_dir.join(name))?;
    }
    Ok(())
}

fn copy_dir(source: &Path, target: &Path) -> std::io::Result<()> {
    if !source.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let destination = target.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir(&entry.path(), &destination)?;
        } else if file_type.is_file() {
            std::fs::copy(entry.path(), destination)?;
        }
    }
    Ok(())
}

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
            if let Err(error) = backend::platform::logging::init_logging(
                &app_data_dir,
                "warn,lighthouse_task_board=info",
            ) {
                eprintln!("failed to initialize file logging: {error}");
            }
            migrate_legacy_data(&app_data_dir);
            #[cfg(desktop)]
            match cli_install::install(&app_data_dir) {
                Ok(path) => tracing::info!(cli = %path.display(), "installed the tb CLI"),
                Err(error) => tracing::warn!(%error, "failed to install the tb CLI"),
            }
            let database_url = format!(
                "sqlite://{}?mode=rwc",
                app_data_dir.join("lighthouse-task-board.db").display()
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
                        tracing::info!(base_url = %config.base_url, "Lighthouse Task Board API listening");
                        let _ = startup_sender.send(StartupPhase::Ready(config));
                    }
                    Err(error) => {
                        tracing::error!(%error, "Lighthouse Task Board API startup failed");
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
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                // Close-to-tray: keep the process (and its agent runs) alive.
                // Without a tray icon there would be no way back in, so only
                // intercept the close when the tray exists.
                #[cfg(desktop)]
                if window.app_handle().tray_by_id(tray::TRAY_ID).is_some() {
                    api.prevent_close();
                    let _ = window.hide();
                    if let Some(webview_window) =
                        window.app_handle().get_webview_window(window.label())
                    {
                        lightweight::sleep(&webview_window);
                    }
                }
            }
            WindowEvent::Resized(_) => {
                let Some(webview_window) =
                    window.app_handle().get_webview_window(window.label())
                else {
                    return;
                };
                if window.is_minimized().unwrap_or(false) {
                    lightweight::sleep(&webview_window);
                } else if window.is_visible().unwrap_or(false) {
                    // A restore from the taskbar; no-op unless it was asleep.
                    lightweight::wake(&webview_window);
                }
            }
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("error while building Lighthouse Task Board");

    app.run(move |app, event| match event {
        RunEvent::Ready => {
            // A login-item launch stays hidden; suspend its WebView until the
            // tray asks for the board.
            if start_background && let Some(window) = app.get_webview_window(MAIN_WINDOW) {
                lightweight::sleep(&window);
            }
        }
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
    if let Some(runs) = app.try_state::<Arc<RunService>>() {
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

    if let Some(sync) = app.try_state::<Arc<SyncService>>() {
        let manager = Arc::clone(&sync);
        let stopped = tauri::async_runtime::block_on(async {
            tokio::time::timeout(Duration::from_secs(6), manager.shutdown()).await
        });
        if stopped.is_err() {
            tracing::warn!("timed out stopping sync on exit");
        }
    }
}

async fn start_api(app: &AppHandle, config: AppConfig) -> Result<ApiConfig, String> {
    // Keep the token next to the database so local agents can read it. The
    // standalone server uses the same file, so both processes share one token.
    let token_path = config.data_dir().join("api-token");
    let token = ApiToken::load_or_create(&token_path)
        .map_err(|error| format!("failed to load or create API token: {error}"))?;
    let backend_state = AppState::initialize_with_token(config, token)
        .await
        .map_err(|error| format!("failed to initialize backend: {error:#}"))?;
    let token = backend_state.api_token().expose().to_owned();
    app.manage(Arc::clone(&backend_state.runs));
    app.manage(Arc::clone(&backend_state.sync));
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
        lightweight::wake(&window);
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn copies_the_pre_rename_board_and_its_runtime_files() {
        let root = tempdir().expect("temp dir");
        let legacy = root.path().join(LEGACY_IDENTIFIER);
        let current = root.path().join("com.lighthouse.taskboard");
        std::fs::create_dir_all(legacy.join("backups")).expect("legacy backups");
        std::fs::create_dir_all(legacy.join("logs")).expect("legacy logs");
        std::fs::write(legacy.join(LEGACY_DATABASE_FILE), b"db").expect("legacy db");
        std::fs::write(legacy.join("task-board.db-wal"), b"wal").expect("legacy wal");
        std::fs::write(legacy.join("api-token"), b"token").expect("legacy token");
        std::fs::write(legacy.join("backups").join("old.db"), b"backup").expect("legacy backup");
        std::fs::write(legacy.join("logs").join("old.log"), b"log").expect("legacy log");

        migrate_legacy_data(&current);

        assert_eq!(
            std::fs::read(current.join(DATABASE_FILE)).expect("db"),
            b"db"
        );
        assert_eq!(
            std::fs::read(current.join("lighthouse-task-board.db-wal")).expect("wal"),
            b"wal"
        );
        assert_eq!(
            std::fs::read(current.join("api-token")).expect("token"),
            b"token"
        );
        assert_eq!(
            std::fs::read(current.join("backups").join("old.db")).expect("backup"),
            b"backup"
        );
        assert_eq!(
            std::fs::read(current.join("logs").join("old.log")).expect("log"),
            b"log"
        );
    }

    #[test]
    fn never_overwrites_an_existing_database() {
        let root = tempdir().expect("temp dir");
        let legacy = root.path().join(LEGACY_IDENTIFIER);
        let current = root.path().join("com.lighthouse.taskboard");
        std::fs::create_dir_all(&legacy).expect("legacy dir");
        std::fs::create_dir_all(&current).expect("current dir");
        std::fs::write(legacy.join(LEGACY_DATABASE_FILE), b"old").expect("legacy db");
        std::fs::write(current.join(DATABASE_FILE), b"new").expect("current db");

        migrate_legacy_data(&current);

        assert_eq!(
            std::fs::read(current.join(DATABASE_FILE)).expect("db"),
            b"new"
        );
    }

    #[test]
    fn does_nothing_without_a_pre_rename_directory() {
        let root = tempdir().expect("temp dir");
        let current = root.path().join("com.lighthouse.taskboard");

        migrate_legacy_data(&current);

        assert!(!current.exists());
    }
}
