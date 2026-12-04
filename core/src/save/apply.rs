//! Apply a build: write one preset into a save file (ADR 0002).
//!
//! Policy, in order: only `.co2` may be written, unless the caller passes
//! [`WritePolicy::ALLOW_SL2`] (ADR 0015; the default refuses the `.sl2`, ADR
//! 0002; the app only passes it after an explicit per-request risk
//! acceptance), the game must not be running, every relic handle and the
//! vessel must exist in the chosen Profile, a free preset slot must exist.
//! The new bytes are re-parsed and compared with the original before anything
//! is written ([`verify_presets_added`]). Only then is a timestamped backup
//! written next to the save (the write is refused when the backup cannot be
//! made) and the new file replaces the old one atomically (temp file in the
//! same directory, then rename); the file is read back and compared.
//! Removing presets stays `.co2` only.
//!
//! The edit itself touches only the first free preset slot, the recency
//! counters of the existing valid presets (+1) and, through
//! [`Container::to_bytes`], the entry checksum. Vessels, current vessel and
//! preset indices and every other byte are left alone.
//!
//! # Time stamps
//!
//! The preset FILETIME and the backup name use the machine's *local* time:
//! `SystemTime` (UTC) plus the local UTC offset. `std` cannot query the
//! offset, so on Unix it is read from `date +%z`; when that is unavailable
//! (and on Windows) an offset of 0 (UTC) is used.
//!
//! [`apply_builds`] adds several presets with one backup and refuses a name
//! that already exists; [`remove_presets`] is the inverse (removed slots become
//! free slots, counters stay a dense rank).
//!
//! The maintainer must verify manually in the game that the preset appears;
//! that cannot be automated.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use thiserror::Error;

use super::container::{Container, ContainerError};
use super::profile::{PRESET_SIZE, Preset, Profile, ProfileError, RELIC_SLOTS};
use crate::locate::{LocateError, SaveCandidate, SaveKind};

/// Maximum preset name length in UTF-16 units.
pub const PRESET_NAME_MAX_UNITS: usize = 18;
/// Seconds between 1601-01-01 and 1970-01-01.
const FILETIME_UNIX_EPOCH_SECS: u64 = 11_644_473_600;
/// Process names that mean the game is running (compared case-insensitively).
const GAME_PROCESSES: [&str; 2] = ["nightreign.exe", "start_protected_game.exe"];

/// Which save kinds a write may touch. The default is `.co2` only (ADR 0002);
/// the `.sl2` needs the caller to opt in (ADR 0015).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WritePolicy {
    /// Allow writing the `.sl2` (the online save). Only set after the user
    /// accepted the ban risk for this very action.
    pub allow_sl2: bool,
}

impl WritePolicy {
    /// Only the `.co2` may be written.
    pub const CO2_ONLY: WritePolicy = WritePolicy { allow_sl2: false };
    /// The `.sl2` may be written too.
    pub const ALLOW_SL2: WritePolicy = WritePolicy { allow_sl2: true };

    fn check(self, kind: SaveKind) -> Result<(), ApplyError> {
        if kind == SaveKind::Sl2 && !self.allow_sl2 {
            return Err(ApplyError::Sl2WriteRefused);
        }
        Ok(())
    }
}

/// The preset to add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildRequest {
    /// Hero (1-10), must exist in the Profile.
    pub hero_type: u8,
    /// Vessel id, must be one of the hero's listed vessels.
    pub vessel_id: u32,
    /// Relic handles per slot (0 = empty), each must be owned by the Profile.
    pub relics: [u32; RELIC_SLOTS],
    /// Preset name, at most [`PRESET_NAME_MAX_UNITS`] UTF-16 units.
    pub name: String,
}

/// Errors of [`apply_build`] and friends.
#[derive(Debug, Error)]
pub enum ApplyError {
    /// `.sl2` writes are refused unless the caller opted in (ADR 0002, 0015).
    #[error(
        "writing .sl2 saves needs an explicit opt-in (ADR 0015): work on the .co2 file instead"
    )]
    Sl2WriteRefused,
    /// The edited bytes did not pass the post-edit verification; nothing was
    /// written (or, for the read-back check, the backup holds the original).
    #[error("verification of the edited save failed: {0}")]
    VerificationFailed(String),
    #[error("Nightreign is running; close the game before applying a build")]
    GameRunning,
    #[error("profile entry {0} does not exist in this save")]
    NoSuchProfile(usize),
    #[error("hero {0} is not present in this profile")]
    UnknownHero(u8),
    #[error("vessel {vessel_id} is not a vessel of hero {hero_type}")]
    UnknownVessel { hero_type: u8, vessel_id: u32 },
    #[error("relic handle {0:#010x} is not owned by this profile")]
    UnknownRelic(u32),
    #[error("all {0} preset slots are in use")]
    PresetsFull(usize),
    #[error("preset name is {units} UTF-16 units long, the maximum is {PRESET_NAME_MAX_UNITS}")]
    NameTooLong { units: usize },
    #[error("preset name contains a NUL character")]
    NameHasNul,
    #[error("a preset named {0:?} already exists")]
    DuplicateName(String),
    #[error("cannot write the backup {path}: {source}")]
    BackupFailed {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("I/O error on {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Locate(#[from] LocateError),
    #[error("container: {0}")]
    Container(#[from] ContainerError),
    #[error("profile: {0}")]
    Profile(#[from] ProfileError),
}

/// Tells whether the game is running. Injectable for tests.
pub trait GameProbe {
    /// `true` when a Nightreign process exists.
    fn game_running(&self) -> bool;
}

/// Probe that inspects the real process list ([`game_running`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemProbe;

impl GameProbe for SystemProbe {
    fn game_running(&self) -> bool {
        game_running()
    }
}

impl<F: Fn() -> bool> GameProbe for F {
    fn game_running(&self) -> bool {
        self()
    }
}

fn is_game_process(token: &str) -> bool {
    let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
    GAME_PROCESSES.iter().any(|p| base.eq_ignore_ascii_case(p))
}

/// Image names of every running process, from one Toolhelp snapshot
/// (`CreateToolhelp32Snapshot`, a few milliseconds; spawning `tasklist` took
/// over a second on a loaded machine).
#[cfg(windows)]
pub fn process_image_names() -> std::io::Result<Vec<String>> {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: plain Toolhelp enumeration; the snapshot handle is closed on
    // every path and `entry` is a plain-old-data out parameter whose size
    // field is set as the API requires.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap as isize == -1 {
            return Err(std::io::Error::last_os_error());
        }
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut names = Vec::new();
        let mut more = Process32FirstW(snap, &mut entry) != 0;
        while more {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            names.push(String::from_utf16_lossy(&entry.szExeFile[..len]));
            more = Process32NextW(snap, &mut entry) != 0;
        }
        CloseHandle(snap);
        Ok(names)
    }
}

/// Whether a Nightreign process (`nightreign.exe`, `start_protected_game.exe`)
/// is running. Linux: scans `/proc/*/comm` and `/proc/*/cmdline` (the game
/// runs under Proton, where the Wine process keeps the `.exe` name). Windows:
/// a Toolhelp process snapshot ([`process_image_names`]). Other systems:
/// `false`.
pub fn game_running() -> bool {
    #[cfg(windows)]
    {
        process_image_names()
            .map(|names| names.iter().any(|n| is_game_process(n)))
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        let Ok(dir) = fs::read_dir("/proc") else {
            return false;
        };
        dir.flatten().any(|e| {
            let name = e.file_name();
            let is_pid = name
                .to_str()
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            if !is_pid {
                return false;
            }
            let p = e.path();
            // comm is cut at 15 bytes, which is why cmdline is checked too.
            let comm = fs::read_to_string(p.join("comm")).unwrap_or_default();
            if is_game_process(comm.trim()) {
                return true;
            }
            fs::read(p.join("cmdline"))
                .map(|c| {
                    c.split(|&b| b == 0)
                        .any(|a| std::str::from_utf8(a).is_ok_and(is_game_process))
                })
                .unwrap_or(false)
        })
    }
}

/// Local UTC offset in seconds, 0 when it cannot be determined (see module docs).
pub fn local_utc_offset_secs() -> i64 {
    #[cfg(unix)]
    {
        std::process::Command::new("date")
            .arg("+%z")
            .output()
            .ok()
            .and_then(|o| parse_offset(String::from_utf8_lossy(&o.stdout).trim()))
            .unwrap_or(0)
    }
    #[cfg(windows)]
    {
        // Seconds east of UTC, DST included, from the system time zone.
        std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[int][System.TimeZoneInfo]::Local.GetUtcOffset([DateTime]::Now).TotalSeconds",
            ])
            .output()
            .ok()
            .and_then(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .parse::<i64>()
                    .ok()
            })
            .filter(|s| s.abs() < 24 * 3600)
            .unwrap_or(0)
    }
    #[cfg(not(any(unix, windows)))]
    {
        0
    }
}

