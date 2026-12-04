//! Minimal append-only file log for the mod.
//!
//! The mod runs inside the game process, so logging must never panic, never
//! block for long and never report errors to the caller: a failed write is
//! dropped. The file is `nr-mod.log`, next to the DLL. Formatting is pure and
//! platform independent so it is unit-tested on the host.

use std::fs::OpenOptions;
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// File name of the log, created next to the DLL.
pub const LOG_FILE_NAME: &str = "nr-mod.log";

/// Path of the DLL being logged for, set once by the entry point.
static DLL_PATH: OnceLock<PathBuf> = OnceLock::new();

/// Severity of a log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Normal lifecycle event.
    Info,
    /// Something was refused or failed, the mod stays inert or degraded.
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

/// Records the path of the DLL; later calls are ignored (first path wins).
pub fn set_dll_path(path: PathBuf) {
    let _ = DLL_PATH.set(path);
}

/// The path recorded by [`set_dll_path`], if any.
pub fn dll_path() -> Option<&'static Path> {
    DLL_PATH.get().map(PathBuf::as_path)
}

/// The log file next to a DLL: same directory, fixed name [`LOG_FILE_NAME`].
pub fn log_path_for(dll_path: &Path) -> PathBuf {
    dll_path.with_file_name(LOG_FILE_NAME)
}

/// Formats Unix seconds as `YYYY-MM-DDThh:mm:ssZ` (UTC, proleptic Gregorian).
pub fn format_timestamp(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

/// Builds one log line (no trailing newline). Line breaks in `message` are
/// escaped so a record always stays on a single line.
pub fn format_line(
    unix_secs: u64,
    level: Level,
    pid: u32,
    module: Option<&Path>,
    message: &str,
) -> String {
    let module = module.map_or_else(|| "?".to_owned(), |p| p.display().to_string());
    let message = message.replace('\r', "\\r").replace('\n', "\\n");
    format!(
        "{} {} nr-mod {} pid={} module={} {}",
        format_timestamp(unix_secs),
        level.as_str(),
        env!("CARGO_PKG_VERSION"),
        pid,
        module,
        message
    )
}

/// Appends one line to the log next to the DLL. Does nothing when the DLL path
/// is unknown. Never panics and ignores I/O errors.
pub fn log(level: Level, message: &str) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some(dll) = dll_path() else { return };
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let line = format_line(secs, level, std::process::id(), Some(dll), message);
        append_line(&log_path_for(dll), &line);
    }));
}

/// Logs an informational line (see [`log`]).
pub fn info(message: &str) {
    log(Level::Info, message);
}

/// Logs a warning line (see [`log`]).
pub fn warn(message: &str) {
    log(Level::Warn, message);
}

/// Appends `line` plus a newline to `path`, creating the file if needed.
/// Errors are ignored: logging must not affect the host process.
pub fn append_line(path: &Path, line: &str) {
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(format!("{line}\n").as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_epoch_and_known_dates() {
        assert_eq!(format_timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_timestamp(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_timestamp(1_796_385_845), "2026-12-04T12:04:05Z");
        assert_eq!(format_timestamp(4_102_444_799), "2099-12-31T23:59:59Z");
    }

    #[test]
    fn line_has_all_fields_on_one_line() {
        let line = format_line(
            0,
            Level::Info,
            42,
            Some(Path::new("C:\\mods\\nr_mod.dll")),
            "init a\nb",
        );
        assert_eq!(
            line,
            format!(
                "1970-01-01T00:00:00Z INFO nr-mod {} pid=42 module=C:\\mods\\nr_mod.dll init a\\nb",
                env!("CARGO_PKG_VERSION")
            )
        );
        assert!(!line.contains('\n'));
    }

    #[test]
    fn unknown_module_is_marked() {
        let line = format_line(0, Level::Warn, 1, None, "x");
        assert!(line.contains(" WARN ") && line.contains("module=? x"));
    }

    #[test]
    fn log_path_is_next_to_dll() {
        let p = log_path_for(Path::new("/a/b/nr_mod.dll"));
        assert_eq!(p, Path::new("/a/b").join(LOG_FILE_NAME));
    }

    #[test]
    fn append_accumulates_lines_and_survives_bad_path() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(LOG_FILE_NAME);
        append_line(&file, "one");
        append_line(&file, "two");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\ntwo\n");
        append_line(&dir.path().join("missing").join("x.log"), "dropped");
    }
}
