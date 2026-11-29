//! Process-wide structured logging.
//!
//! Every backend process writes tracing fields to stderr and to a daily file
//! under `<data_dir>/logs`. Files older than [`RETENTION_DAYS`] are removed
//! when a new day's file is opened, so the desktop app and the standalone
//! server get the same retention behaviour without a scheduler.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use time::{Date, OffsetDateTime};
use tracing_subscriber::{
    EnvFilter,
    fmt::{MakeWriter, layer},
    layer::SubscriberExt,
    util::SubscriberInitExt,
};

/// How many daily files are kept, including today's.
pub const RETENTION_DAYS: i64 = 7;

/// Prefix shared by every daily log file.
const LOG_PREFIX: &str = "lighthouse-task-board";

/// Writer that opens one file per UTC day and prunes expired files.
#[derive(Clone, Debug)]
pub struct DailyFileWriter {
    dir: Arc<PathBuf>,
    current: Arc<Mutex<Option<DailyFile>>>,
}

#[derive(Debug)]
struct DailyFile {
    /// `YYYY-MM-DD` for the day this file belongs to.
    date: String,
    file: File,
}

impl DailyFileWriter {
    /// Creates a writer rooted at `dir`; the directory is created on first use.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: Arc::new(dir.into()),
            current: Arc::new(Mutex::new(None)),
        }
    }

    /// Returns the directory that receives the daily files.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn write_bytes(&self, bytes: &[u8]) -> io::Result<usize> {
        let today = OffsetDateTime::now_utc().date();
        let key = date_key(today);
        let mut current = self
            .current
            .lock()
            .map_err(|_| io::Error::other("log writer lock poisoned"))?;

        let rotate = current.as_ref().is_none_or(|file| file.date != key);
        if rotate {
            fs::create_dir_all(self.dir.as_ref())?;
            prune_old_logs(&self.dir, today);
            let file = open_log_file(&self.dir.join(format!("{LOG_PREFIX}-{key}.log")))?;
            *current = Some(DailyFile { date: key, file });
        }

        let file = current
            .as_mut()
            .ok_or_else(|| io::Error::other("log file was not opened"))?;
        file.file.write_all(bytes)?;
        Ok(bytes.len())
    }
}

impl<'a> MakeWriter<'a> for DailyFileWriter {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

impl Write for DailyFileWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_bytes(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut current = self
            .current
            .lock()
            .map_err(|_| io::Error::other("log writer lock poisoned"))?;
        match current.as_mut() {
            Some(file) => file.file.flush(),
            None => Ok(()),
        }
    }
}

/// Installs the process-wide stderr + daily-file subscriber.
///
/// `default_filter` is used when `RUST_LOG` is absent. Callers should treat a
/// failure as non-fatal: the application can still run without file logging.
pub fn init_logging(data_dir: &Path, default_filter: &str) -> io::Result<()> {
    let logs = data_dir.join("logs");
    // Keep stderr logging available even when the log directory cannot be
    // created (for example a read-only app-data directory).
    let dir_error = fs::create_dir_all(&logs).err();
    let writer = DailyFileWriter::new(logs);
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter));

    let initialized = tracing_subscriber::registry()
        .with(filter)
        .with(layer().with_writer(io::stderr).with_target(true))
        .with(
            layer()
                .with_writer(writer)
                .with_target(true)
                .with_ansi(false),
        )
        .try_init()
        .map_err(|error| io::Error::other(error.to_string()));

    if let Some(error) = dir_error {
        eprintln!("file logging is unavailable: {error}");
    }
    initialized
}

/// Formats a `time::Date` as `YYYY-MM-DD`.
pub fn date_key(date: Date) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

/// Parses a `YYYY-MM-DD` date from a daily log filename component.
fn parse_date(value: &str) -> Option<Date> {
    let mut parts = value.split('-');
    let year = parts.next()?.parse::<i32>().ok()?;
    let month = parts.next()?.parse::<u8>().ok()?;
    let day = parts.next()?.parse::<u8>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let month = time::Month::try_from(month).ok()?;
    Date::from_calendar_date(year, month, day).ok()
}

/// Removes log files older than the retention window.
pub fn prune_old_logs(dir: &Path, today: Date) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let cutoff = today - time::Duration::days(RETENTION_DAYS - 1);

    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(date) = name
            .strip_prefix(&format!("{LOG_PREFIX}-"))
            .and_then(|name| name.strip_suffix(".log"))
            .and_then(parse_date)
        else {
            continue;
        };
        if date < cutoff {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn open_log_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u8, day: u8) -> Date {
        Date::from_calendar_date(year, time::Month::try_from(month).expect("month"), day)
            .expect("date")
    }

    #[test]
    fn writes_to_a_daily_file() {
        let temp = tempfile::tempdir().expect("temp dir");
        let mut writer = DailyFileWriter::new(temp.path());
        writer.write_all(b"hello log\n").expect("write");
        writer.flush().expect("flush");

        let key = date_key(OffsetDateTime::now_utc().date());
        let path = temp.path().join(format!("{LOG_PREFIX}-{key}.log"));
        assert_eq!(fs::read_to_string(path).expect("read log"), "hello log\n");
    }

    #[test]
    fn prunes_logs_older_than_the_retention_window() {
        let temp = tempfile::tempdir().expect("temp dir");
        let today = date(2026, 11, 29);
        let old = temp.path().join(format!("{LOG_PREFIX}-2026-11-01.log"));
        let edge = temp.path().join(format!("{LOG_PREFIX}-2026-11-23.log"));
        let current = temp.path().join(format!("{LOG_PREFIX}-2026-11-29.log"));
        for path in [&old, &edge, &current] {
            fs::write(path, "line\n").expect("write log");
        }
        fs::write(temp.path().join("unrelated.log"), "keep\n").expect("write unrelated");

        prune_old_logs(temp.path(), today);

        assert!(!old.exists(), "logs older than seven days are removed");
        assert!(edge.exists(), "the seventh day is still inside the window");
        assert!(current.exists());
        assert!(temp.path().join("unrelated.log").exists());
    }

    #[test]
    fn formats_and_parses_dates() {
        let value = date(2026, 1, 5);
        assert_eq!(date_key(value), "2026-01-05");
        assert_eq!(parse_date("2026-01-05"), Some(value));
        assert_eq!(parse_date("2026-13-05"), None);
    }
}
