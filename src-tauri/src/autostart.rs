//! Login-start registration for the background-resident desktop app.
//!
//! Enabling a login item never launches a second copy immediately; it only
//! registers the current executable for the next login. The tray's
//! "登录时启动" item toggles registration.

use std::path::PathBuf;

/// Bundle identifier shared with `tauri.conf.json`.
#[allow(dead_code)]
const APP_ID: &str = "com.lighthouse.taskboard";
/// Argument that tells a fresh process to start without showing the window.
pub const BACKGROUND_ARG: &str = "--background";

/// Windows "Run" key value name.
#[allow(dead_code)]
const WINDOWS_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[allow(dead_code)]
const WINDOWS_RUN_VALUE: &str = "LighthouseTaskBoard";

/// Returns whether the app is registered to start at login.
pub fn is_enabled() -> bool {
    #[cfg(target_os = "macos")]
    {
        launch_agent_path().is_some_and(|path| path.exists())
    }
    #[cfg(target_os = "windows")]
    {
        windows_run_value().is_some()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        desktop_entry_path().is_some_and(|path| path.exists())
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        false
    }
}

/// Registers or unregisters the app for the next login.
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        set_enabled_macos(enabled)
    }
    #[cfg(target_os = "windows")]
    {
        set_enabled_windows(enabled)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        set_enabled_linux(enabled)
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = enabled;
        Err("当前平台不支持登录自启".to_string())
    }
}

fn current_exe_string() -> Result<String, String> {
    std::env::current_exe()
        .map(|path| path.display().to_string())
        .map_err(|error| format!("无法定位当前可执行文件：{error}"))
}

#[allow(dead_code)]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// XML-escapes a value embedded in a plist string element.
#[allow(dead_code)]
fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// LaunchAgent that starts the app hidden at the next login.
#[allow(dead_code)]
fn plist_contents(program: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{program}</string>
    <string>{arg}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>ProcessType</key>
  <string>Interactive</string>
</dict>
</plist>
"#,
        label = xml_escape(APP_ID),
        program = xml_escape(program),
        arg = BACKGROUND_ARG,
    )
}

/// XDG autostart entry used on Linux desktops.
#[allow(dead_code)]
fn desktop_entry(program: &str) -> String {
    format!(
        r#"[Desktop Entry]
Type=Application
Name=Lighthouse Task Board
Comment=本地任务看板（后台常驻）
Exec="{program}" {BACKGROUND_ARG}
Terminal=false
X-GNOME-Autostart-enabled=true
"#
    )
}

/// Command line stored in the Windows `Run` registry value.
#[allow(dead_code)]
fn windows_run_command(program: &str) -> String {
    format!("\"{program}\" {BACKGROUND_ARG}")
}

#[cfg(target_os = "macos")]
fn launch_agent_path() -> Option<PathBuf> {
    home_dir().map(|home| {
        home.join("Library")
            .join("LaunchAgents")
            .join(format!("{APP_ID}.plist"))
    })
}

#[cfg(all(unix, not(target_os = "macos")))]
fn desktop_entry_path() -> Option<PathBuf> {
    home_dir().map(|home| {
        home.join(".config")
            .join("autostart")
            .join("lighthouse-task-board.desktop")
    })
}

#[cfg(target_os = "macos")]
fn set_enabled_macos(enabled: bool) -> Result<(), String> {
    let path = launch_agent_path().ok_or("无法确定用户主目录（HOME 未设置）")?;
    if enabled {
        let program = current_exe_string()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|error| format!("无法创建 LaunchAgents 目录：{error}"))?;
        }
        std::fs::write(&path, plist_contents(&program))
            .map_err(|error| format!("无法写入登录项：{error}"))?;
    } else if path.exists() {
        std::fs::remove_file(&path).map_err(|error| format!("无法删除登录项：{error}"))?;
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn set_enabled_linux(enabled: bool) -> Result<(), String> {
    let path = desktop_entry_path().ok_or("无法确定用户主目录（HOME 未设置）")?;
    if enabled {
        let program = current_exe_string()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|error| format!("无法创建 autostart 目录：{error}"))?;
        }
        std::fs::write(&path, desktop_entry(&program))
            .map_err(|error| format!("无法写入自启项：{error}"))?;
    } else if path.exists() {
        std::fs::remove_file(&path).map_err(|error| format!("无法删除自启项：{error}"))?;
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn windows_run_value() -> Option<String> {
    let output = std::process::Command::new("reg")
        .args(["query", WINDOWS_RUN_KEY, "/v", WINDOWS_RUN_VALUE])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(target_os = "windows")]
fn set_enabled_windows(enabled: bool) -> Result<(), String> {
    let output = if enabled {
        let value = windows_run_command(&current_exe_string()?);
        std::process::Command::new("reg")
            .args([
                "add",
                WINDOWS_RUN_KEY,
                "/v",
                WINDOWS_RUN_VALUE,
                "/t",
                "REG_SZ",
                "/d",
                &value,
                "/f",
            ])
            .output()
    } else {
        if windows_run_value().is_none() {
            return Ok(());
        }
        std::process::Command::new("reg")
            .args(["delete", WINDOWS_RUN_KEY, "/v", WINDOWS_RUN_VALUE, "/f"])
            .output()
    }
    .map_err(|error| format!("无法运行 reg.exe：{error}"))?;

    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "reg.exe 执行失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_starts_the_app_in_background() {
        let plist = plist_contents(
            "/Applications/Lighthouse Task Board.app/Contents/MacOS/lighthouse-task-board",
        );
        assert!(plist.contains("<string>--background</string>"));
        assert!(
            plist.contains(
                "<string>/Applications/Lighthouse Task Board.app/Contents/MacOS/lighthouse-task-board</string>"
            )
        );
        assert!(plist.contains("<key>RunAtLoad</key>"));
        assert!(plist.contains(APP_ID));
    }

    #[test]
    fn plist_escapes_xml_special_characters() {
        let plist = plist_contents("/tmp/a & b/<app>");
        assert!(plist.contains("/tmp/a &amp; b/&lt;app&gt;"));
        assert!(!plist.contains("/tmp/a & b/<app>"));
    }

    #[test]
    fn desktop_entry_quotes_the_program_path() {
        let entry = desktop_entry("/opt/Lighthouse Task Board/lighthouse-task-board");
        assert!(
            entry
                .contains("Exec=\"/opt/Lighthouse Task Board/lighthouse-task-board\" --background")
        );
        assert!(entry.contains("X-GNOME-Autostart-enabled=true"));
    }

    #[test]
    fn windows_run_value_quotes_program_and_flag() {
        assert_eq!(
            windows_run_command(
                r"C:\Program Files\Lighthouse Task Board\lighthouse-task-board.exe"
            ),
            "\"C:\\Program Files\\Lighthouse Task Board\\lighthouse-task-board.exe\" --background"
        );
    }
}
