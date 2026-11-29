//! Locating and executing the local `claude` CLI.
//!
//! A Tauri app launched from a GUI inherits a narrow `PATH`, so the resolved
//! absolute path is persisted on the agent row instead of being looked up at
//! run time. An explicitly configured path is used as given (after
//! canonicalization); automatic resolution only fills an empty slot.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use serde_json::Value;
use tokio::process::Command;

use crate::modules::agents::dto::{ProbeResult, TestResult};

/// The probe must answer quickly so the settings page never hangs.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Upper bound for the user-triggered test call.
const TEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Minimal prompt used by the connection test.
const TEST_PROMPT: &str = "Reply with exactly: ok";

/// Longest output kept for the test result.
const OUTPUT_LIMIT: usize = 4_000;

/// Absolute install locations checked when no explicit path is configured.
const COMMON_ABSOLUTE: [&str; 4] = [
    "/usr/local/bin/claude",
    "/opt/homebrew/bin/claude",
    "/opt/local/bin/claude",
    "/usr/bin/claude",
];

/// Install locations relative to the user's home directory.
const COMMON_IN_HOME: [&str; 4] = [
    ".local/bin/claude",
    ".claude/local/claude",
    ".bun/bin/claude",
    ".npm-global/bin/claude",
];

/// Returns the executable names to look for on `PATH`.
fn binary_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["claude.exe", "claude.cmd", "claude.bat", "claude"]
    } else {
        &["claude"]
    }
}

/// Returns the user's home directory from the environment.
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Expands a leading `~` using the current user's home directory.
pub(crate) fn expand_path(raw: &str) -> PathBuf {
    if raw == "~" {
        return home_dir().unwrap_or_else(|| PathBuf::from(raw));
    }
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

/// Returns the canonical path when `path` points at an existing executable.
///
/// A file without an execute bit is not a usable CLI: reporting it as
/// installed would let the settings page succeed while every run fails at
/// spawn time.
pub(crate) async fn existing_binary(path: &Path) -> Option<PathBuf> {
    let metadata = tokio::fs::metadata(path).await.ok()?;
    if !metadata.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    tokio::fs::canonicalize(path).await.ok()
}

/// Resolves the CLI from `PATH` and the common install locations.
pub(crate) async fn resolve_binary() -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH").unwrap_or_default();
    for directory in std::env::split_paths(&path_env) {
        for name in binary_names() {
            if let Some(found) = existing_binary(&directory.join(name)).await {
                return Some(found);
            }
        }
    }

    for candidate in COMMON_ABSOLUTE {
        if let Some(found) = existing_binary(Path::new(candidate)).await {
            return Some(found);
        }
    }

    if let Some(home) = home_dir() {
        for relative in COMMON_IN_HOME {
            if let Some(found) = existing_binary(&home.join(relative)).await {
                return Some(found);
            }
        }
    }

    None
}

/// Converts a path to a storable UTF-8 string.
pub(crate) fn path_to_string(path: &Path) -> Option<String> {
    path.to_str().map(str::to_owned)
}

/// Runs `claude --version` with the probe timeout.
pub(crate) async fn probe_version(path: &Path) -> ProbeResult {
    let display = path_to_string(path);
    let mut command = Command::new(path);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            tracing::debug!(%error, path = %path.display(), "failed to spawn CLI probe");
            return probe_failure(display, "spawn_failed");
        }
    };

    match tokio::time::timeout(PROBE_TIMEOUT, child.wait_with_output()).await {
        Err(_) => probe_failure(display, "timeout"),
        Ok(Err(error)) => {
            tracing::debug!(%error, path = %path.display(), "failed to read CLI probe output");
            probe_failure(display, "spawn_failed")
        }
        Ok(Ok(output)) if output.status.success() => {
            let text = if output.stdout.is_empty() {
                String::from_utf8_lossy(&output.stderr).into_owned()
            } else {
                String::from_utf8_lossy(&output.stdout).into_owned()
            };
            ProbeResult {
                installed: true,
                path: display,
                version: parse_version(&text),
                error: None,
            }
        }
        Ok(Ok(_)) => probe_failure(display, "exit_status"),
    }
}

fn probe_failure(path: Option<String>, error: &str) -> ProbeResult {
    ProbeResult {
        installed: false,
        path,
        version: None,
        error: Some(error.to_owned()),
    }
}

/// Extracts a version token from `--version` output.
///
/// The CLI prints `2.1.332 (Claude Code)` today; older wrappers print a plain
/// line, which is returned as-is. Wrappers may print a warning before the
/// version, so every line is checked before falling back to the first one.
fn parse_version(text: &str) -> Option<String> {
    let mut first_line = None;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if first_line.is_none() {
            first_line = Some(line);
        }
        if let Some(version) = line.split_whitespace().find_map(version_token) {
            return Some(version.to_owned());
        }
    }
    first_line.map(str::to_owned)
}

/// Returns `word` as a version-looking token (`1.2.3`) after trimming
/// surrounding punctuation.
fn version_token(word: &str) -> Option<&str> {
    let token =
        word.trim_matches(|character: char| !character.is_ascii_digit() && character != '.');
    (token.contains('.')
        && token.contains(|character: char| character.is_ascii_digit())
        && token
            .chars()
            .all(|character| character.is_ascii_digit() || character == '.'))
    .then_some(token)
}

