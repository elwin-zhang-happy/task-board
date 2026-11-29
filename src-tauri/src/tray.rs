//! Menu bar (tray) icon: live run status and background controls.
//!
//! The tray is the control surface for the background-resident desktop app.
//! Closing the main window hides it instead of exiting, and the agent run
//! queue keeps draining because it lives in the same process.

use std::{sync::Arc, time::Duration};

use backend::{
    modules::runs::{RunService, dto::ListRunsQuery},
    platform::tenant::LOCAL_TENANT_ID,
};
use tauri::{
    AppHandle, Manager, Wry,
    image::Image,
    menu::{CheckMenuItem, MenuBuilder, MenuItem},
    tray::{TrayIconBuilder, TrayIconEvent},
};

use crate::autostart;

/// Identifier used to look the tray icon back up.
pub const TRAY_ID: &str = "lighthouse-task-board-tray";

const MENU_SHOW: &str = "tray-show-board";
const MENU_AUTOSTART: &str = "tray-autostart";
const MENU_QUIT: &str = "tray-quit";

const POLL_INTERVAL: Duration = Duration::from_secs(3);
const ICON_SIZE: u32 = 44;
/// Blue works on light and dark Windows/Linux taskbars; macOS renders the
/// template icon from alpha only.
const ICON_COLOR: [u8; 3] = [47, 111, 235];

/// Active run counts shown in the menu bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RunCounts {
    running: usize,
    queued: usize,
}

/// Builds the tray icon and its menu, then starts the status poller.
pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, MENU_SHOW, "打开看板", true, None::<&str>)?;
    let running = MenuItem::with_id(app, "tray-running", "运行中：—", false, None::<&str>)?;
    let queued = MenuItem::with_id(app, "tray-queued", "排队中：—", false, None::<&str>)?;
    let login_item = CheckMenuItem::with_id(
        app,
        MENU_AUTOSTART,
        "登录时启动",
        true,
        autostart::is_enabled(),
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(
        app,
        MENU_QUIT,
        "退出 Lighthouse Task Board",
        true,
        None::<&str>,
    )?;

    let menu = MenuBuilder::new(app)
        .item(&show)
        .separator()
        .item(&running)
        .item(&queued)
        .separator()
        .item(&login_item)
        .separator()
        .item(&quit)
        .build()?;

    let login_item_for_event = login_item.clone();
    let app_for_double_click = app.clone();

    #[allow(unused_mut)]
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip("Lighthouse Task Board")
        .icon(tray_icon())
        .show_menu_on_left_click(true)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            MENU_SHOW => crate::show_main_window(app),
            MENU_AUTOSTART => {
                let enabled = login_item_for_event.is_checked().unwrap_or(false);
                if let Err(error) = autostart::set_enabled(enabled) {
                    tracing::warn!(%error, "failed to update login item");
                    let _ = login_item_for_event.set_checked(!enabled);
                }
            }
            MENU_QUIT => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(move |_tray, event| {
            if matches!(event, TrayIconEvent::DoubleClick { .. }) {
                crate::show_main_window(&app_for_double_click);
            }
        });

    #[cfg(target_os = "macos")]
    {
        builder = builder.icon_as_template(true);
    }

    builder.build(app)?;
    spawn_status_poller(app.clone(), running, queued);
    Ok(())
}

/// Refreshes the menu bar title and menu counters every few seconds.
fn spawn_status_poller(app: AppHandle, running: MenuItem<Wry>, queued: MenuItem<Wry>) {
    tauri::async_runtime::spawn(async move {
        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut counts = None;

        loop {
            ticker.tick().await;
            match fetch_counts(&app).await {
                Ok(Some(latest)) => counts = Some(latest),
                // The backend is still starting, or it failed to start.
                // Keep showing the last known value rather than flashing zeros.
                Ok(None) => {}
                Err(error) => tracing::debug!(%error, "tray: failed to read run counts"),
            }
            apply_status(&app, &running, &queued, counts);
        }
    });
}

/// Reads queued/running counts straight from the in-process run service.
async fn fetch_counts(app: &AppHandle) -> Result<Option<RunCounts>, String> {
    let Some(service) = app.try_state::<Arc<RunService>>() else {
        return Ok(None);
    };
    let query = ListRunsQuery {
        issue_id: None,
        status: Some(vec!["queued".to_string(), "running".to_string()]),
    };
    let list = service
        .list(LOCAL_TENANT_ID, query)
        .await
        .map_err(|error| error.to_string())?;

    Ok(Some(RunCounts {
        running: list
            .items
            .iter()
            .filter(|run| run.status == "running")
            .count(),
        queued: list
            .items
            .iter()
            .filter(|run| run.status == "queued")
            .count(),
    }))
}

