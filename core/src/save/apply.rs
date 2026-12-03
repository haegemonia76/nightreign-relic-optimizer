//! Apply a build: write one preset into a save file (ADR 0002).
//!
//! Policy, in order: only `.co2` may be written (`.sl2` is refused, there is
//! no bypass), the game must not be running, every relic handle and the
//! vessel must exist in the chosen Profile, a free preset slot must exist.
//! Only then is a timestamped backup written next to the save (the write is
//! refused when the backup cannot be made) and the new file replaces the old
//! one atomically (temp file in the same directory, then rename).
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
//! The maintainer must verify manually in the game that the preset appears;
//! that cannot be automated.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use thiserror::Error;

use super::container::{Container, ContainerError};
use super::profile::{PRESET_SIZE, Profile, ProfileError, RELIC_SLOTS};
use crate::locate::{LocateError, SaveCandidate, SaveKind};

/// Maximum preset name length in UTF-16 units.
pub const PRESET_NAME_MAX_UNITS: usize = 18;
/// Seconds between 1601-01-01 and 1970-01-01.
const FILETIME_UNIX_EPOCH_SECS: u64 = 11_644_473_600;
/// Process names that mean the game is running (compared case-insensitively).
const GAME_PROCESSES: [&str; 2] = ["nightreign.exe", "start_protected_game.exe"];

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
    /// `.sl2` writes are refused by policy (ADR 0002); there is no bypass.
    #[error("writing .sl2 saves is refused (ADR 0002): work on the .co2 file instead")]
    Sl2WriteRefused,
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

/// Whether a Nightreign process (`nightreign.exe`, `start_protected_game.exe`)
/// is running. Linux: scans `/proc/*/comm` and `/proc/*/cmdline` (the game
/// runs under Proton, where the Wine process keeps the `.exe` name). Windows:
/// parses `tasklist`. Other systems: `false`.
pub fn game_running() -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new("tasklist")
            .args(["/FO", "CSV", "/NH"])
            .output()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .to_ascii_lowercase()
                    .lines()
                    .any(|l| GAME_PROCESSES.iter().any(|p| l.contains(p)))
            })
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
    #[cfg(not(unix))]
    {
        0
    }
}

/// Parses `+HHMM` / `-HHMM`.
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
    if kind == SaveKind::Sl2 {
        return Err(ApplyError::Sl2WriteRefused);
    }
    let mut container = Container::from_bytes(bytes)?;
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
    Ok(container.to_bytes())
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
    apply_to_file_at(
        path,
        kind,
        profile_index,
        request,
        probe,
        SystemTime::now(),
        local_utc_offset_secs(),
    )
}

fn apply_to_file_at(
    path: &Path,
    kind: SaveKind,
    profile_index: usize,
    request: &BuildRequest,
    probe: &dyn GameProbe,
    now: SystemTime,
    utc_offset: i64,
) -> Result<PathBuf, ApplyError> {
    if kind == SaveKind::Sl2 {
        return Err(ApplyError::Sl2WriteRefused);
    }
    if probe.game_running() {
        return Err(ApplyError::GameRunning);
    }
    let original = fs::read(path).map_err(io_err(path))?;
    let new = apply_to_bytes(
        original.clone(),
        kind,
        profile_index,
        request,
        now,
        utc_offset,
    )?;

    let dir = path.parent().unwrap_or(Path::new("."));
    let name = file_name(path);
    let backup = dir.join(format!("{name}.bak-{}", stamp(now, utc_offset)));
    write_new(&backup, &original).map_err(|source| ApplyError::BackupFailed {
        path: backup.clone(),
        source,
    })?;

    let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    let result = (|| {
        write_new(&tmp, &new).map_err(io_err(&tmp))?;
        if let Ok(meta) = fs::metadata(path) {
            fs::set_permissions(&tmp, meta.permissions()).map_err(io_err(&tmp))?;
        }
        fs::rename(&tmp, path).map_err(io_err(path))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map(|()| backup)
}

/// Adds the preset of `request` to Profile `profile_index` of the save at
/// `path` (kind taken from the extension), using the real process list to
/// refuse while the game runs. Returns the backup path.
pub fn apply_build(
    path: &Path,
    profile_index: usize,
    request: &BuildRequest,
) -> Result<PathBuf, ApplyError> {
    let kind = SaveCandidate::from_path(path)?.kind;
    apply_to_file(path, kind, profile_index, request, &SystemProbe)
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
        apply_to_file_at(path, kind, 0, req, &|| false, now(), 3600)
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
        let e =
            apply_to_file_at(&path, SaveKind::Co2, 0, &request(), &|| true, now(), 0).unwrap_err();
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
            apply_to_file_at(&path, SaveKind::Co2, 5, &request(), &|| false, now(), 0),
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
}