/// Parses `+HHMM` / `-HHMM`.
#[cfg(any(unix, test))]
fn parse_offset(s: &str) -> Option<i64> {
    let (sign, rest) = match s.as_bytes().first()? {
        b'+' => (1, &s[1..]),
        b'-' => (-1, &s[1..]),
        _ => return None,
    };
    if rest.len() != 4 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i64 = rest[..2].parse().ok()?;
    let m: i64 = rest[2..].parse().ok()?;
    (h < 24 && m < 60).then_some(sign * (h * 3600 + m * 60))
}

/// Seconds since 1970 of `t` shifted by `offset` (negative before 1970).
fn local_unix_secs(t: SystemTime, offset: i64) -> (i64, u32) {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64 + offset, d.subsec_nanos()),
        Err(e) => (-(e.duration().as_secs() as i64) + offset, 0),
    }
}

/// Windows FILETIME (100 ns since 1601-01-01) of `t` at the given UTC offset.
fn filetime(t: SystemTime, offset: i64) -> u64 {
    let (secs, nanos) = local_unix_secs(t, offset);
    let secs = (secs + FILETIME_UNIX_EPOCH_SECS as i64).max(0) as u64;
    secs * 10_000_000 + u64::from(nanos / 100)
}

/// `YYYYmmdd-HHMMSS` of `t` at the given UTC offset.
fn stamp(t: SystemTime, offset: i64) -> String {
    let (secs, _) = local_unix_secs(t, offset);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (H. Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        tod / 3600,
        tod % 3600 / 60,
        tod % 60
    )
}

/// Validates `request` against `profile` and returns the free slot to use.
fn validate(profile: &Profile, request: &BuildRequest) -> Result<usize, ApplyError> {
    let units = request.name.encode_utf16().count();
    if units > PRESET_NAME_MAX_UNITS {
        return Err(ApplyError::NameTooLong { units });
    }
    if request.name.contains('\0') {
        return Err(ApplyError::NameHasNul);
    }
    let hero = profile
        .hero(request.hero_type)
        .ok_or(ApplyError::UnknownHero(request.hero_type))?;
    if !hero.vessels().any(|v| v.vessel_id == request.vessel_id) {
        return Err(ApplyError::UnknownVessel {
            hero_type: request.hero_type,
            vessel_id: request.vessel_id,
        });
    }
    if let Some(&h) = request
        .relics
        .iter()
        .find(|&&h| h != 0 && profile.relic(h).is_none())
    {
        return Err(ApplyError::UnknownRelic(h));
    }
    profile
        .free_preset_slots()
        .next()
        .ok_or(ApplyError::PresetsFull(profile.presets.len()))
}

/// Pure edit: returns the new file bytes with the preset added to Profile
/// `profile_index`. Performs the `.sl2` policy and request validation but no
/// game check, backup or I/O. `now` stamps the preset, `utc_offset` is the
/// local offset in seconds.
pub fn apply_to_bytes(
    bytes: Vec<u8>,
    kind: SaveKind,
    profile_index: usize,
    request: &BuildRequest,
    now: SystemTime,
    utc_offset: i64,
) -> Result<Vec<u8>, ApplyError> {
    apply_to_bytes_with(
        bytes,
        kind,
        profile_index,
        request,
        now,
        utc_offset,
        WritePolicy::CO2_ONLY,
    )
}

/// [`apply_to_bytes`] under an explicit [`WritePolicy`].
pub fn apply_to_bytes_with(
    bytes: Vec<u8>,
    kind: SaveKind,
    profile_index: usize,
    request: &BuildRequest,
    now: SystemTime,
    utc_offset: i64,
    policy: WritePolicy,
) -> Result<Vec<u8>, ApplyError> {
    policy.check(kind)?;
    let mut container = Container::from_bytes(bytes)?;
    insert_preset(&mut container, profile_index, request, now, utc_offset)?;
    Ok(container.to_bytes())
}

/// Adds the preset of `request` to the decrypted container (no `.sl2` policy).
fn insert_preset(
    container: &mut Container,
    profile_index: usize,
    request: &BuildRequest,
    now: SystemTime,
    utc_offset: i64,
) -> Result<(), ApplyError> {
    let entry = container
        .entry(profile_index)
        .ok_or(ApplyError::NoSuchProfile(profile_index))?;
    let profile = Profile::parse(entry)?;
    let slot = validate(&profile, request)?;
    let offset = profile.presets[slot].offset;
    let valid: Vec<usize> = profile
        .presets
        .iter()
        .filter(|p| p.valid)
        .map(|p| p.offset)
        .collect();

    let data = container
        .entry_mut(profile_index)
        .ok_or(ApplyError::NoSuchProfile(profile_index))?;
    // Keep the recency counters a dense rank: the new preset is 0.
    for o in valid {
        data[o + 3] = data[o + 3].saturating_add(1);
    }
    let p = &mut data[offset..offset + PRESET_SIZE];
    p[0] = 1;
    p[1] = request.hero_type;
    p[3] = 0;
    p[4..4 + PRESET_NAME_MAX_UNITS * 2].fill(0);
    for (i, u) in request.name.encode_utf16().enumerate() {
        p[4 + i * 2..6 + i * 2].copy_from_slice(&u.to_le_bytes());
    }
    p[0x2C..0x30].copy_from_slice(&request.vessel_id.to_le_bytes());
    for (i, h) in request.relics.iter().enumerate() {
        p[0x30 + i * 4..0x34 + i * 4].copy_from_slice(&h.to_le_bytes());
    }
    p[0x48..0x50].copy_from_slice(&filetime(now, utc_offset).to_le_bytes());
    Ok(())
}

/// Pure edit: adds every preset of `requests`, in order, to Profile
/// `profile_index`. Like [`apply_to_bytes`], and a request whose name equals
/// that of a valid preset already in the profile (or of an earlier request)
/// is refused with [`ApplyError::DuplicateName`]; nothing is returned then.
pub fn apply_builds_to_bytes(
    bytes: Vec<u8>,
    kind: SaveKind,
    profile_index: usize,
    requests: &[BuildRequest],
    now: SystemTime,
    utc_offset: i64,
) -> Result<Vec<u8>, ApplyError> {
    apply_builds_to_bytes_with(
        bytes,
        kind,
        profile_index,
        requests,
        now,
        utc_offset,
        WritePolicy::CO2_ONLY,
    )
}