fn apply_status(
    app: &AppHandle,
    running_item: &MenuItem<Wry>,
    queued_item: &MenuItem<Wry>,
    counts: Option<RunCounts>,
) {
    let (running_label, queued_label) = status_labels(counts);
    let _ = running_item.set_text(&running_label);
    let _ = queued_item.set_text(&queued_label);

    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    #[cfg(target_os = "macos")]
    let _ = tray.set_title(counts.and_then(tray_title).as_deref());

    let tooltip = match counts {
        Some(counts) => format!(
            "Lighthouse Task Board · 运行中 {} · 排队 {}",
            counts.running, counts.queued
        ),
        None => "Lighthouse Task Board · 启动中".to_string(),
    };
    let _ = tray.set_tooltip(Some(tooltip));
}

fn status_labels(counts: Option<RunCounts>) -> (String, String) {
    match counts {
        Some(counts) => (
            format!("运行中：{}", counts.running),
            format!("排队中：{}", counts.queued),
        ),
        None => ("运行中：—".to_string(), "排队中：—".to_string()),
    }
}

/// Menu bar title used on macOS; `None` collapses back to just the icon.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn tray_title(counts: RunCounts) -> Option<String> {
    if counts.running > 0 {
        Some(format!("● {}", counts.running))
    } else if counts.queued > 0 {
        Some(format!("◷ {}", counts.queued))
    } else {
        None
    }
}

/// Draws a small kanban glyph: three rounded columns of varying height.
fn tray_icon() -> Image<'static> {
    const BARS: [(f32, f32, f32, f32); 3] = [
        (5.0, 15.0, 6.0, 38.0),
        (17.0, 27.0, 6.0, 30.0),
        (29.0, 39.0, 6.0, 34.0),
    ];
    const SAMPLES: u32 = 4;
    const SAMPLE_SQUARES: u32 = SAMPLES * SAMPLES;

    let mut rgba = vec![0u8; (ICON_SIZE * ICON_SIZE * 4) as usize];
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let mut covered = 0;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let px = x as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
                    if BARS
                        .iter()
                        .any(|&(x0, x1, y0, y1)| capsule_contains(px, py, x0, x1, y0, y1))
                    {
                        covered += 1;
                    }
                }
            }
            if covered > 0 {
                let index = ((y * ICON_SIZE + x) * 4) as usize;
                rgba[index..index + 3].copy_from_slice(&ICON_COLOR);
                rgba[index + 3] = (covered * 255 / SAMPLE_SQUARES) as u8;
            }
        }
    }

    Image::new_owned(rgba, ICON_SIZE, ICON_SIZE)
}

/// Point-in-capsule test for a vertical bar with rounded ends.
fn capsule_contains(px: f32, py: f32, x0: f32, x1: f32, y0: f32, y1: f32) -> bool {
    let radius = (x1 - x0) / 2.0;
    let center_x = (x0 + x1) / 2.0;
    let center_y = py.clamp(y0 + radius, y1 - radius);
    let dx = px - center_x;
    let dy = py - center_y;
    dx * dx + dy * dy <= radius * radius
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_report_live_counts() {
        let (running, queued) = status_labels(Some(RunCounts {
            running: 2,
            queued: 3,
        }));
        assert_eq!(running, "运行中：2");
        assert_eq!(queued, "排队中：3");

        let (running, queued) = status_labels(None);
        assert_eq!(running, "运行中：—");
        assert_eq!(queued, "排队中：—");
    }

    #[test]
    fn title_prefers_running_then_queued_then_empty() {
        assert_eq!(
            tray_title(RunCounts {
                running: 2,
                queued: 5
            }),
            Some("● 2".to_string())
        );
        assert_eq!(
            tray_title(RunCounts {
                running: 0,
                queued: 5
            }),
            Some("◷ 5".to_string())
        );
        assert_eq!(tray_title(RunCounts::default()), None);
    }

    #[test]
    fn generated_icon_has_expected_shape() {
        let icon = tray_icon();
        assert_eq!(icon.width(), ICON_SIZE);
        assert_eq!(icon.height(), ICON_SIZE);
        let rgba = icon.rgba();
        assert_eq!(rgba.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);

        // Corners stay transparent.
        assert_eq!(rgba[3], 0);
        let corner = ((ICON_SIZE - 1) * ICON_SIZE + ICON_SIZE - 1) * 4;
        assert_eq!(rgba[corner as usize + 3], 0);

        // Center of the first column is fully opaque.
        let center = ((22 * ICON_SIZE) + 10) * 4;
        assert_eq!(rgba[center as usize + 3], 255);
        assert_eq!(&rgba[center as usize..center as usize + 3], &ICON_COLOR);
    }

    #[test]
    fn capsule_covers_center_and_excludes_outside() {
        assert!(capsule_contains(10.0, 22.0, 5.0, 15.0, 6.0, 38.0));
        assert!(capsule_contains(10.0, 7.0, 5.0, 15.0, 6.0, 38.0));
        assert!(!capsule_contains(10.0, 4.0, 5.0, 15.0, 6.0, 38.0));
        assert!(!capsule_contains(2.0, 22.0, 5.0, 15.0, 6.0, 38.0));
    }
}
