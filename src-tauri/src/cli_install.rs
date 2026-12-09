use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const CLI_NAME: &str = if cfg!(windows) { "tb.exe" } else { "tb" };

/// Copies the CLI that ships next to the app into a stable per-user directory.
///
/// The bundled sidecar lives inside the install location, which is not on
/// `PATH` and may be read-only. Agents need a path they can keep using across
/// app upgrades, so the copy is refreshed on every start.
pub fn install(app_data_dir: &Path) -> io::Result<PathBuf> {
    let source = sidecar_path()?;
    let bin_dir = app_data_dir.join("bin");
    let destination = bin_dir.join(CLI_NAME);
    fs::create_dir_all(&bin_dir)?;
    copy_if_changed(&source, &destination)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&destination, fs::Permissions::from_mode(0o755));
        if let Err(error) = link_user_bin(&destination) {
            tracing::warn!(%error, "failed to link the tb CLI into ~/.local/bin");
        }
    }

    #[cfg(windows)]
    if let Err(error) = add_to_user_path(&bin_dir) {
        tracing::warn!(%error, "failed to add the tb CLI directory to the user PATH");
    }

    Ok(destination)
}

fn sidecar_path() -> io::Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let bundled = executable.with_file_name(CLI_NAME);
    if bundled.is_file() {
        return Ok(bundled);
    }

    #[cfg(debug_assertions)]
    {
        if let Some(path) = dev_sidecar_path() {
            return Ok(path);
        }
    }

    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("bundled CLI not found next to {}", executable.display()),
    ))
}

#[cfg(debug_assertions)]
fn dev_sidecar_path() -> Option<PathBuf> {
    let manifest = Path::new(option_env!("CARGO_MANIFEST_DIR")?);
    let mut candidates: Vec<PathBuf> = fs::read_dir(manifest.join("binaries"))
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("tb-"))
        })
        .collect();
    candidates.sort();
    candidates.pop()
}

fn copy_if_changed(source: &Path, destination: &Path) -> io::Result<bool> {
    if same_contents(source, destination)? {
        return Ok(false);
    }

    // Write beside the destination and rename, so a crash cannot leave a
    // truncated executable in place.
    let temporary = destination.with_extension(format!("{}.tmp", std::process::id()));
    fs::copy(source, &temporary)?;
    match fs::rename(&temporary, destination) {
        Ok(()) => Ok(true),
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            if destination.is_file() {
                // Windows keeps the old executable locked while an agent runs
                // it. Keep that copy and refresh it on the next start.
                tracing::warn!(
                    %error,
                    path = %destination.display(),
                    "could not replace the tb CLI; keeping the previous copy"
                );
                Ok(false)
            } else {
                Err(error)
            }
        }
    }
}

fn same_contents(source: &Path, destination: &Path) -> io::Result<bool> {
    let Ok(source_meta) = fs::metadata(source) else {
        return Ok(false);
    };
    let Ok(destination_meta) = fs::metadata(destination) else {
        return Ok(false);
    };
    if source_meta.len() != destination_meta.len() {
        return Ok(false);
    }
    Ok(fs::read(source)? == fs::read(destination)?)
}

#[cfg(unix)]
fn link_user_bin(destination: &Path) -> io::Result<()> {
    let mut directories = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        directories.push(PathBuf::from(home).join(".local").join("bin"));
    }
    // /usr/local/bin is on the default macOS PATH, and Homebrew setups make
    // it (Intel) or /opt/homebrew/bin (Apple Silicon) writable for the user.
    if cfg!(target_os = "macos") {
        directories.push(PathBuf::from("/usr/local/bin"));
        directories.push(PathBuf::from("/opt/homebrew/bin"));
    }

    let mut linked = false;
    let mut last_error = None;
    for directory in directories {
        match link_into(&directory, destination) {
            Ok(created) => linked |= created,
            Err(error) => last_error = Some(error),
        }
    }
    match (linked, last_error) {
        (true, _) => Ok(()),
        (false, Some(error)) => Err(error),
        (false, None) => Ok(()),
    }
}

#[cfg(unix)]
fn link_into(directory: &Path, destination: &Path) -> io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;

    if directory.exists() {
        let mode = fs::metadata(directory)?.permissions().mode();
        if mode & 0o200 == 0 {
            return Ok(false);
        }
    } else {
        fs::create_dir_all(directory)?;
    }

    let link = directory.join("tb");
    match fs::symlink_metadata(&link) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            std::os::unix::fs::symlink(destination, &link)?;
            Ok(true)
        }
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn add_to_user_path(directory: &Path) -> io::Result<()> {
    use std::borrow::Cow;

    use winreg::{
        RegKey, RegValue,
        enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ},
    };

    let current_user = RegKey::predef(HKEY_CURRENT_USER);
    let environment = current_user
        .open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)
        .or_else(|_| {
            current_user
                .create_subkey("Environment")
                .map(|(key, _)| key)
        })?;
    let current: String = environment.get_value("Path").unwrap_or_default();
    let directory = directory.to_string_lossy();
    if path_contains(&current, &directory) {
        return Ok(());
    }

    let mut updated = current.trim_end_matches(';').to_string();
    if !updated.is_empty() {
        updated.push(';');
    }
    updated.push_str(&directory);

    let mut bytes = Vec::with_capacity((updated.len() + 1) * 2);
    for unit in updated.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    environment.set_raw_value(
        "Path",
        &RegValue {
            bytes: Cow::Owned(bytes),
            vtype: REG_EXPAND_SZ,
        },
    )?;
    broadcast_environment_change();
    Ok(())
}

#[cfg(windows)]
fn path_contains(path: &str, directory: &str) -> bool {
    fn normalize(value: &str) -> String {
        value
            .trim()
            .trim_matches('"')
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    }

    let wanted = normalize(directory);
    !wanted.is_empty() && path.split(';').any(|entry| normalize(entry) == wanted)
}

#[cfg(windows)]
fn broadcast_environment_change() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };

    let mut result = 0usize;
    let parameter: Vec<u16> = "Environment\0".encode_utf16().collect();
    // SAFETY: SendMessageTimeoutW only reads the NUL-terminated string during
    // the call, and `parameter` outlives it.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            parameter.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            1_000,
            &mut result,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_only_when_contents_change() {
        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("source");
        let destination = directory.path().join("destination");
        fs::write(&source, b"one").expect("write source");
        assert!(copy_if_changed(&source, &destination).expect("first copy"));
        assert!(!copy_if_changed(&source, &destination).expect("unchanged copy"));
        fs::write(&source, b"two").expect("rewrite source");
        assert!(copy_if_changed(&source, &destination).expect("second copy"));
        assert_eq!(fs::read(&destination).expect("read destination"), b"two");
    }

    #[cfg(windows)]
    #[test]
    fn matches_path_entries_case_insensitively() {
        let path = r"C:\Windows;%APPDATA%\com.lighthouse.taskboard\bin;";
        assert!(path_contains(
            path,
            r"%APPDATA%\com.lighthouse.taskboard\bin"
        ));
        assert!(path_contains(
            path,
            r"%appdata%\com.lighthouse.taskboard\bin"
        ));
        assert!(!path_contains(path, r"%APPDATA%\other\bin"));
    }
}
