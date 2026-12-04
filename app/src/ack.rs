//! The one-time acknowledgement that lets the app ask the in-game mod to edit
//! the running game (ADR 0014).
//!
//! It is a small file, `mod-ack.toml`, in the app's config directory (next to
//! `weights.toml`):
//!
//! ```toml
//! acknowledged = true
//! since = "2026-12-04T10:15:00Z"
//! app_version = "0.1.0"
//! ```
//!
//! The file is read at every use, never cached, so deleting it revokes the
//! acknowledgement without a restart. Anything unreadable or malformed counts
//! as *not acknowledged*. Nothing outside this one file is ever written.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// File name inside the config directory.
pub const FILE_NAME: &str = "mod-ack.toml";

/// A valid acknowledgement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ack {
    /// When it was given (RFC 3339, UTC), when the file says so.
    pub since: Option<String>,
}

/// Reads the acknowledgement. A missing file or `acknowledged = false` is
/// `Ok(None)`; an unreadable file is an error (callers treat it as not
/// acknowledged).
pub fn read(path: &Path) -> Result<Option<Ack>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    Ok(parse(&text))
}

fn parse(text: &str) -> Option<Ack> {
    let mut acknowledged = false;
    let mut since = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "acknowledged" => acknowledged = value == "true",
            "since" => {
                since = value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .map(str::to_owned);
            }
            _ => {}
        }
    }
    acknowledged.then_some(Ack { since })
}

/// Writes the acknowledgement (creating the config directory) and returns it.
pub fn accept(path: &Path, now: SystemTime, app_version: &str) -> Result<Ack, String> {
    let secs = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let since = rfc3339_utc(secs);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let text = format!(
        "acknowledged = true\nsince = \"{since}\"\napp_version = \"{}\"\n",
        app_version.replace(['"', '\\', '\n', '\r'], "")
    );
    std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(Ack { since: Some(since) })
}

/// Removes the acknowledgement. Already absent is fine.
pub fn revoke(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("cannot remove {}: {e}", path.display())),
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` for Unix seconds (proleptic Gregorian, UTC).
pub fn rfc3339_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn timestamps_are_rfc3339_utc() {
        assert_eq!(rfc3339_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339_utc(1_796_379_300), "2026-12-04T10:15:00Z");
    }

    #[test]
    fn accept_read_revoke_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join(FILE_NAME);
        assert_eq!(read(&path), Ok(None));
        let now = UNIX_EPOCH + Duration::from_secs(1_796_379_300);
        let ack = accept(&path, now, "1.2.3").unwrap();
        assert_eq!(ack.since.as_deref(), Some("2026-12-04T10:15:00Z"));
        assert_eq!(read(&path), Ok(Some(ack)));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("acknowledged = true") && text.contains("app_version = \"1.2.3\""));
        revoke(&path).unwrap();
        assert_eq!(read(&path), Ok(None));
        revoke(&path).unwrap();
    }

    #[test]
    fn anything_but_a_clear_true_is_not_acknowledged() {
        for text in [
            "",
            "acknowledged = false",
            "acknowledged = \"true\"",
            "acknowledged = yes",
            "# acknowledged = true",
            "other = true",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        assert_eq!(parse("acknowledged = true"), Some(Ack { since: None }));
    }
}