/// [`apply_builds_to_bytes`] under an explicit [`WritePolicy`].
pub fn apply_builds_to_bytes_with(
    bytes: Vec<u8>,
    kind: SaveKind,
    profile_index: usize,
    requests: &[BuildRequest],
    now: SystemTime,
    utc_offset: i64,
    policy: WritePolicy,
) -> Result<Vec<u8>, ApplyError> {
    policy.check(kind)?;
    let mut container = Container::from_bytes(bytes)?;
    for request in requests {
        let entry = container
            .entry(profile_index)
            .ok_or(ApplyError::NoSuchProfile(profile_index))?;
        let profile = Profile::parse(entry)?;
        if profile
            .presets
            .iter()
            .any(|p| p.valid && p.name == request.name)
        {
            return Err(ApplyError::DuplicateName(request.name.clone()));
        }
        insert_preset(&mut container, profile_index, request, now, utc_offset)?;
    }
    Ok(container.to_bytes())
}

/// Offsets of the hero blocks inside a profile entry (see `Profile::parse`).
const COUNTS_HEADER: usize = 12;
const HERO_HEADER: usize = 8;
const VESSEL_SIZE: usize = 28;
/// Preset index byte of a hero block: `0xFF` = unset.
const CUR_PRESET_UNSET: u8 = 0xFF;

/// Pure edit: deletes every valid preset of Profile `profile_index` for which
/// `select` is true. Returns the new file bytes and the names removed, in
/// slot order; nothing selected gives the input back unchanged.
///
/// The inverse of an add: removed slots become free slots (zeroes, vessel
/// `0xFFFFFFFF`); the recency counters of the other presets drop by one for
/// each removed preset that was newer, so they stay a dense rank; when the
/// valid presets form a prefix of the array (as the game writes them) the
/// remaining ones are moved up so they still do, otherwise they stay where
/// they are. A hero whose current-preset index points at a removed preset is
/// set to unset (`0xFF`); one that points at a moved preset follows it.
pub fn remove_presets_in_bytes(
    bytes: Vec<u8>,
    kind: SaveKind,
    profile_index: usize,
    select: &dyn Fn(&Preset) -> bool,
) -> Result<(Vec<u8>, Vec<String>), ApplyError> {
    if kind == SaveKind::Sl2 {
        return Err(ApplyError::Sl2WriteRefused);
    }
    let mut container = Container::from_bytes(bytes)?;
    let entry = container
        .entry(profile_index)
        .ok_or(ApplyError::NoSuchProfile(profile_index))?;
    let profile = Profile::parse(entry)?;
    let removed: Vec<&Preset> = profile
        .presets
        .iter()
        .filter(|p| p.valid && select(p))
        .collect();
    if removed.is_empty() {
        return Ok((container.to_bytes(), Vec::new()));
    }
    let names: Vec<String> = removed.iter().map(|p| p.name.clone()).collect();
    let removed_idx: Vec<usize> = removed.iter().map(|p| p.index).collect();
    let removed_counters: Vec<u8> = removed.iter().map(|p| p.counter).collect();
    let valid: Vec<&Preset> = profile.presets.iter().filter(|p| p.valid).collect();
    let keep: Vec<&Preset> = valid
        .iter()
        .copied()
        .filter(|p| !removed_idx.contains(&p.index))
        .collect();
    let prefix = valid.iter().enumerate().all(|(i, p)| p.index == i);
    let first = profile.layout.presets_offset;

    // Where each old index ends up (`None`: removed).
    let new_index = |old: usize| -> Option<usize> {
        if removed_idx.contains(&old) {
            None
        } else if prefix {
            keep.iter().position(|p| p.index == old)
        } else {
            Some(old)
        }
    };
    // Blocks of the kept presets with their counters fixed.
    let blocks: Vec<(usize, [u8; PRESET_SIZE])> = keep
        .iter()
        .map(|p| {
            let mut b = [0u8; PRESET_SIZE];
            let data = container.entry(profile_index).expect("entry exists");
            b.copy_from_slice(&data[p.offset..p.offset + PRESET_SIZE]);
            let older = removed_counters.iter().filter(|&&c| c < p.counter).count();
            b[3] = p.counter.saturating_sub(older as u8);
            (new_index(p.index).expect("kept preset"), b)
        })
        .collect();
    let heroes: Vec<(usize, u8)> = profile
        .heroes
        .iter()
        .scan(profile.layout.payload_offset() + COUNTS_HEADER, |at, h| {
            let base = *at;
            *at += HERO_HEADER + h.universal_vessels.len() * VESSEL_SIZE;
            Some((base + 1, h.cur_preset_idx))
        })
        .filter_map(|(at, cur)| cur.map(|c| (at, c)))
        .collect();

    let data = container
        .entry_mut(profile_index)
        .ok_or(ApplyError::NoSuchProfile(profile_index))?;
    let clear = |data: &mut [u8], index: usize| {
        let o = first + index * PRESET_SIZE;
        data[o..o + PRESET_SIZE].fill(0);
        data[o + 0x2C..o + 0x30].copy_from_slice(&u32::MAX.to_le_bytes());
    };
    for &old in &removed_idx {
        clear(data, old);
    }
    if prefix {
        for p in &valid[keep.len()..] {
            clear(data, p.index);
        }
    }
    for (index, block) in blocks {
        let o = first + index * PRESET_SIZE;
        data[o..o + PRESET_SIZE].copy_from_slice(&block);
    }
    for (at, cur) in heroes {
        let cur = usize::from(cur);
        if removed_idx.contains(&cur) {
            data[at] = CUR_PRESET_UNSET;
        } else if let Some(n) = new_index(cur).filter(|_| valid.iter().any(|p| p.index == cur)) {
            data[at] = n as u8;
        }
    }
    Ok((container.to_bytes(), names))
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> ApplyError + '_ {
    move |source| ApplyError::Io {
        path: path.into(),
        source,
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| "save".into(), |n| n.to_string_lossy().into_owned())
}

fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Full apply on a file: policy, game check, validation, backup, atomic write.
/// Returns the backup path. `kind` is the kind of `path` (see [`SaveKind`]).
pub fn apply_to_file(
    path: &Path,
    kind: SaveKind,
    profile_index: usize,
    request: &BuildRequest,
    probe: &dyn GameProbe,
) -> Result<PathBuf, ApplyError> {
    apply_to_file_with(
        path,
        kind,
        profile_index,
        request,
        probe,
        WritePolicy::CO2_ONLY,
    )
}

/// [`apply_to_file`] under an explicit [`WritePolicy`].
pub fn apply_to_file_with(
    path: &Path,
    kind: SaveKind,
    profile_index: usize,
    request: &BuildRequest,
    probe: &dyn GameProbe,
    policy: WritePolicy,
) -> Result<PathBuf, ApplyError> {
    apply_to_file_at(
        path,
        kind,
        profile_index,
        request,
        probe,
        SystemTime::now(),
        local_utc_offset_secs(),
        policy,
    )
}

#[allow(clippy::too_many_arguments)]
fn apply_to_file_at(
    path: &Path,
    kind: SaveKind,
    profile_index: usize,
    request: &BuildRequest,
    probe: &dyn GameProbe,
    now: SystemTime,
    utc_offset: i64,
    policy: WritePolicy,
) -> Result<PathBuf, ApplyError> {
    policy.check(kind)?;
    if probe.game_running() {
        return Err(ApplyError::GameRunning);
    }
    let original = fs::read(path).map_err(io_err(path))?;
    let new = apply_to_bytes_with(
        original.clone(),
        kind,
        profile_index,
        request,
        now,
        utc_offset,
        policy,
    )?;
    verify_presets_added(
        &original,
        &new,
        profile_index,
        std::slice::from_ref(request),
    )?;
    write_with_backup(path, &original, &new, now, utc_offset)
}

