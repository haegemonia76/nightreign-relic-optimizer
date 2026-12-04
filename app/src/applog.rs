//! The app's own log file, `nr-app.log` in the config directory (next to
//! `weights.toml` and `mod-ack.toml`).
//!
//! Lines look like `2026-12-04T19:17:28Z INFO <message>`. The file is
//! append-only and size-capped: once it exceeds [`MAX_BYTES`] it is renamed to
//! `nr-app.log.1` (replacing an older one) and a fresh file starts. Logging is
//! best effort: it never panics, blocks only for one small write and drops
//! what it cannot write. Nothing is logged until [`init`] is called, so tests
//! and the terminal-only subcommands stay silent.

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// File name inside the config directory.
pub const FILE_NAME: &str = "nr-app.log";

/// Size above which the file is rotated.
pub const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Most bytes read from the end of the file for [`tail`].
const TAIL_WINDOW: u64 = 64 * 1024;

/// Severity of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Normal event.
    Info,
    /// Something was refused or went wrong, the app carries on.
    Warn,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
        }
    }
}

/// `<unix secs> <level> <message>` as one line, no trailing newline. Line
/// breaks in `message` are escaped so a record stays on one line.
pub fn format_line(unix_secs: u64, level: Level, message: &str) -> String {
    format!(
        "{} {} {}",
        crate::ack::rfc3339_utc(unix_secs),
        level.as_str(),
        message.replace('\r', "\\r").replace('\n', "\\n")
    )
}

/// The rotated file of `path`: `nr-app.log.1`.
pub fn rotated_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

/// A size-capped append-only line file.
#[derive(Debug, Clone)]
pub struct FileLog {
    path: PathBuf,
    max_bytes: u64,
}

impl FileLog {
    /// A log at `path` that rotates once it holds more than `max_bytes`.
    pub fn new(path: PathBuf, max_bytes: u64) -> Self {
        Self { path, max_bytes }
    }

    /// The file written to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends `line` and a newline, rotating first when the file is over
    /// the cap. Creates the directory and the file as needed; errors are
    /// ignored.
    pub fn append(&self, line: &str) {
        if let Some(dir) = self.path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if fs::metadata(&self.path).is_ok_and(|m| m.len() > self.max_bytes) {
            let rotated = rotated_path(&self.path);
            let _ = fs::remove_file(&rotated);
            let _ = fs::rename(&self.path, &rotated);
        }
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = f.write_all(format!("{line}\n").as_bytes());
        }
    }

    /// The last `n` lines of the current file (oldest first); empty when it
    /// cannot be read.
    pub fn tail(&self, n: usize) -> Vec<String> {
        let Ok(mut f) = fs::File::open(&self.path) else {
            return Vec::new();
        };
        let len = f.metadata().map_or(0, |m| m.len());
        let start = len.saturating_sub(TAIL_WINDOW);
        let mut bytes = Vec::new();
        if f.seek(SeekFrom::Start(start)).is_err() || f.read_to_end(&mut bytes).is_err() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&bytes);
        let mut lines: Vec<&str> = text.lines().collect();
        if start > 0 && !lines.is_empty() {
            // The window starts mid-line.
            lines.remove(0);
        }
        let from = lines.len().saturating_sub(n);
        lines[from..].iter().map(|l| (*l).to_owned()).collect()
    }
}

static GLOBAL: Mutex<Option<FileLog>> = Mutex::new(None);

fn with_global<T>(f: impl FnOnce(&FileLog) -> T) -> Option<T> {
    let guard = GLOBAL.lock().unwrap_or_else(|p| p.into_inner());
    guard.as_ref().map(f)
}

/// Starts logging to `path` (`None` keeps logging off).
pub fn init(path: Option<PathBuf>) {
    let mut guard = GLOBAL.lock().unwrap_or_else(|p| p.into_inner());
    *guard = path.map(|p| FileLog::new(p, MAX_BYTES));
}

/// Writes one line at `level` (does nothing before [`init`]).
pub fn log(level: Level, message: &str) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let line = format_line(secs, level, message);
    let _ = with_global(|l| l.append(&line));
}

/// Logs an informational line.
pub fn info(message: &str) {
    log(Level::Info, message);
}

/// Logs a warning line.
pub fn warn(message: &str) {
    log(Level::Warn, message);
}

/// Prints `message` to the console (stderr) and logs it.
pub fn say(message: &str) {
    eprintln!("{message}");
    info(message);
}

/// The log file in use, when logging is on.
pub fn path() -> Option<PathBuf> {
    with_global(|l| l.path().to_path_buf())
}

/// The last `n` lines of the log (empty when logging is off).
pub fn tail(n: usize) -> Vec<String> {
    with_global(|l| l.tail(n)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_shape_is_timestamp_level_message() {
        assert_eq!(
            format_line(1_796_385_845, Level::Info, "hello"),
            "2026-12-04T12:04:05Z INFO hello"
        );
        assert_eq!(
            format_line(0, Level::Warn, "a\nb\r"),
            "1970-01-01T00:00:00Z WARN a\\nb\\r"
        );
    }

    #[test]
    fn appends_lines_and_creates_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let log = FileLog::new(dir.path().join("cfg").join(FILE_NAME), 1024);
        log.append("one");
        log.append("two");
        assert_eq!(
            fs::read_to_string(log.path()).unwrap(),
            "one\ntwo\n",
            "append mode keeps earlier lines"
        );
    }

    #[test]
    fn rotates_once_over_the_cap_and_replaces_the_old_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let log = FileLog::new(path.clone(), 20);
        log.append("first line that is long enough to pass the cap");
        // Over the cap: the next append starts a new file.
        log.append("second");
        assert_eq!(fs::read_to_string(&path).unwrap(), "second\n");
        let rotated = rotated_path(&path);
        assert_eq!(rotated.file_name().unwrap(), "nr-app.log.1");
        assert_eq!(
            fs::read_to_string(&rotated).unwrap(),
            "first line that is long enough to pass the cap\n"
        );
        // A second rotation replaces nr-app.log.1.
        log.append("third line that is long enough to pass the cap too");
        log.append("fourth");
        assert_eq!(fs::read_to_string(&path).unwrap(), "fourth\n");
        assert_eq!(
            fs::read_to_string(&rotated).unwrap(),
            "second\nthird line that is long enough to pass the cap too\n"
        );
    }

    #[test]
    fn stays_one_file_under_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let log = FileLog::new(path.clone(), MAX_BYTES);
        for i in 0..50 {
            log.append(&format!("line {i}"));
        }
        assert!(!rotated_path(&path).exists());
    }

    #[test]
    fn tail_returns_the_last_lines_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let log = FileLog::new(dir.path().join(FILE_NAME), MAX_BYTES);
        assert!(log.tail(3).is_empty(), "missing file");
        for i in 0..30 {
            log.append(&format!("line {i}"));
        }
        assert_eq!(log.tail(3), ["line 27", "line 28", "line 29"]);
        assert_eq!(log.tail(100).len(), 30);
    }

    #[test]
    fn tail_drops_a_line_cut_by_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let log = FileLog::new(dir.path().join(FILE_NAME), 10 * TAIL_WINDOW);
        let long = "x".repeat(1000);
        for i in 0..200 {
            log.append(&format!("{i:03} {long}"));
        }
        let tail = log.tail(1000);
        assert!(tail.len() < 200);
        assert!(
            tail.iter().all(|l| l.len() == 1004),
            "every returned line is whole"
        );
        assert!(tail.last().unwrap().starts_with("199 "));
    }
}
