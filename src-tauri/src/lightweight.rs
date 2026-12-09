//! Releases WebView2 memory while the board window is not visible.
//!
//! The API server, tray status, and agent runs live in the Rust process, so a
//! hidden window only needs to stop rendering. WebView2's sleeping-tab
//! mechanism lets the OS reclaim the renderer's memory and returns to normal
//! before the window is shown again.

use tauri::WebviewWindow;

#[cfg(target_os = "windows")]
use std::{
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};

/// How long the window must stay hidden before the renderer is suspended.
///
/// A short grace period keeps a quick minimize/restore from paying the wake-up
/// cost for no reason.
#[cfg(target_os = "windows")]
const SUSPEND_AFTER: Duration = Duration::from_secs(15);

#[cfg(target_os = "windows")]
static HIDDEN: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "windows")]
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Stops rendering now and suspends the WebView once it has been hidden for a
/// moment.
pub fn sleep(window: &WebviewWindow) {
    #[cfg(target_os = "windows")]
    sleep_windows(window);

    #[cfg(not(target_os = "windows"))]
    let _ = window;
}

/// Resumes the WebView before its window becomes visible.
pub fn wake(window: &WebviewWindow) {
    #[cfg(target_os = "windows")]
    wake_windows(window);

    #[cfg(not(target_os = "windows"))]
    let _ = window;
}

#[cfg(target_os = "windows")]
fn sleep_windows(window: &WebviewWindow) {
    if HIDDEN.swap(true, Ordering::SeqCst) {
        return;
    }
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    set_visible(window, false);

    let window = window.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(SUSPEND_AFTER).await;
        if GENERATION.load(Ordering::SeqCst) == generation {
            suspend(&window);
        }
    });
}

#[cfg(target_os = "windows")]
fn wake_windows(window: &WebviewWindow) {
    if !HIDDEN.swap(false, Ordering::SeqCst) {
        return;
    }
    GENERATION.fetch_add(1, Ordering::SeqCst);
    resume(window);
}

#[cfg(target_os = "windows")]
fn set_visible(window: &WebviewWindow, visible: bool) {
    let _ = window.with_webview(move |webview| unsafe {
        if let Err(error) = webview.controller().SetIsVisible(visible) {
            tracing::debug!(%error, "failed to change WebView2 visibility");
        }
    });
}

#[cfg(target_os = "windows")]
fn suspend(window: &WebviewWindow) {
    let _ = window.with_webview(|webview| unsafe {
        use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_3;
        use windows_core::Interface;

        // A wake may have been handled between the timer check and this
        // message reaching the main thread.
        if !HIDDEN.load(Ordering::SeqCst) {
            return;
        }
        let controller = webview.controller();
        // TrySuspend requires an invisible controller, and a native event may
        // have restored visibility since this suspension was scheduled.
        if let Err(error) = controller.SetIsVisible(false) {
            tracing::debug!(%error, "failed to hide WebView2 before suspending");
            return;
        }
        let Ok(core) = controller.CoreWebView2() else {
            return;
        };
        let Ok(webview3) = core.cast::<ICoreWebView2_3>() else {
            // WebView2 Runtime older than 1.0.774.44.
            return;
        };
        let completed =
            webview2_com::TrySuspendCompletedHandler::create(Box::new(|_, successful| {
                tracing::debug!(suspended = successful, "WebView2 suspension finished");
                Ok(())
            }));
        if let Err(error) = webview3.TrySuspend(&completed) {
            tracing::debug!(%error, "failed to suspend WebView2");
        }
    });
}

#[cfg(target_os = "windows")]
fn resume(window: &WebviewWindow) {
    let _ = window.with_webview(|webview| unsafe {
        use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_3;
        use windows_core::Interface;

        let controller = webview.controller();
        if let Ok(core) = controller.CoreWebView2()
            && let Ok(webview3) = core.cast::<ICoreWebView2_3>()
            && let Err(error) = webview3.Resume()
        {
            tracing::debug!(%error, "failed to resume WebView2");
        }
        if let Err(error) = controller.SetIsVisible(true) {
            tracing::debug!(%error, "failed to show WebView2 after resuming");
        }
    });
}