/// Post-edit check on the bytes about to be written (see the module docs):
/// same entry count, valid checksums, every other entry byte-equal, relics,
/// heroes and layout equal, existing presets unchanged but for their counter,
/// exactly the requested presets added, nothing else changed.
fn verify_presets_added(
    original: &[u8],
    new: &[u8],
    profile_index: usize,
    requests: &[BuildRequest],
) -> Result<(), ApplyError> {
    let fail = |m: &str| Err(ApplyError::VerificationFailed(m.to_owned()));
    let old_c = Container::from_bytes(original.to_vec())?;
    let new_c = Container::from_bytes(new.to_vec())?;
    if old_c.len() != new_c.len() {
        return fail("the number of container entries changed");
    }
    let old_bad = old_c.verify_checksums();
    if new_c
        .verify_checksums()
        .iter()
        .any(|i| !old_bad.contains(i))
    {
        return fail("an entry checksum does not match its content");
    }
    for i in (0..old_c.len()).filter(|&i| i != profile_index) {
        if old_c.entry(i) != new_c.entry(i) {
            return fail("an entry other than the edited profile changed");
        }
    }
    let (Some(old_e), Some(new_e)) = (old_c.entry(profile_index), new_c.entry(profile_index))
    else {
        return Err(ApplyError::NoSuchProfile(profile_index));
    };
    let (old_p, new_p) = (Profile::parse(old_e)?, Profile::parse(new_e)?);
    if old_p.player_name != new_p.player_name
        || old_p.murk != new_p.murk
        || old_p.relics != new_p.relics
        || old_p.heroes != new_p.heroes
        || old_p.layout != new_p.layout
        || old_p.ownership != new_p.ownership
    {
        return fail("relics, vessels or other profile data changed");
    }
    // Every byte outside the preset array and the checksum is unchanged.
    let (Some(first), true) = (
        old_p.presets.first(),
        old_p.presets.len() == new_p.presets.len(),
    ) else {
        return fail("the preset array changed size");
    };
    let array = first.offset..first.offset + old_p.presets.len() * PRESET_SIZE;
    let n = old_e.len();
    let checksum = n - 28..n - 12;
    if old_e.len() != new_e.len()
        || (0..n).any(|i| old_e[i] != new_e[i] && !array.contains(&i) && !checksum.contains(&i))
    {
        return fail("bytes outside the preset array changed");
    }
    // Presets that existed keep everything but their recency counter.
    let mut added = Vec::new();
    for (o, nw) in old_p.presets.iter().zip(&new_p.presets) {
        if o.valid {
            let same = (
                nw.valid,
                nw.hero_id,
                &nw.name,
                nw.vessel_id,
                nw.relics,
                nw.filetime,
            ) == (true, o.hero_id, &o.name, o.vessel_id, o.relics, o.filetime);
            if !same || nw.counter != o.counter.saturating_add(requests.len() as u8) {
                return fail("an existing preset changed");
            }
        } else if nw.valid {
            added.push(nw);
        } else if (o.offset..o.offset + PRESET_SIZE).any(|i| old_e[i] != new_e[i]) {
            return fail("an unused preset slot changed");
        }
    }
    if added.len() != requests.len() {
        return fail("the number of added presets is not the number requested");
    }
    for r in requests {
        let found = added.iter().position(|p| {
            p.hero_id == r.hero_type
                && p.vessel_id == r.vessel_id
                && p.relics == r.relics
                && p.name == r.name
        });
        match found {
            Some(at) => {
                added.swap_remove(at);
            }
            None => return fail("the requested preset is not present"),
        }
    }
    Ok(())
}

/// Writes the timestamped backup of `original` next to `path` (refused when it
/// cannot be created, so an existing one is never overwritten), then replaces
/// `path` with `new` atomically. Returns the backup path.
fn write_with_backup(
    path: &Path,
    original: &[u8],
    new: &[u8],
    now: SystemTime,
    utc_offset: i64,
) -> Result<PathBuf, ApplyError> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = file_name(path);
    let backup = dir.join(format!("{name}.bak-{}", stamp(now, utc_offset)));
    write_new(&backup, original).map_err(|source| ApplyError::BackupFailed {
        path: backup.clone(),
        source,
    })?;

    let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    let result = (|| {
        write_new(&tmp, new).map_err(io_err(&tmp))?;
        if let Ok(meta) = fs::metadata(path) {
            fs::set_permissions(&tmp, meta.permissions()).map_err(io_err(&tmp))?;
        }
        fs::rename(&tmp, path).map_err(io_err(path))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    if fs::read(path).map_err(io_err(path))? != new {
        return Err(ApplyError::VerificationFailed(format!(
            "{name} does not hold the bytes that were written; the original is in {}",
            backup.display()
        )));
    }
    Ok(backup)
}

/// Adds every preset of `requests` to Profile `profile_index` of the save at
/// `path` with one backup: policy (`.co2` only), game check, duplicate-name
/// check (see [`apply_builds_to_bytes`]), validation, backup, atomic write.
/// Nothing is written when any request fails. Returns the backup path.
pub fn apply_builds_to_file(
    path: &Path,
    kind: SaveKind,
    profile_index: usize,
    requests: &[BuildRequest],
    probe: &dyn GameProbe,
) -> Result<PathBuf, ApplyError> {
    apply_builds_to_file_with(
        path,
        kind,
        profile_index,
        requests,
        probe,
        WritePolicy::CO2_ONLY,
    )
}

/// [`apply_builds_to_file`] under an explicit [`WritePolicy`].
pub fn apply_builds_to_file_with(
    path: &Path,
    kind: SaveKind,
    profile_index: usize,
    requests: &[BuildRequest],
    probe: &dyn GameProbe,
    policy: WritePolicy,
) -> Result<PathBuf, ApplyError> {
    let (now, utc_offset) = (SystemTime::now(), local_utc_offset_secs());
    policy.check(kind)?;
    if probe.game_running() {
        return Err(ApplyError::GameRunning);
    }
    let original = fs::read(path).map_err(io_err(path))?;
    let new = apply_builds_to_bytes_with(
        original.clone(),
        kind,
        profile_index,
        requests,
        now,
        utc_offset,
        policy,
    )?;
    verify_presets_added(&original, &new, profile_index, requests)?;
    write_with_backup(path, &original, &new, now, utc_offset)
}

/// [`apply_builds_to_file`] with the kind taken from the extension and the
/// real process list.
pub fn apply_builds(
    path: &Path,
    profile_index: usize,
    requests: &[BuildRequest],
) -> Result<PathBuf, ApplyError> {
    let kind = SaveCandidate::from_path(path)?.kind;
    apply_builds_to_file(path, kind, profile_index, requests, &SystemProbe)
}

/// [`apply_builds`] under an explicit [`WritePolicy`].
pub fn apply_builds_with(
    path: &Path,
    profile_index: usize,
    requests: &[BuildRequest],
    policy: WritePolicy,
) -> Result<PathBuf, ApplyError> {
    let kind = SaveCandidate::from_path(path)?.kind;
    apply_builds_to_file_with(path, kind, profile_index, requests, &SystemProbe, policy)
}

/// What [`remove_presets_from_file`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveOutcome {
    /// Names of the presets deleted, in slot order.
    pub removed: Vec<String>,
    /// The backup, `None` when nothing matched (the file is then untouched).
    pub backup: Option<PathBuf>,
}