/// Runs a minimal, budget-capped call so a user can verify the connection.
///
/// This costs a fraction of a cent; the settings page warns before calling it.
pub(crate) async fn run_test(path: &Path, model: Option<&str>, repo_path: &str) -> TestResult {
    let started = Instant::now();

    let repo = match tokio::fs::canonicalize(repo_path).await {
        Ok(repo) => repo,
        Err(_) => return test_failure("repo_unavailable", None, started),
    };
    if !tokio::fs::metadata(&repo)
        .await
        .map(|metadata| metadata.is_dir())
        .unwrap_or(false)
    {
        return test_failure("repo_unavailable", None, started);
    }

    let mut command = Command::new(path);
    command
        .arg("-p")
        .arg(TEST_PROMPT)
        .arg("--output-format")
        .arg("json")
        .arg("--max-turns")
        .arg("1")
        .arg("--max-budget-usd")
        .arg("0.01")
        .arg("--permission-mode")
        .arg("plan")
        .current_dir(&repo)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(model) = model {
        command.arg("--model").arg(model);
    }

    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            tracing::debug!(%error, path = %path.display(), "failed to spawn CLI test");
            return test_failure("spawn_failed", None, started);
        }
    };

    match tokio::time::timeout(TEST_TIMEOUT, child.wait_with_output()).await {
        Err(_) => test_failure("timeout", None, started),
        Ok(Err(error)) => {
            tracing::debug!(%error, path = %path.display(), "failed to read CLI test output");
            test_failure("spawn_failed", None, started)
        }
        Ok(Ok(output)) => {
            let elapsed = duration_ms(started);
            let parsed = parse_result(&output.stdout);
            let text = parsed
                .result
                .clone()
                .or_else(|| non_empty(&output.stdout))
                .or_else(|| non_empty(&output.stderr))
                .map(truncate);

            let mut ok = output.status.success() && !parsed.is_error;
            let mut error = if output.status.success() {
                if parsed.is_error {
                    Some("cli_error".to_owned())
                } else {
                    None
                }
            } else {
                Some("exit_status".to_owned())
            };

            if ok && text.is_none() {
                ok = false;
                error = Some("invalid_output".to_owned());
            }

            TestResult {
                ok,
                output: text,
                cost_usd: parsed.cost_usd,
                duration_ms: Some(parsed.duration_ms.unwrap_or(elapsed)),
                error,
            }
        }
    }
}

fn test_failure(error: &str, output: Option<String>, started: Instant) -> TestResult {
    TestResult {
        ok: false,
        output,
        cost_usd: None,
        duration_ms: Some(duration_ms(started)),
        error: Some(error.to_owned()),
    }
}

fn duration_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn non_empty(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        None
    } else {
        let text = String::from_utf8_lossy(bytes).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }
}

fn truncate(text: String) -> String {
    if text.chars().count() <= OUTPUT_LIMIT {
        return text;
    }
    let mut shortened = text.chars().take(OUTPUT_LIMIT).collect::<String>();
    shortened.push('…');
    shortened
}

/// The useful fields of a `--output-format json` result.
#[derive(Debug, Default)]
struct ParsedResult {
    result: Option<String>,
    cost_usd: Option<f64>,
    is_error: bool,
    duration_ms: Option<u64>,
}

/// Parses the CLI's JSON output.
///
/// `--output-format json` returns a single object in some versions and an
/// event array in others (2.1.332 does the latter); both are accepted.
fn parse_result(stdout: &[u8]) -> ParsedResult {
    let Ok(value) = serde_json::from_slice::<Value>(stdout) else {
        return ParsedResult::default();
    };

    let event = match &value {
        Value::Array(events) => events
            .iter()
            .rev()
            .find(|event| event.get("type").and_then(Value::as_str) == Some("result")),
        Value::Object(_) => Some(&value),
        _ => None,
    };
    let Some(event) = event else {
        return ParsedResult::default();
    };

    ParsedResult {
        result: event
            .get("result")
            .and_then(Value::as_str)
            .map(str::to_owned),
        cost_usd: event
            .get("total_cost_usd")
            .or_else(|| event.get("cost_usd"))
            .and_then(Value::as_f64),
        is_error: event
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        duration_ms: event.get("duration_ms").and_then(Value::as_u64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_version_from_typical_output() {
        assert_eq!(
            parse_version("2.1.332 (Claude Code)"),
            Some("2.1.332".into())
        );
        assert_eq!(parse_version("claude v1.0.0\n"), Some("1.0.0".into()));
        assert_eq!(parse_version("\n\n"), None);
    }

    #[test]
    fn skips_warning_lines_before_the_version() {
        assert_eq!(
            parse_version("warning: legacy wrapper detected\n2.1.332 (Claude Code)"),
            Some("2.1.332".into())
        );
    }

    #[test]
    fn parses_single_and_array_json_results() {
        let single = br#"{"type":"result","is_error":false,"result":"ok","total_cost_usd":0.0021,"duration_ms":900}"#;
        let parsed = parse_result(single);
        assert_eq!(parsed.result.as_deref(), Some("ok"));
        assert_eq!(parsed.cost_usd, Some(0.0021));
        assert!(!parsed.is_error);
        assert_eq!(parsed.duration_ms, Some(900));

        let array = br#"[
            {"type":"system","subtype":"init"},
            {"type":"result","subtype":"success","is_error":false,"result":"hello","total_cost_usd":0.01}
        ]"#;
        let parsed = parse_result(array);
        assert_eq!(parsed.result.as_deref(), Some("hello"));
        assert_eq!(parsed.cost_usd, Some(0.01));
    }

    #[test]
    fn flags_error_results_and_malformed_output() {
        let parsed = parse_result(br#"{"type":"result","is_error":true,"result":"boom"}"#);
        assert!(parsed.is_error);
        assert!(parse_result(b"not json").result.is_none());
    }
}
