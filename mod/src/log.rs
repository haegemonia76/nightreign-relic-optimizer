//! Minimal append-only file log for the mod.
//!
//! The mod runs inside the game process, so logging must never panic, never
//! block for long and never report errors to the caller: a failed write is
//! dropped. The file is `nr-mod.log`, next to the DLL. Formatting is pure and
//! platform independent so it is unit-tested on the host.

use std::any::Any;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

/// An identical line is written at most once per this window.
pub const REPEAT_WINDOW: Duration = Duration::from_secs(60);

/// Most distinct messages the limiter remembers at once; further new messages
/// are written unlimited rather than tracked.
const MAX_TRACKED: usize = 256;

#[derive(Debug)]
struct Tracked {
    level: Level,
    since: Instant,
    suppressed: u32,
}

/// Collapses identical messages: the first is written, repeats inside
/// [`REPEAT_WINDOW`] are counted, and the next write after the window (of any
/// message) emits `<message> (repeated N times)` for the counted ones. Pure:
/// time is passed in.
#[derive(Debug, Default)]
pub struct RateLimiter {
    tracked: HashMap<String, Tracked>,
}

impl RateLimiter {
    /// New limiter that has seen nothing.
    pub fn new() -> Self {
        Self::default()
    }

    /// The lines to write now for `message` at `now`, in order: summaries of
    /// expired windows that suppressed repeats, then `message` itself unless it
    /// is a repeat inside its window.
    pub fn admit(&mut self, now: Instant, level: Level, message: &str) -> Vec<(Level, String)> {
        let mut out = Vec::new();
        let expired: Vec<String> = self
            .tracked
            .iter()
            .filter(|(_, t)| now.saturating_duration_since(t.since) >= REPEAT_WINDOW)
            .map(|(k, _)| k.clone())
            .collect();
        for key in expired {
            if let Some(t) = self.tracked.remove(&key)
                && t.suppressed > 0
            {
                out.push((t.level, format!("{key} (repeated {} times)", t.suppressed)));
            }
        }
        if let Some(t) = self.tracked.get_mut(message) {
            t.suppressed = t.suppressed.saturating_add(1);
            return out;
        }
        if self.tracked.len() < MAX_TRACKED {
            self.tracked.insert(
                message.to_owned(),
                Tracked {
                    level,
                    since: now,
                    suppressed: 0,
                },
            );
        }
        out.push((level, message.to_owned()));
        out
    }
}

static LIMITER: Mutex<Option<RateLimiter>> = Mutex::new(None);

/// Appends one line to the log next to the DLL. Identical lines are limited
/// by [`RateLimiter`]. Does nothing when the DLL path is unknown. Never panics
/// and ignores I/O errors.
pub fn log(level: Level, message: &str) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some(dll) = dll_path() else { return };
        let lines = match LIMITER.lock() {
            Ok(mut g) => {
                g.get_or_insert_with(RateLimiter::new)
                    .admit(Instant::now(), level, message)
            }
            Err(_) => vec![(level, message.to_owned())],
        };
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let path = log_path_for(dll);
        for (level, message) in lines {
            let line = format_line(secs, level, std::process::id(), Some(dll), &message);
            append_line(&path, &line);
        }
    }));
}

/// The message of a caught panic when its payload is a string, else a fixed
/// text.
pub fn panic_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string panic payload".to_owned())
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
    fn rate_limiter_collapses_repeats_and_summarises() {
        let t0 = Instant::now();
        let mut rl = RateLimiter::new();
        let msgs = |v: Vec<(Level, String)>| v.into_iter().map(|(_, m)| m).collect::<Vec<_>>();
        assert_eq!(msgs(rl.admit(t0, Level::Info, "a")), ["a"]);
        assert!(
            rl.admit(t0 + Duration::from_secs(1), Level::Info, "a")
                .is_empty()
        );
        assert!(
            rl.admit(t0 + Duration::from_secs(59), Level::Info, "a")
                .is_empty()
        );
        // A different message is not affected.
        assert_eq!(
            msgs(rl.admit(t0 + Duration::from_secs(30), Level::Warn, "b")),
            ["b"]
        );
        // After the window: summary of the 2 suppressed, then the line again.
        assert_eq!(
            msgs(rl.admit(t0 + Duration::from_secs(61), Level::Info, "a")),
            ["a (repeated 2 times)", "a"]
        );
        // `b` had no repeats: no summary, and it is written afresh.
        assert_eq!(
            msgs(rl.admit(t0 + Duration::from_secs(95), Level::Warn, "b")),
            ["b"]
        );
    }

    #[test]
    fn rate_limiter_flushes_a_summary_on_any_later_line() {
        let t0 = Instant::now();
        let mut rl = RateLimiter::new();
        rl.admit(t0, Level::Warn, "x");
        rl.admit(t0, Level::Warn, "x");
        let out = rl.admit(t0 + Duration::from_secs(120), Level::Info, "other");
        assert_eq!(
            out,
            [
                (Level::Warn, "x (repeated 1 times)".to_owned()),
                (Level::Info, "other".to_owned())
            ]
        );
    }

    #[test]
    fn rate_limiter_memory_is_bounded() {
        let t0 = Instant::now();
        let mut rl = RateLimiter::new();
        for i in 0..(MAX_TRACKED + 50) {
            assert_eq!(rl.admit(t0, Level::Info, &format!("m{i}")).len(), 1);
        }
        assert_eq!(rl.tracked.len(), MAX_TRACKED);
    }

    #[test]
    fn panic_message_reads_string_payloads() {
        let a = catch_unwind(|| panic!("boom {}", 1)).unwrap_err();
        assert_eq!(panic_message(&*a), "boom 1");
        let b = catch_unwind(|| panic!("static")).unwrap_err();
        assert_eq!(panic_message(&*b), "static");
        let c = catch_unwind(|| std::panic::panic_any(7u8)).unwrap_err();
        assert_eq!(panic_message(&*c), "non-string panic payload");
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