/// Deletes the presets of Profile `profile_index` selected by `select` from
/// the save at `path` (see [`remove_presets_in_bytes`]): policy (`.co2`
/// only), game check, backup, atomic write. Nothing selected writes nothing.
pub fn remove_presets_from_file(
    path: &Path,
    kind: SaveKind,
    profile_index: usize,
    select: &dyn Fn(&Preset) -> bool,
    probe: &dyn GameProbe,
) -> Result<RemoveOutcome, ApplyError> {
    let (now, utc_offset) = (SystemTime::now(), local_utc_offset_secs());
    if kind == SaveKind::Sl2 {
        return Err(ApplyError::Sl2WriteRefused);
    }
    if probe.game_running() {
        return Err(ApplyError::GameRunning);
    }
    let original = fs::read(path).map_err(io_err(path))?;
    let (new, removed) = remove_presets_in_bytes(original.clone(), kind, profile_index, select)?;
    if removed.is_empty() {
        return Ok(RemoveOutcome {
            removed,
            backup: None,
        });
    }
    let backup = write_with_backup(path, &original, &new, now, utc_offset)?;
    Ok(RemoveOutcome {
        removed,
        backup: Some(backup),
    })
}

/// [`remove_presets_from_file`] with the kind taken from the extension and the
/// real process list.
pub fn remove_presets(
    path: &Path,
    profile_index: usize,
    select: &dyn Fn(&Preset) -> bool,
) -> Result<RemoveOutcome, ApplyError> {
    let kind = SaveCandidate::from_path(path)?.kind;
    remove_presets_from_file(path, kind, profile_index, select, &SystemProbe)
}

/// Adds the preset of `request` to Profile `profile_index` of the save at
/// `path` (kind taken from the extension), using the real process list to
/// refuse while the game runs. Returns the backup path.
pub fn apply_build(
    path: &Path,
    profile_index: usize,
    request: &BuildRequest,
) -> Result<PathBuf, ApplyError> {
    apply_build_with(path, profile_index, request, WritePolicy::CO2_ONLY)
}

/// [`apply_build`] under an explicit [`WritePolicy`].
pub fn apply_build_with(
    path: &Path,
    profile_index: usize,
    request: &BuildRequest,
    policy: WritePolicy,
) -> Result<PathBuf, ApplyError> {
    let kind = SaveCandidate::from_path(path)?.kind;
    apply_to_file_with(path, kind, profile_index, request, &SystemProbe, policy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::Aes128;
    use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::NoPadding};
    use std::time::Duration;

    const KEY: [u8; 16] = [
        0x18, 0xF6, 0x32, 0x66, 0x05, 0xBD, 0x17, 0x8A, 0x55, 0x24, 0x52, 0x3A, 0xC0, 0xA0, 0xC6,
        0x09,
    ];
    const IV0: [u8; 16] = [7; 16];
    const RELIC_A: u32 = 0xC000_0004;
    const RELIC_B: u32 = 0xC000_0005;

    fn put32(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put16(b: &mut [u8], off: usize, v: u16) {
        b[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }

    /// Synthetic decrypted Profile entry (with 4-byte prefix and 28-byte
    /// trailer): two relics, two heroes, 100 preset slots, the first
    /// `valid` of them in use (counter = index).
    fn profile_entry(valid: usize) -> Vec<u8> {
        let mut d = vec![0u8; 0x14];
        for h in [RELIC_A, RELIC_B] {
            let at = d.len();
            d.resize(at + 80, 0);
            put32(&mut d, at, h);
            put32(&mut d, at + 4, 0x8000_0000 | 1_000_123);
        }
        d.resize(d.len() + (5120 - 2) * 8, 0);
        let name_off = d.len() + 0x94;
        d.resize(name_off + 0x5B8 + 4 + 3065 * 14 + 0x21A, 0);
        let chunk = d.len();
        let presets_rel = (12 + 2 * (8 + 28) + 2 * 28usize).next_multiple_of(8);
        let payload_size = presets_rel + 100 * PRESET_SIZE + 16;
        d.resize(chunk + 8 + payload_size + 28, 0);
        put16(&mut d, chunk, 0x00C2);
        put16(&mut d, chunk + 2, 3);
        put32(&mut d, chunk + 4, payload_size as u32);
        let p = chunk + 8;
        for (i, v) in [0u16, 2, 1, 2, 100].into_iter().enumerate() {
            put16(&mut d, p + i * 2, v);
        }
        let hero_at = |h: usize| p + 12 + h * 36;
        for h in 0..2 {
            let b = hero_at(h);
            d[b] = h as u8 + 1;
            d[b + 1] = 0xFF;
            put32(&mut d, b + 4, (h as u32 + 1) * 1000 + 1);
            put32(&mut d, b + 8, 9000);
            put32(&mut d, b + 12, RELIC_A);
        }
        let hv = p + 12 + 2 * 36;
        for h in 0..2 {
            put32(&mut d, hv + h * 28, (h as u32 + 1) * 1000 + 1);
        }
        let presets = p + presets_rel;
        for i in 0..100 {
            let o = presets + i * PRESET_SIZE;
            if i < valid {
                d[o] = 1;
                d[o + 1] = 1;
                d[o + 3] = i as u8;
                put16(&mut d, o + 4, b'A' as u16 + i as u16);
                put32(&mut d, o + 0x2C, 1001);
                put32(&mut d, o + 0x30, RELIC_A);
                d[o + 0x48] = 0x55;
            } else {
                put32(&mut d, o + 0x2C, 0xFFFF_FFFF);
            }
        }
        put32(&mut d, 0, 0x0010_0010);
        put32(&mut d, 4, 308);
        let n = d.len().next_multiple_of(16);
        d.resize(n, 0);
        d
    }

    fn encrypt(data: &[u8], iv: &[u8; 16]) -> Vec<u8> {
        let mut b = data.to_vec();
        let n = b.len();
        cbc::Encryptor::<Aes128>::new(&KEY.into(), iv.into())
            .encrypt_padded_mut::<NoPadding>(&mut b, n)
            .unwrap();
        b
    }

    /// Two-entry BND4: entry 0 is the profile, entry 1 an untouched filler.
    /// Returns the file and the file range of entry 0's ciphertext.
    fn build_save(valid: usize) -> (Vec<u8>, std::ops::Range<usize>) {
        let e0 = profile_entry(valid);
        let e1 = vec![0xABu8; 48];
        let mut f = vec![0u8; 0x40 + 64];
        f[..4].copy_from_slice(b"BND4");
        put32(&mut f, 0x0C, 2);
        let names_at = f.len();
        for n in ["USER_DATA000", "USER_DATA001"] {
            for u in n.encode_utf16().chain([0]) {
                f.extend_from_slice(&u.to_le_bytes());
            }
        }
        let mut spans = Vec::new();
        for (i, (data, iv)) in [(&e0, IV0), (&e1, [9; 16])].into_iter().enumerate() {
            while !f.len().is_multiple_of(16) {
                f.push(0);
            }
            let off = f.len();
            f.extend_from_slice(&iv);
            f.extend_from_slice(&encrypt(data, &iv));
            let h = 0x40 + i * 32;
            f[h..h + 8].copy_from_slice(&[0x40, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]);
            put32(&mut f, h + 8, (16 + data.len()) as u32);
            put32(&mut f, h + 0x10, off as u32);
            put32(&mut f, h + 0x14, (names_at + i * 26) as u32);
            spans.push(off + 16..off + 16 + data.len());
        }
        (f, spans[0].clone())
    }

    fn decrypt_entry0(file: &[u8], span: &std::ops::Range<usize>) -> Vec<u8> {
        let iv: [u8; 16] = file[span.start - 16..span.start].try_into().unwrap();
        let mut b = file[span.clone()].to_vec();
        cbc::Decryptor::<Aes128>::new(&KEY.into(), &iv.into())
            .decrypt_padded_mut::<NoPadding>(&mut b)
            .unwrap();
        b
    }

    fn request() -> BuildRequest {
        BuildRequest {
            hero_type: 1,
            vessel_id: 1001,
            relics: [RELIC_A, 0, 0, RELIC_B, 0, 0],
            name: "Новый build".into(),
        }
    }

    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_700_000_000)
    }

    fn setup(valid: usize, file: &str) -> (tempfile::TempDir, PathBuf, Vec<u8>) {
        let (bytes, _) = build_save(valid);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(file);
        fs::write(&path, &bytes).unwrap();
        (dir, path, bytes)
    }

    fn apply(path: &Path, kind: SaveKind, req: &BuildRequest) -> Result<PathBuf, ApplyError> {
        apply_to_file_at(
            path,
            kind,
            0,
            req,
            &|| false,
            now(),
            3600,
            WritePolicy::CO2_ONLY,
        )
    }

    #[test]
    fn round_trip_changes_only_preset_counters_and_checksum() {
        let (dir, path, original) = setup(3, "NR0000.co2");
        let (_, span) = build_save(3);
        let backup = apply(&path, SaveKind::Co2, &request()).unwrap();

        assert_eq!(fs::read(&backup).unwrap(), original);
        assert_eq!(
            backup.file_name().unwrap().to_str().unwrap(),
            "NR0000.co2.bak-20231114-231320"
        );
        // Temp file is gone.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);

        let new = fs::read(&path).unwrap();
        assert_eq!(new.len(), original.len());
        assert_eq!(new[..span.start], original[..span.start]);
        assert_eq!(new[span.end..], original[span.end..]);

        let before = decrypt_entry0(&original, &span);
        let after = decrypt_entry0(&new, &span);
        let pb = Profile::parse(&before).unwrap();
        let pa = Profile::parse(&after).unwrap();
        let first = pb.presets[0].offset;
        let array = first..first + 100 * PRESET_SIZE;
        let n = after.len();
        let checksum = n - 28..n - 12;
        let new_slot = pb.presets[3].offset;
        for i in (0..n).filter(|&i| before[i] != after[i]) {
            let counter = pb.presets[..3].iter().any(|p| p.offset + 3 == i);
            let in_new = (new_slot..new_slot + PRESET_SIZE).contains(&i);
            assert!(
                checksum.contains(&i) || counter || in_new && array.contains(&i),
                "unexpected change at {i}"
            );
        }

        for i in 0..3 {
            let (b, a) = (&pb.presets[i], &pa.presets[i]);
            assert_eq!(a.counter, b.counter + 1);
            assert_eq!((a.valid, a.hero_id, &a.name), (b.valid, b.hero_id, &b.name));
            assert_eq!(
                (a.vessel_id, a.relics, a.filetime),
                (b.vessel_id, b.relics, b.filetime)
            );
        }
        let np = &pa.presets[3];
        assert!(np.valid);
        assert_eq!((np.hero_id, np.counter, np.vessel_id), (1, 0, 1001));
        assert_eq!(np.name, "Новый build");
        assert_eq!(np.relics, [RELIC_A, 0, 0, RELIC_B, 0, 0]);
        // 2023-11-14T22:13:20Z + 1 h.
        assert_eq!(
            np.filetime,
            (1_700_000_000 + 3600 + 11_644_473_600) * 10_000_000
        );
        assert_eq!(pa.heroes, pb.heroes);
        assert_eq!(pa.relics, pb.relics);
        assert_eq!(pa.layout, pb.layout);
    }

    fn assert_untouched(dir: &tempfile::TempDir, path: &Path, original: &[u8]) {
        assert_eq!(fs::read(path).unwrap(), original);
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no backup/temp"
        );
    }

    #[test]
    fn sl2_is_refused() {
        let (dir, path, original) = setup(3, "NR0000.sl2");
        let e = apply(&path, SaveKind::Sl2, &request()).unwrap_err();
        assert!(matches!(e, ApplyError::Sl2WriteRefused));
        assert_untouched(&dir, &path, &original);
    }

    #[test]
    fn running_game_is_refused() {
        let (dir, path, original) = setup(3, "NR0000.co2");
        let e = apply_to_file_at(
            &path,
            SaveKind::Co2,
            0,
            &request(),
            &|| true,
            now(),
            0,
            WritePolicy::CO2_ONLY,
        )
        .unwrap_err();
        assert!(matches!(e, ApplyError::GameRunning));
        assert_untouched(&dir, &path, &original);
    }

    #[test]
    fn bad_requests_are_refused() {
        let (dir, path, original) = setup(3, "NR0000.co2");
        let mut r = request();
        r.relics[2] = 0xC000_0099;
        assert!(matches!(
            apply(&path, SaveKind::Co2, &r),
            Err(ApplyError::UnknownRelic(0xC000_0099))
        ));
        let mut r = request();
        r.vessel_id = 2001; // hero 2's vessel
        assert!(matches!(
            apply(&path, SaveKind::Co2, &r),
            Err(ApplyError::UnknownVessel { .. })
        ));
        let mut r = request();
        r.hero_type = 9;
        assert!(matches!(
            apply(&path, SaveKind::Co2, &r),
            Err(ApplyError::UnknownHero(9))
        ));
        let mut r = request();
        r.name = "x".repeat(19);
        assert!(matches!(
            apply(&path, SaveKind::Co2, &r),
            Err(ApplyError::NameTooLong { units: 19 })
        ));
        assert!(matches!(
            apply_to_file_at(
                &path,
                SaveKind::Co2,
                5,
                &request(),
                &|| false,
                now(),
                0,
                WritePolicy::CO2_ONLY,
            ),
            Err(ApplyError::NoSuchProfile(5)) | Err(ApplyError::Profile(_))
        ));
        assert_untouched(&dir, &path, &original);
    }

    #[test]
    fn full_preset_array_is_refused() {
        let (dir, path, original) = setup(100, "NR0000.co2");
        assert!(matches!(
            apply(&path, SaveKind::Co2, &request()),
            Err(ApplyError::PresetsFull(100))
        ));
        assert_untouched(&dir, &path, &original);
    }

    #[test]
    fn existing_backup_blocks_the_write() {
        let (dir, path, original) = setup(3, "NR0000.co2");
        let backup = dir.path().join("NR0000.co2.bak-20231114-231320");
        fs::write(&backup, b"old").unwrap();
        let e = apply(&path, SaveKind::Co2, &request()).unwrap_err();
        assert!(matches!(e, ApplyError::BackupFailed { .. }));
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(fs::read(&backup).unwrap(), b"old");
    }

    #[test]
    fn full_name_is_stored_exactly() {
        let (_dir, path, _) = setup(0, "NR0000.co2");
        let mut r = request();
        r.name = "abcdefghijklmnopqr".into();
        apply(&path, SaveKind::Co2, &r).unwrap();
        let (_, span) = build_save(0);
        let p = Profile::parse(&decrypt_entry0(&fs::read(&path).unwrap(), &span)).unwrap();
        assert_eq!(p.presets[0].name, "abcdefghijklmnopqr");
    }

    #[test]
    fn time_helpers() {
        assert_eq!(stamp(UNIX_EPOCH, 0), "19700101-000000");
        assert_eq!(
            stamp(UNIX_EPOCH + Duration::from_secs(951_782_399), 0),
            "20000228-235959"
        );
        assert_eq!(
            stamp(UNIX_EPOCH + Duration::from_secs(951_868_800), 0),
            "20000301-000000"
        );
        assert_eq!(stamp(UNIX_EPOCH, -3600), "19691231-230000");
        assert_eq!(filetime(UNIX_EPOCH, 0), 116_444_736_000_000_000);
        assert_eq!(parse_offset("+0530"), Some(19_800));
        assert_eq!(parse_offset("-0100"), Some(-3600));
        assert_eq!(parse_offset("0100"), None);
    }

    #[test]
    fn game_process_names() {
        assert!(is_game_process("nightreign.exe"));
        assert!(is_game_process("Z:\\Game\\NightReign.exe"));
        assert!(is_game_process("/x/start_protected_game.exe"));
        assert!(!is_game_process("nightreign.exe.bak"));
        assert!(!is_game_process("bash"));
    }

    #[test]
    fn real_save_copy() {
        let Some(src) = std::env::var_os("NR_SAVE") else {
            eprintln!("NR_SAVE not set, skipping");
            return;
        };
        let src = PathBuf::from(src);
        let Ok(cand) = SaveCandidate::from_path(&src) else {
            return;
        };
        if cand.kind != SaveKind::Co2 {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("NR0000.co2");
        fs::copy(&src, &path).unwrap();
        let original = fs::read(&path).unwrap();
        let c = Container::from_bytes(original.clone()).unwrap();
        let before = Profile::parse(c.entry(0).unwrap()).unwrap();
        let hero = before.heroes[0].clone();
        let req = BuildRequest {
            hero_type: hero.hero_type,
            vessel_id: hero.vessels().next().unwrap().vessel_id,
            relics: [0; 6],
            name: "NR test".into(),
        };
        if before.free_preset_slots().next().is_none() {
            return;
        }
        let backup = apply(&path, SaveKind::Co2, &req).unwrap();
        assert_eq!(fs::read(backup).unwrap(), original);
        let c = Container::from_bytes(fs::read(&path).unwrap()).unwrap();
        assert!(
            c.verify_checksums().len()
                <= Container::from_bytes(original)
                    .unwrap()
                    .verify_checksums()
                    .len()
        );
        let after = Profile::parse(c.entry(0).unwrap()).unwrap();
        assert_eq!(
            after.presets.iter().filter(|p| p.valid).count(),
            before.presets.iter().filter(|p| p.valid).count() + 1
        );
    }
    /// Parses profile 0 of a save file's bytes.
    fn profile_of(file: &[u8]) -> Profile {
        let c = Container::from_bytes(file.to_vec()).unwrap();
        Profile::parse(c.entry(0).unwrap()).unwrap()
    }

    /// Applies `f` to the decrypted profile entry of a save file.
    fn patch(file: Vec<u8>, f: impl FnOnce(&mut [u8], &Profile)) -> Vec<u8> {
        let mut c = Container::from_bytes(file).unwrap();
        let profile = Profile::parse(c.entry(0).unwrap()).unwrap();
        f(c.entry_mut(0).unwrap(), &profile);
        c.to_bytes()
    }

    fn named(name: &str) -> BuildRequest {
        BuildRequest {
            name: name.into(),
            ..request()
        }
    }

    fn apply_sl2(path: &Path, req: &BuildRequest) -> Result<PathBuf, ApplyError> {
        apply_to_file_at(
            path,
            SaveKind::Sl2,
            0,
            req,
            &|| false,
            now(),
            3600,
            WritePolicy::ALLOW_SL2,
        )
    }

    #[test]
    fn sl2_is_refused_by_every_default_entry_point() {
        let (dir, path, original) = setup(3, "NR0000.sl2");
        let e = apply_to_file(&path, SaveKind::Sl2, 0, &request(), &|| false).unwrap_err();
        assert!(matches!(e, ApplyError::Sl2WriteRefused));
        let e = apply_builds_to_file(&path, SaveKind::Sl2, 0, &[request()], &|| false).unwrap_err();
        assert!(matches!(e, ApplyError::Sl2WriteRefused));
        let e =
            apply_to_bytes(original.clone(), SaveKind::Sl2, 0, &request(), now(), 0).unwrap_err();
        assert!(matches!(e, ApplyError::Sl2WriteRefused));
        let e = apply_to_file_with(
            &path,
            SaveKind::Sl2,
            0,
            &request(),
            &|| false,
            WritePolicy::default(),
        )
        .unwrap_err();
        assert!(matches!(e, ApplyError::Sl2WriteRefused));
        assert_untouched(&dir, &path, &original);
    }

    #[test]
    fn sl2_with_the_option_is_written_like_a_co2() {
        let (dir, path, original) = setup(3, "NR0000.sl2");
        let (_, span) = build_save(3);
        let backup = apply_sl2(&path, &request()).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), original);
        assert!(
            backup
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("NR0000.sl2.bak-")
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        // Byte-identical to what the .co2 path produces.
        let (_co2_dir, co2_path, _) = setup(3, "NR0000.co2");
        apply(&co2_path, SaveKind::Co2, &request()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), fs::read(&co2_path).unwrap());
        let pa = Profile::parse(&decrypt_entry0(&fs::read(&path).unwrap(), &span)).unwrap();
        assert_eq!(pa.presets.iter().filter(|p| p.valid).count(), 4);
        // The game check still applies.
        let (dir, path, original) = setup(3, "NR0000.sl2");
        let e = apply_to_file_at(
            &path,
            SaveKind::Sl2,
            0,
            &request(),
            &|| true,
            now(),
            0,
            WritePolicy::ALLOW_SL2,
        )
        .unwrap_err();
        assert!(matches!(e, ApplyError::GameRunning));
        assert_untouched(&dir, &path, &original);
    }

    #[test]
    fn verification_rejects_a_tampered_result() {
        let (original, _) = build_save(3);
        let good =
            apply_to_bytes(original.clone(), SaveKind::Co2, 0, &request(), now(), 0).unwrap();
        let reqs = [request()];
        verify_presets_added(&original, &good, 0, &reqs).unwrap();
        // Another request than the one applied.
        let other = [named("other")];
        assert!(matches!(
            verify_presets_added(&original, &good, 0, &other),
            Err(ApplyError::VerificationFailed(_))
        ));
        // A relic changed along the way.
        let bad = patch(good.clone(), |d, p| d[p.relics[0].state_offset + 1] ^= 1);
        assert!(matches!(
            verify_presets_added(&original, &bad, 0, &reqs),
            Err(ApplyError::VerificationFailed(_))
        ));
        // An existing preset's relic changed.
        let bad = patch(good.clone(), |d, p| d[p.presets[0].offset + 0x30] ^= 1);
        assert!(matches!(
            verify_presets_added(&original, &bad, 0, &reqs),
            Err(ApplyError::VerificationFailed(_))
        ));
        // Nothing changed at all: the preset is missing.
        assert!(matches!(
            verify_presets_added(&original, &original, 0, &reqs),
            Err(ApplyError::VerificationFailed(_))
        ));
    }

    /// Real save, copied to a temporary `NR0000.sl2` (the format is the same
    /// for both kinds): an unmodified re-encode is byte-identical, and a
    /// write with the opt-in keeps everything else.
    #[test]
    fn real_sl2_copy_round_trips_and_is_written_with_the_option() {
        let Some(src) = std::env::var_os("NR_SAVE") else {
            eprintln!("NR_SAVE not set, skipping");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("NR0000.sl2");
        fs::copy(&src, &path).unwrap();
        let original = fs::read(&path).unwrap();

        let mut c = Container::from_bytes(original.clone()).unwrap();
        assert_eq!(c.to_bytes(), original, "untouched re-encode");
        for i in 0..c.len() {
            c.entry_mut(i).unwrap();
        }
        assert_eq!(c.to_bytes(), original, "re-sealed entries re-encode");

        let before = profile_of(&original);
        let Some(hero) = before.heroes.first() else {
            return;
        };
        if before.free_preset_slots().next().is_none() {
            return;
        }
        let req = BuildRequest {
            hero_type: hero.hero_type,
            vessel_id: hero.vessels().next().unwrap().vessel_id,
            relics: before.relics.iter().take(2).map(|r| r.ga_handle).fold(
                [0; RELIC_SLOTS],
                |mut a, h| {
                    let at = a.iter().position(|&x| x == 0).unwrap();
                    a[at] = h;
                    a
                },
            ),
            name: "NR sl2 test".into(),
        };
        let e = apply_to_file(&path, SaveKind::Sl2, 0, &req, &|| false).unwrap_err();
        assert!(matches!(e, ApplyError::Sl2WriteRefused));
        assert_eq!(fs::read(&path).unwrap(), original);

        let backup = apply_sl2(&path, &req).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), original);
        let after_bytes = fs::read(&path).unwrap();
        let after = profile_of(&after_bytes);
        assert_eq!(after.relics, before.relics);
        assert_eq!(after.heroes, before.heroes);
        assert_eq!(after.layout, before.layout);
        let added: Vec<_> = after
            .presets
            .iter()
            .zip(&before.presets)
            .filter(|(a, b)| a.valid && !b.valid)
            .collect();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].0.name, "NR sl2 test");
        for (a, b) in after
            .presets
            .iter()
            .zip(&before.presets)
            .filter(|(_, b)| b.valid)
        {
            assert_eq!(
                (&a.name, a.relics, a.vessel_id),
                (&b.name, b.relics, b.vessel_id)
            );
        }
        let c = Container::from_bytes(after_bytes).unwrap();
        let bad_before = Container::from_bytes(original.clone())
            .unwrap()
            .verify_checksums();
        assert!(c.verify_checksums().iter().all(|i| bad_before.contains(i)));
    }

    #[test]
    fn batch_adds_in_order_with_one_backup() {
        let (dir, path, original) = setup(3, "NR0000.co2");
        let reqs = [named("T9 curse 1x"), named("T9 curse 2x")];
        let backup = apply_builds_to_file(&path, SaveKind::Co2, 0, &reqs, &|| false).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), original);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        let p = profile_of(&fs::read(&path).unwrap());
        let valid: Vec<_> = p.presets.iter().filter(|p| p.valid).collect();
        assert_eq!(valid.len(), 5);
        assert_eq!(
            valid.iter().map(|p| p.counter).collect::<Vec<_>>(),
            [2, 3, 4, 1, 0]
        );
        assert_eq!(valid[3].name, "T9 curse 1x");
        assert_eq!(valid[4].name, "T9 curse 2x");
    }

    #[test]
    fn batch_refuses_duplicate_names_and_writes_nothing() {
        let (dir, path, original) = setup(3, "NR0000.co2");
        // "A" is the name of the first synthetic preset.
        let e = apply_builds_to_file(&path, SaveKind::Co2, 0, &[named("x"), named("A")], &|| {
            false
        })
        .unwrap_err();
        assert!(matches!(e, ApplyError::DuplicateName(n) if n == "A"));
        let e = apply_builds_to_file(&path, SaveKind::Co2, 0, &[named("x"), named("x")], &|| {
            false
        })
        .unwrap_err();
        assert!(matches!(e, ApplyError::DuplicateName(n) if n == "x"));
        assert_untouched(&dir, &path, &original);
        let e =
            apply_builds_to_file(&path, SaveKind::Sl2, 0, &[named("y")], &|| false).unwrap_err();
        assert!(matches!(e, ApplyError::Sl2WriteRefused));
        let e = apply_builds_to_file(&path, SaveKind::Co2, 0, &[named("y")], &|| true).unwrap_err();
        assert!(matches!(e, ApplyError::GameRunning));
        assert_untouched(&dir, &path, &original);
    }

    fn select_names(names: &'static [&'static str]) -> impl Fn(&Preset) -> bool {
        move |p| names.contains(&p.name.as_str())
    }

    #[test]
    fn removal_compacts_and_keeps_counters_dense() {
        // Presets A..E at 0..4 with counters 0..4.
        let (bytes, _) = build_save(5);
        let bytes = patch(bytes, |d, p| {
            let at = p.layout.payload_offset() + 12;
            d[at + 1] = 2; // hero 1 -> C
            d[at + 36 + 1] = 3; // hero 2 -> D
        });
        let (out, removed) =
            remove_presets_in_bytes(bytes.clone(), SaveKind::Co2, 0, &select_names(&["B", "D"]))
                .unwrap();
        assert_eq!(removed, ["B", "D"]);
        let p = profile_of(&out);
        let valid: Vec<_> = p.presets.iter().filter(|p| p.valid).collect();
        assert_eq!(
            valid
                .iter()
                .map(|p| (p.index, p.name.as_str(), p.counter))
                .collect::<Vec<_>>(),
            [(0, "A", 0), (1, "C", 1), (2, "E", 2)]
        );
        for free in &p.presets[3..5] {
            assert!(!free.valid && free.name.is_empty() && free.vessel_id == u32::MAX);
            assert_eq!(free.relics, [0; 6]);
        }
        // Moved preset kept its content; hero 1 follows C, hero 2 is unset.
        assert_eq!(valid[1].relics[0], RELIC_A);
        assert_eq!(p.heroes[0].cur_preset_idx, Some(1));
        assert_eq!(p.heroes[1].cur_preset_idx, None);
        assert_eq!(p.relics, profile_of(&bytes).relics);
    }

    #[test]
    fn removal_leaves_other_slots_when_the_array_has_holes() {
        let (bytes, _) = build_save(4);
        // Free slot 1 by hand: valid presets are 0, 2, 3.
        let bytes = patch(bytes, |d, p| {
            let o = p.presets[1].offset;
            d[o..o + PRESET_SIZE].fill(0);
            d[o + 0x2C..o + 0x30].copy_from_slice(&u32::MAX.to_le_bytes());
        });
        let (out, removed) =
            remove_presets_in_bytes(bytes, SaveKind::Co2, 0, &select_names(&["D"])).unwrap();
        assert_eq!(removed, ["D"]);
        let p = profile_of(&out);
        let valid: Vec<_> = p.presets.iter().filter(|p| p.valid).collect();
        assert_eq!(
            valid
                .iter()
                .map(|p| (p.index, p.name.as_str(), p.counter))
                .collect::<Vec<_>>(),
            [(0, "A", 0), (2, "C", 2)]
        );
    }

    #[test]
    fn removal_with_no_match_changes_nothing_and_sl2_is_refused() {
        let (dir, path, original) = setup(3, "NR0000.co2");
        let out =
            remove_presets_from_file(&path, SaveKind::Co2, 0, &select_names(&["nope"]), &|| false)
                .unwrap();
        assert_eq!(
            out,
            RemoveOutcome {
                removed: vec![],
                backup: None
            }
        );
        assert_untouched(&dir, &path, &original);
        let e =
            remove_presets_from_file(&path, SaveKind::Sl2, 0, &|_| true, &|| false).unwrap_err();
        assert!(matches!(e, ApplyError::Sl2WriteRefused));
        let e = remove_presets_from_file(&path, SaveKind::Co2, 0, &|_| true, &|| true).unwrap_err();
        assert!(matches!(e, ApplyError::GameRunning));
        assert_untouched(&dir, &path, &original);
    }

    #[test]
    fn add_then_remove_restores_the_presets() {
        let (bytes, _) = build_save(3);
        let before = profile_of(&bytes);
        let added = apply_builds_to_bytes(
            bytes,
            SaveKind::Co2,
            0,
            &[named("T2 a"), named("T2 b")],
            now(),
            0,
        )
        .unwrap();
        let (out, removed) =
            remove_presets_in_bytes(added, SaveKind::Co2, 0, &|p| p.name.starts_with("T2 "))
                .unwrap();
        assert_eq!(removed, ["T2 a", "T2 b"]);
        assert_eq!(profile_of(&out).presets, before.presets);
    }
}
