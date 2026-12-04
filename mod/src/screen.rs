//! Read-only detection of the relic screen (ADR 0007, slice 6, issue #28).
//!
//! # What was found statically
//!
//! The dialogs of the relic screen (`AntiqueEquipDialog`,
//! `AntiqueStandPresetDialog`, `AntiquePresetNameEditDialog`, built on
//! `AntiqueDialogBase`) are heap objects: the creator of the equip dialog
//! (RVA `0x91d2d0`) allocates `0x13fe8` bytes through the game allocator,
//! calls the constructor (`0x919fa0`) and then a virtual (`+0x98`) on the
//! result. The constructor chain (`0x919fa0` -> `0x9123d0` -> `0x78a890`) is
//! obfuscated with Arxan junk and no static registry of open dialogs (a menu
//! manager list reachable from `CSMenuManImp`) was found in reasonable effort.
//! So the chain walk the issue prefers is not available; this module uses the
//! fallback.
//!
//! # Method: bounded heap scan
//!
//! A live C++ object starts with its vtable pointer. The scan walks the
//! address space with `VirtualQuery`, reads committed private read/write
//! regions (`PAGE_READWRITE` only: no guard, no execute, no image, no mapped
//! files) in 1 MiB chunks and counts 8-byte aligned words equal to the vtable
//! address of each class. Each hit is a candidate live instance.
//!
//! * **Never automatic.** Only an app request starts a scan.
//! * **Bounded.** At most [`MAX_BYTES`] bytes and [`MAX_MILLIS`] ms per scan;
//!   a scan that stops early says so (`complete: false`) and a "none found"
//!   from it is not trusted.
//! * **Gentle.** One pause of [`PAUSE_MICROS`] us after every
//!   [`PAUSE_EVERY`] bytes, on the probe thread (never a game thread).
//! * **Self-hit free.** The scan's own buffer, the scanning thread's stack
//!   window, and the vtable values (kept XOR-encoded, never as plain words in
//!   the mod's memory) are excluded.
//! * **Read-only.** No write, no protection change, no hook, no game call;
//!   reads use the validated [`MemoryReader`].
//!
//! # Evidence rule: a count never decides
//!
//! The first real run showed the equip dialogs are pooled: two
//! `AntiqueEquipDialog` objects exist from the title screen on, at the same
//! addresses in every observation, so the number of instances does not follow
//! the screen. Extra hits that appear while a screen is open lie in thread
//! stacks (stale copies of the pointer), which are not objects. Therefore:
//!
//! * `count` is the number of **heap** hits; hits inside a thread stack (the
//!   TEB `StackBase`/`DeallocationStack` range of every thread of the process)
//!   are reported separately as `stack_hits`;
//! * `relic_list_open` is always `None` and no `Screen` message is published
//!   until a validated discriminator exists. The only candidate is a state
//!   field inside the persistent objects, which the capture mode
//!   ([`capture`]) lets the maintainer find by differential analysis;
//! * `hero_type` is always `None` for the same reason.

use std::time::{Duration, Instant};

use nr_proto::{
    CapturedObject, ObjectsSnapshot, ScreenClass, ScreenScanInfo, ScreenSnapshot, ScreenWord,
};

use crate::probe::{MemoryReader, plausible_pointer};
use crate::signatures::VTABLES;

/// Classes scanned for, with the vtable name in [`VTABLES`], in report order.
pub const CLASS_NAMES: [&str; 5] = [
    "AntiqueEquipDialog",
    "AntiqueStandPresetDialog",
    "AntiquePresetNameEditDialog",
    "AntiqueDialogBase",
    "AntiqueStandViewItemList",
];

/// Most bytes read per scan.
pub const MAX_BYTES: u64 = 12 << 30;
/// Longest scan.
pub const MAX_MILLIS: u64 = 10_000;
/// Bytes read between two pauses.
pub const PAUSE_EVERY: u64 = 4 << 20;
/// Length of a pause.
pub const PAUSE_MICROS: u64 = 1_000;
/// Read chunk.
const CHUNK: usize = 1 << 20;
/// Most addresses reported per class.
const MAX_ADDRESSES: usize = 8;
/// Bytes dumped of the first instance.
const DUMP_LEN: usize = 0x40;
/// Offsets the ADR names for the preset dialog's update function
/// (`AntiqueStandPresetDialog`), read raw for diagnosis only.
const PRESET_DIALOG_WORDS: [u32; 5] = [0xEB8, 0xC29, 0x17B8, 0x2C30, 0x295C];
/// `PAGE_READWRITE`.
const PAGE_READWRITE: u32 = 0x04;
/// Key the vtable values are XOR-encoded with while scanning.
const KEY: u64 = 0xA5A5_5A5A_C3C3_3C3C;

/// What `VirtualQuery` tells about the region containing an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionInfo {
    /// First byte of the region.
    pub base: u64,
    /// Size in bytes.
    pub size: u64,
    /// `MEM_COMMIT`.
    pub committed: bool,
    /// `MEM_PRIVATE` (heap, stacks), not image or mapped file.
    pub private: bool,
    /// Page protection flags.
    pub protect: u32,
}

impl RegionInfo {
    /// Whether the scan reads this region: committed private memory with
    /// exactly `PAGE_READWRITE` (guard pages and no-access pages carry other
    /// bits and are excluded).
    pub fn scannable(&self) -> bool {
        self.committed && self.private && self.protect == PAGE_READWRITE
    }
}

/// The stack of one thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadStack {
    /// Thread id.
    pub thread_id: u32,
    /// Low end of the reservation (`DeallocationStack`).
    pub low: u64,
    /// High end (`StackBase`).
    pub high: u64,
    /// Win32 start address of the thread (`0` when unknown), to tell the game's
    /// threads apart.
    pub start_address: u64,
}

impl ThreadStack {
    /// The `(low, high)` range.
    pub fn range(&self) -> (u64, u64) {
        (self.low, self.high)
    }
}

/// The ranges of `stacks`.
pub fn stack_ranges(stacks: &[ThreadStack]) -> Vec<(u64, u64)> {
    stacks.iter().map(ThreadStack::range).collect()
}

/// An address space that can be walked region by region.
pub trait AddressSpace: MemoryReader {
    /// The region containing `addr`, or the next one above it; `None` past the
    /// end of the address space.
    fn region_at(&self, addr: u64) -> Option<RegionInfo>;

    /// The stacks of all threads of the process; empty when they cannot be
    /// determined.
    fn thread_stacks(&self) -> Vec<ThreadStack> {
        Vec::new()
    }
}

/// Time source and throttle of a scan; injectable for tests.
pub trait Pace {
    /// Milliseconds since the scan started.
    fn elapsed_ms(&self) -> u64;
    /// Called after every [`PAUSE_EVERY`] bytes: yield the CPU a little.
    fn pause(&mut self);
}

/// Real clock and sleep.
pub struct RealPace {
    start: Instant,
}

impl RealPace {
    /// Starts the clock.
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Default for RealPace {
    fn default() -> Self {
        Self::new()
    }
}

impl Pace for RealPace {
    fn elapsed_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
    fn pause(&mut self) {
        std::thread::sleep(Duration::from_micros(PAUSE_MICROS));
    }
}

/// One scan target: class name and its (encoded) vtable address.
#[derive(Debug, Clone, Copy)]
pub struct Target {
    /// Class name.
    pub class: &'static str,
    encoded: u64,
}

impl Target {
    /// Whether `word` (a value read from memory) is this class's vtable.
    pub fn matches(&self, word: u64) -> bool {
        word ^ KEY == self.encoded
    }

    /// Target for `class` whose vtable is at `base + rva`; the address is
    /// stored XOR-encoded so it never sits in memory as a plain word.
    pub fn new(class: &'static str, base: u64, rva: u64) -> Self {
        Self {
            class,
            encoded: (base + rva) ^ KEY,
        }
    }
}

/// More `Antique*` classes of the relic screen (every RTTI class with
/// `Antique` in its name that has a vtable), pinned here because
/// `signatures.rs` does not list them: (class, RVA of its vtable). Verified
/// against the real exe by an ignored test.
pub const EXTRA_CLASSES: [(&str, u32); 9] = [
    ("AntiqueFilterDialog", 0x2c4_c358),
    ("AntiqueSortDialog", 0x2c4_ce50),
    ("AntiqueSortFilterTopDialog", 0x2c4_d150),
    ("AntiqueListStatusViewParts", 0x2c4_c9a8),
    ("AntiqueStandViewItem", 0x2c4_6c50),
    ("AntiqueStandViewParts", 0x2c4_dd70),
    ("AntiqueStatusViewParts", 0x2c4_dde8),
    ("AntiqueViewModel", 0x2c4_6bd0),
    ("AntiqueStandSlotStatusData", 0x2c4_6c00),
];

/// The targets for the module at `base`: the five core classes (pinned vtable
/// RVAs of [`VTABLES`]) followed by [`EXTRA_CLASSES`]. Classes whose RVA is
/// not pinned are left out.
pub fn targets(base: u64) -> Vec<Target> {
    let core = CLASS_NAMES.iter().filter_map(|name| {
        let rva = VTABLES.iter().find(|v| v.name == *name)?.expected_rva?;
        Some(Target::new(name, base, u64::from(rva)))
    });
    let extra = EXTRA_CLASSES
        .iter()
        .map(|&(name, rva)| Target::new(name, base, u64::from(rva)));
    core.chain(extra).collect()
}

/// The upper 32 bits shared by all encoded targets, for a one-compare reject
/// of almost every word; `None` when they differ.
fn common_hi(targets: &[Target]) -> Option<u64> {
    let hi = targets.first()?.encoded >> 32;
    targets.iter().all(|t| t.encoded >> 32 == hi).then_some(hi)
}

/// Hits of one class.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClassHits {
    /// Number of heap hits (objects).
    pub count: u32,
    /// The first few heap addresses.
    pub addresses: Vec<u64>,
    /// Number of hits inside a thread stack (not objects).
    pub stack_count: u32,
    /// The first few stack addresses.
    pub stack_addresses: Vec<u64>,
}

/// Raw result of a scan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanResult {
    /// Hits per target, in target order.
    pub hits: Vec<ClassHits>,
    /// Cost and coverage.
    pub info: ScreenScanInfo,
}

/// Scans the address space for objects whose first word is one of the
/// `targets`' vtables. `exclude` lists address ranges (start, end) whose hits
/// are ignored (the caller's own stack); the scan's buffer is excluded too.
/// Hits inside one of `stacks` (thread stacks) are counted apart from heap
/// hits.
pub fn scan<S: AddressSpace>(
    space: &S,
    targets: &[Target],
    exclude: &[(u64, u64)],
    stacks: &[(u64, u64)],
    pace: &mut dyn Pace,
) -> ScanResult {
    let mut buf = vec![0u8; CHUNK];
    let own = (buf.as_ptr() as u64, buf.as_ptr() as u64 + CHUNK as u64);
    let mut result = ScanResult {
        hits: vec![ClassHits::default(); targets.len()],
        info: ScreenScanInfo {
            method: "heap_scan".into(),
            ..ScreenScanInfo::default()
        },
    };
    let mut since_pause = 0u64;
    let mut addr = 0x1_0000u64;
    let mut complete = true;
    'regions: while let Some(region) = space.region_at(addr) {
        let end = region.base.saturating_add(region.size);
        if end <= addr {
            break;
        }
        if region.scannable() {
            result.info.regions_scanned += 1;
            let mut at = region.base.max(addr);
            while at < end {
                if result.info.bytes_scanned >= MAX_BYTES {
                    result.info.stopped_by = Some("byte_budget".into());
                    complete = false;
                    break 'regions;
                }
                if pace.elapsed_ms() >= MAX_MILLIS {
                    result.info.stopped_by = Some("time_budget".into());
                    complete = false;
                    break 'regions;
                }
                let n = ((end - at) as usize).min(CHUNK) & !7;
                if n == 0 {
                    break;
                }
                if space.read(at, &mut buf[..n]) {
                    result.info.bytes_scanned += n as u64;
                    scan_chunk(
                        &buf[..n],
                        at,
                        targets,
                        &mut result.hits,
                        exclude,
                        stacks,
                        own,
                    );
                } else {
                    result.info.chunks_unreadable += 1;
                }
                at += n as u64;
                since_pause += n as u64;
                if since_pause >= PAUSE_EVERY {
                    since_pause = 0;
                    pace.pause();
                }
            }
        }
        addr = end;
    }
    result.info.duration_ms = pace.elapsed_ms();
    result.info.complete = complete;
    result
}

fn scan_chunk(
    chunk: &[u8],
    at: u64,
    targets: &[Target],
    hits: &mut [ClassHits],
    exclude: &[(u64, u64)],
    stacks: &[(u64, u64)],
    own: (u64, u64),
) {
    let hi = common_hi(targets);
    for (i, w) in chunk.chunks_exact(8).enumerate() {
        let v = u64::from_le_bytes(w.try_into().expect("8 bytes")) ^ KEY;
        // Cheap reject: every target shares the module's upper bits.
        if hi.is_some_and(|h| v >> 32 != h) {
            continue;
        }
        let Some(t) = targets.iter().position(|t| t.encoded == v) else {
            continue;
        };
        let a = at + (i as u64) * 8;
        if (own.0..own.1).contains(&a) || exclude.iter().any(|&(s, e)| (s..e).contains(&a)) {
            continue;
        }
        let h = &mut hits[t];
        if stacks.iter().any(|&(s, e)| (s..e).contains(&a)) {
            h.stack_count += 1;
            if h.stack_addresses.len() < MAX_ADDRESSES {
                h.stack_addresses.push(a);
            }
        } else {
            h.count += 1;
            if h.addresses.len() < MAX_ADDRESSES {
                h.addresses.push(a);
            }
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Builds the snapshot from a scan: per-class counts, optional dumps of the
/// first instance of each class, the derived state. `hero_byte` is the value
/// read through the probe chain.
pub fn snapshot<R: MemoryReader>(
    reader: &R,
    targets: &[Target],
    result: &ScanResult,
    stacks: &[ThreadStack],
    dump: bool,
    hero_byte: Option<u8>,
) -> ScreenSnapshot {
    let mut notes = Vec::new();
    let classes: Vec<ScreenClass> = targets
        .iter()
        .zip(&result.hits)
        .map(|(t, h)| {
            let mut class = ScreenClass {
                class: t.class.to_owned(),
                count: h.count,
                addresses: h.addresses.iter().map(|a| format!("{a:#x}")).collect(),
                stack_hits: h.stack_count,
                stack_addresses: h
                    .stack_addresses
                    .iter()
                    .map(|a| format!("{a:#x}"))
                    .collect(),
                stack_keys: h
                    .stack_addresses
                    .iter()
                    .map(|&a| stack_key(t.class, a, stacks))
                    .collect(),
                dump: None,
                words: Vec::new(),
            };
            if let (true, Some(&first)) = (dump, h.addresses.first()) {
                let mut raw = [0u8; DUMP_LEN];
                if plausible_pointer(first) && reader.read(first, &mut raw) {
                    class.dump = Some(hex(&raw));
                } else {
                    notes.push(format!("{}: dump at {first:#x} not readable", t.class));
                }
                if t.class == "AntiqueStandPresetDialog" {
                    for off in PRESET_DIALOG_WORDS {
                        let mut w = [0u8; 4];
                        if reader.read(first + u64::from(off), &mut w) {
                            class.words.push(ScreenWord {
                                offset: off,
                                value: u32::from_le_bytes(w),
                            });
                        }
                    }
                }
            }
            class
        })
        .collect();
    if !result.info.complete {
        notes.push(format!(
            "scan stopped early ({}): counts of 0 prove nothing",
            result.info.stopped_by.as_deref().unwrap_or("unknown")
        ));
    }
    if result.info.chunks_unreadable > 0 {
        notes.push(format!(
            "{} chunks were not readable and skipped",
            result.info.chunks_unreadable
        ));
    }
    ScreenSnapshot {
        relic_list_open: None,
        classes,
        scan: result.info.clone(),
        hero_byte,
        hero_type: None,
        notes,
    }
}

/// Bytes captured per object of `class`: the creator's allocation size where
/// it was found statically (`AntiqueEquipDialog`: `0x13fe8` at `0x91d2d0`;
/// `AntiqueStandPresetDialog`: `0x3580`, ADR 0007), `0x4000` otherwise (the
/// creators of the other classes hide their size behind Arxan junk).
pub fn class_size(class: &str) -> u32 {
    match class {
        "AntiqueEquipDialog" => 0x13fe8,
        "AntiqueStandPresetDialog" => 0x3580,
        _ => 0x4000,
    }
}

/// Most bytes in one capture.
pub const CAPTURE_TOTAL: usize = 512 << 10;
/// Read granularity of a capture; a failing piece ends the object's bytes.
const CAPTURE_PIECE: usize = 0x1000;

/// Reads the persistent dialog objects at `objects` (target index, address),
/// typically the heap hits of the last scan. Each object's first word is
/// re-checked against its class vtable first; a mismatch (freed or reused
/// memory) is noted and the object skipped. Bytes are read piecewise; an
/// unreadable piece ends the object's bytes (the prefix is kept). The total is
/// capped at [`CAPTURE_TOTAL`]. `max_per_object` (0 = per-class sizes) lowers
/// the per-object size.
pub fn capture<R: MemoryReader>(
    reader: &R,
    targets: &[Target],
    objects: &[(usize, u64)],
    max_per_object: u32,
    hero_byte: Option<u8>,
) -> ObjectsSnapshot {
    let mut snap = ObjectsSnapshot {
        hero_byte,
        ..ObjectsSnapshot::default()
    };
    let mut total = 0usize;
    for &(ci, addr) in objects {
        let Some(t) = targets.get(ci) else { continue };
        let mut first = [0u8; 8];
        if !plausible_pointer(addr)
            || !reader.read(addr, &mut first)
            || !t.matches(u64::from_le_bytes(first))
        {
            snap.notes
                .push(format!("{} at {addr:#x} is stale, skipped", t.class));
            continue;
        }
        let mut expected = class_size(t.class);
        if max_per_object > 0 {
            expected = expected.min(max_per_object);
        }
        if total + expected as usize > CAPTURE_TOTAL {
            snap.notes.push(format!(
                "{} at {addr:#x} skipped: capture cap of {CAPTURE_TOTAL} bytes",
                t.class
            ));
            continue;
        }
        let mut bytes = Vec::with_capacity(expected as usize);
        while bytes.len() < expected as usize {
            let n = CAPTURE_PIECE.min(expected as usize - bytes.len());
            let mut piece = vec![0u8; n];
            if !reader.read(addr + bytes.len() as u64, &mut piece) {
                snap.notes.push(format!(
                    "{} at {addr:#x}: unreadable from offset {:#x}",
                    t.class,
                    bytes.len()
                ));
                break;
            }
            bytes.extend_from_slice(&piece);
        }
        total += bytes.len();
        snap.objects.push(CapturedObject {
            class: t.class.to_owned(),
            address: addr,
            expected,
            bytes,
            key: None,
        });
    }
    snap
}

/// Stable identity of a stack-resident hit: class, owning thread and the
/// offset of the hit from the stack base, so it can be matched across captures
/// although the addresses move. `t?` when no known stack contains `addr`.
pub fn stack_key(class: &str, addr: u64, stacks: &[ThreadStack]) -> String {
    match stacks.iter().find(|t| (t.low..t.high).contains(&addr)) {
        Some(t) => format!("stack:{class}:t{}:+{:#x}", t.thread_id, t.high - addr),
        None => format!("stack:{class}:t?:{addr:#x}"),
    }
}

/// A hit of a stack scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackHit {
    /// Index into the targets.
    pub target: usize,
    /// Owning thread.
    pub thread_id: u32,
    /// Address of the vtable word.
    pub address: u64,
}

/// Result of [`scan_stacks`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StackScan {
    /// All hits, in stack then address order.
    pub hits: Vec<StackHit>,
    /// Bytes of stack read.
    pub bytes_scanned: u64,
    /// Stacks examined.
    pub stacks_scanned: u32,
}

/// Scans only the committed, readable part of the given thread stacks for the
/// vtables of `targets`: the regions inside each reservation with exactly
/// `PAGE_READWRITE` (the guard page and the uncommitted part below it are
/// never read). `exclude` lists windows to ignore (the scanning thread's own
/// stack); the scan buffer is excluded too. A few MiB in total, fast enough to
/// repeat.
pub fn scan_stacks<S: AddressSpace>(
    space: &S,
    targets: &[Target],
    stacks: &[ThreadStack],
    exclude: &[(u64, u64)],
) -> StackScan {
    let mut buf = vec![0u8; CHUNK];
    let own = (buf.as_ptr() as u64, buf.as_ptr() as u64 + CHUNK as u64);
    let mut out = StackScan::default();
    let hi = common_hi(targets);
    for st in stacks {
        out.stacks_scanned += 1;
        let mut addr = st.low;
        while addr < st.high {
            let Some(region) = space.region_at(addr) else {
                break;
            };
            let end = region.base.saturating_add(region.size).min(st.high);
            if end <= addr {
                break;
            }
            if region.scannable() {
                let mut at = region.base.max(addr);
                while at < end {
                    let n = ((end - at) as usize).min(CHUNK) & !7;
                    if n == 0 {
                        break;
                    }
                    if space.read(at, &mut buf[..n]) {
                        out.bytes_scanned += n as u64;
                        for (i, w) in buf[..n].chunks_exact(8).enumerate() {
                            let v = u64::from_le_bytes(w.try_into().expect("8 bytes")) ^ KEY;
                            if hi.is_some_and(|h| v >> 32 != h) {
                                continue;
                            }
                            let Some(t) = targets.iter().position(|t| t.encoded == v) else {
                                continue;
                            };
                            let a = at + (i as u64) * 8;
                            if (own.0..own.1).contains(&a)
                                || exclude.iter().any(|&(s, e)| (s..e).contains(&a))
                            {
                                continue;
                            }
                            out.hits.push(StackHit {
                                target: t,
                                thread_id: st.thread_id,
                                address: a,
                            });
                        }
                    }
                    at += n as u64;
                }
            }
            addr = end;
        }
    }
    out
}

/// Bytes captured on each side of a stack hit.
pub const WINDOW_HALF: u64 = 0x100;

/// Reads the memory of each stack hit: the `#win` window of
/// [`WINDOW_HALF`] bytes on each side (clamped to the committed region and the
/// stack range) and the `#obj` bytes from the hit on, as if it were the object
/// base, up to [`class_size`] (clamped the same way). Keys are
/// [`stack_key`] plus the suffix. The total is capped at [`CAPTURE_TOTAL`].
pub fn stack_objects<S: AddressSpace>(
    space: &S,
    targets: &[Target],
    scan: &StackScan,
    stacks: &[ThreadStack],
) -> (Vec<CapturedObject>, Vec<String>) {
    let mut objects = Vec::new();
    let mut notes = Vec::new();
    let mut total = 0usize;
    for hit in &scan.hits {
        let Some(t) = targets.get(hit.target) else {
            continue;
        };
        let Some(st) = stacks.iter().find(|s| s.thread_id == hit.thread_id) else {
            continue;
        };
        let Some(region) = space.region_at(hit.address) else {
            continue;
        };
        let (rlo, rhi) = (
            region.base.max(st.low),
            region.base.saturating_add(region.size).min(st.high),
        );
        let key = stack_key(t.class, hit.address, stacks);
        let win_lo = hit.address.saturating_sub(WINDOW_HALF).max(rlo);
        let win_hi = (hit.address + WINDOW_HALF).min(rhi);
        let obj_hi = (hit.address + u64::from(class_size(t.class))).min(rhi);
        for (suffix, lo, hi, expected) in [
            ("#win", win_lo, win_hi, (2 * WINDOW_HALF) as u32),
            ("#obj", hit.address, obj_hi, class_size(t.class)),
        ] {
            if hi <= lo {
                continue;
            }
            let len = (hi - lo) as usize;
            if total + len > CAPTURE_TOTAL {
                notes.push(format!("{key}{suffix} skipped: capture cap"));
                continue;
            }
            let mut bytes = vec![0u8; len];
            if !space.read(lo, &mut bytes) {
                notes.push(format!("{key}{suffix}: {lo:#x}+{len:#x} not readable"));
                continue;
            }
            total += len;
            objects.push(CapturedObject {
                class: t.class.to_owned(),
                address: lo,
                expected,
                bytes,
                key: Some(format!("{key}{suffix}")),
            });
        }
    }
    (objects, notes)
}

/// The reserved stack range of a thread from its TEB fields: `base` is
/// `StackBase` (high end), `limit` the current `StackLimit` and `dealloc`
/// `DeallocationStack` (the low end of the reservation, `0` when unknown).
/// `None` when the values are not a plausible stack of at most 256 MiB.
pub fn stack_range(base: u64, limit: u64, dealloc: u64) -> Option<(u64, u64)> {
    let low = if dealloc != 0 && dealloc <= limit {
        dealloc
    } else {
        limit
    };
    (plausible_pointer(low & !7)
        && low < base
        && base - low <= 256 << 20
        && plausible_pointer(base & !7))
    .then_some((low, base))
}

#[cfg(windows)]
impl AddressSpace for crate::probe::ProcessReader {
    fn thread_stacks(&self) -> Vec<ThreadStack> {
        use std::ffi::c_void;
        use std::mem::{size_of, transmute, zeroed};
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        };
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        use windows_sys::Win32::System::Threading::{GetCurrentProcessId, OpenThread};

        /// `THREAD_QUERY_LIMITED_INFORMATION`.
        const QUERY_LIMITED: u32 = 0x800;
        type NtQueryInformationThread =
            unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32;

        let wide: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        // SAFETY: ntdll is always loaded; the name is NUL terminated.
        let proc = unsafe {
            let m = GetModuleHandleW(wide.as_ptr());
            if m.is_null() {
                return Vec::new();
            }
            GetProcAddress(m, c"NtQueryInformationThread".as_ptr().cast())
        };
        let Some(proc) = proc else {
            return Vec::new();
        };
        // SAFETY: the export has exactly this signature.
        let query: NtQueryInformationThread = unsafe { transmute(proc) };
        let mut out = Vec::new();
        // SAFETY: plain Toolhelp enumeration; every handle opened is closed.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap.is_null() || snap as isize == -1 {
                return out;
            }
            let pid = GetCurrentProcessId();
            let mut e: THREADENTRY32 = zeroed();
            e.dwSize = size_of::<THREADENTRY32>() as u32;
            let mut more = Thread32First(snap, &mut e) != 0;
            while more {
                if e.th32OwnerProcessID == pid {
                    let th = OpenThread(QUERY_LIMITED, 0, e.th32ThreadID);
                    if !th.is_null() {
                        // THREAD_BASIC_INFORMATION: TebBaseAddress at +8.
                        let mut info = [0u64; 6];
                        let st = query(th, 0, info.as_mut_ptr().cast(), 48, std::ptr::null_mut());
                        CloseHandle(th);
                        if st >= 0 {
                            let teb = info[1];
                            let mut w = [0u8; 8];
                            let mut get = |off: u64| {
                                if self.read(teb + off, &mut w) {
                                    u64::from_le_bytes(w)
                                } else {
                                    0
                                }
                            };
                            let (base, limit, dealloc) = (get(8), get(0x10), get(0x1478));
                            if let Some((low, high)) = stack_range(base, limit, dealloc) {
                                // ThreadQuerySetWin32StartAddress.
                                let mut start = 0u64;
                                let th2 = OpenThread(QUERY_LIMITED, 0, e.th32ThreadID);
                                if !th2.is_null() {
                                    let _ = query(
                                        th2,
                                        9,
                                        (&raw mut start).cast(),
                                        8,
                                        std::ptr::null_mut(),
                                    );
                                    CloseHandle(th2);
                                }
                                out.push(ThreadStack {
                                    thread_id: e.th32ThreadID,
                                    low,
                                    high,
                                    start_address: start,
                                });
                            }
                        }
                    }
                }
                more = Thread32Next(snap, &mut e) != 0;
            }
            CloseHandle(snap);
        }
        out
    }

    fn region_at(&self, addr: u64) -> Option<RegionInfo> {
        use std::ffi::c_void;
        use std::mem::{size_of, zeroed};
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, VirtualQuery,
        };
        // SAFETY: `info` is a plain-old-data out parameter of the size passed;
        // VirtualQuery only reads the address space description.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { zeroed() };
        let got = unsafe {
            VirtualQuery(
                addr as usize as *const c_void,
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        (got != 0).then_some(RegionInfo {
            base: info.BaseAddress as usize as u64,
            size: info.RegionSize as u64,
            committed: info.State == MEM_COMMIT,
            private: info.Type == MEM_PRIVATE,
            protect: info.Protect,
        })
    }
}

/// An address window around the calling thread's stack, to exclude from a
/// scan run on this thread (stale spills of target values may live there).
pub fn own_stack_window() -> (u64, u64) {
    let marker = 0u8;
    let here = &marker as *const u8 as u64;
    (here.saturating_sub(2 << 20), here.saturating_add(1 << 20))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u64 = 0x7ff6_0000_0000;

    struct Space {
        regions: Vec<(RegionInfo, Vec<u8>)>,
        /// Ranges inside which reads fail although the region looks fine.
        bad: Vec<(u64, u64)>,
        reads: std::cell::Cell<u64>,
    }

    impl MemoryReader for Space {
        fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
            self.reads.set(self.reads.get() + 1);
            let end = addr + buf.len() as u64;
            if self.bad.iter().any(|&(s, e)| addr < e && end > s) {
                return false;
            }
            for (r, data) in &self.regions {
                if addr >= r.base && end <= r.base + data.len() as u64 {
                    let off = (addr - r.base) as usize;
                    buf.copy_from_slice(&data[off..off + buf.len()]);
                    return true;
                }
            }
            false
        }
    }

    impl AddressSpace for Space {
        fn region_at(&self, addr: u64) -> Option<RegionInfo> {
            self.regions
                .iter()
                .map(|(r, _)| *r)
                .filter(|r| r.base + r.size > addr)
                .min_by_key(|r| r.base)
        }
    }

    struct FakePace {
        now: u64,
        step: u64,
        pauses: u32,
    }

    impl Pace for FakePace {
        fn elapsed_ms(&self) -> u64 {
            self.now
        }
        fn pause(&mut self) {
            self.pauses += 1;
            self.now += self.step;
        }
    }

    fn pace() -> FakePace {
        FakePace {
            now: 0,
            step: 0,
            pauses: 0,
        }
    }

    fn region(base: u64, size: u64, protect: u32, private: bool, committed: bool) -> RegionInfo {
        RegionInfo {
            base,
            size,
            committed,
            private,
            protect,
        }
    }

    fn rw(base: u64, size: usize) -> (RegionInfo, Vec<u8>) {
        (
            region(base, size as u64, PAGE_READWRITE, true, true),
            vec![0; size],
        )
    }

    fn put(space: &mut Space, at: u64, v: u64) {
        for (r, data) in &mut space.regions {
            if at >= r.base && at + 8 <= r.base + data.len() as u64 {
                let off = (at - r.base) as usize;
                data[off..off + 8].copy_from_slice(&v.to_le_bytes());
                return;
            }
        }
        panic!("no region for {at:#x}");
    }

    fn space(regions: Vec<(RegionInfo, Vec<u8>)>) -> Space {
        Space {
            regions,
            bad: vec![],
            reads: Default::default(),
        }
    }

    fn vt(name: &str) -> u64 {
        BASE + u64::from(
            VTABLES
                .iter()
                .find(|v| v.name == name)
                .unwrap()
                .expected_rva
                .unwrap(),
        )
    }

    #[test]
    fn finds_instances_per_class_and_counts_all_of_them() {
        let mut s = space(vec![rw(0x2000_0000, 0x40_0000), rw(0x5000_0000, 0x1000)]);
        put(&mut s, 0x2000_0100, vt("AntiqueEquipDialog"));
        put(&mut s, 0x2010_0008, vt("AntiqueEquipDialog"));
        put(&mut s, 0x203F_FFF8, vt("AntiqueStandPresetDialog")); // chunk end
        put(&mut s, 0x2010_0000, vt("AntiqueEquipDialog") + 8); // near miss
        put(&mut s, 0x5000_0FF8, vt("AntiqueStandViewItemList"));
        let t = targets(BASE);
        assert_eq!(t.len(), 14);
        let r = scan(&s, &t, &[], &[], &mut pace());
        let counts: Vec<u32> = r.hits.iter().map(|h| h.count).collect();
        assert_eq!(counts[..5], [2, 1, 0, 0, 1]);
        assert!(counts[5..].iter().all(|&c| c == 0));
        assert_eq!(r.hits[0].addresses, [0x2000_0100, 0x2010_0008]);
        assert!(r.info.complete);
        assert_eq!(r.info.regions_scanned, 2);
        assert_eq!(r.info.bytes_scanned, 0x40_0000 + 0x1000);
        assert_eq!(r.info.method, "heap_scan");
    }

    #[test]
    fn only_committed_private_readwrite_regions_are_read() {
        let mk = |prot: u32, private: bool, committed: bool, base: u64| {
            let mut s = space(vec![(
                region(base, 0x1000, prot, private, committed),
                vec![0; 0x1000],
            )]);
            put(&mut s, base, vt("AntiqueEquipDialog"));
            let r = scan(&s, &targets(BASE), &[], &[], &mut pace());
            (r.hits[0].count, s.reads.get())
        };
        assert_eq!(mk(PAGE_READWRITE, true, true, 0x1000_0000), (1, 1));
        // execute-read-write, guard, no-access, readonly, writecopy: skipped.
        for prot in [0x40, 0x104, 0x01, 0x02, 0x08, 0x20] {
            assert_eq!(mk(prot, true, true, 0x1000_0000), (0, 0), "{prot:#x}");
        }
        // Image/mapped (not private) and reserved (not committed): skipped.
        assert_eq!(mk(PAGE_READWRITE, false, true, 0x1000_0000), (0, 0));
        assert_eq!(mk(PAGE_READWRITE, true, false, 0x1000_0000), (0, 0));
    }

    #[test]
    fn own_ranges_are_excluded_and_unreadable_chunks_are_skipped() {
        let mut s = space(vec![rw(0x2000_0000, 0x30_0000)]);
        put(&mut s, 0x2000_0000, vt("AntiqueEquipDialog"));
        put(&mut s, 0x2000_0010, vt("AntiqueEquipDialog"));
        put(&mut s, 0x2020_0000, vt("AntiqueEquipDialog"));
        s.bad = vec![(0x2010_0000, 0x2020_0000)]; // the second chunk
        let r = scan(
            &s,
            &targets(BASE),
            &[(0x2000_0000, 0x2000_0008)],
            &[],
            &mut pace(),
        );
        assert_eq!(
            r.hits[0].count, 2,
            "first excluded; third read, second lost"
        );
        assert_eq!(r.hits[0].addresses, [0x2000_0010, 0x2020_0000]);
        assert_eq!(r.info.chunks_unreadable, 1);
        assert_eq!(r.info.bytes_scanned, 0x20_0000);
        assert!(r.info.complete);
    }

    #[test]
    fn regions_are_walked_in_order_and_gaps_are_free() {
        let mut s = space(vec![rw(0x4000_0000, 0x1000), rw(0x1000_0000, 0x1000)]);
        put(&mut s, 0x1000_0000, vt("AntiqueDialogBase"));
        put(&mut s, 0x4000_0000, vt("AntiqueDialogBase"));
        let r = scan(&s, &targets(BASE), &[], &[], &mut pace());
        assert_eq!(r.hits[3].addresses, [0x1000_0000, 0x4000_0000]);
    }

    #[test]
    fn budgets_stop_the_scan_and_say_so() {
        let mut s = space(vec![rw(0x2000_0000, 0x100_0000)]);
        put(&mut s, 0x2000_0000, vt("AntiqueEquipDialog"));
        put(&mut s, 0x20F0_0000, vt("AntiqueEquipDialog"));
        // Time budget: every pause advances the clock by a second.
        let mut p = FakePace {
            now: 0,
            step: 6_000,
            pauses: 0,
        };
        let r = scan(&s, &targets(BASE), &[], &[], &mut p);
        assert!(!r.info.complete);
        assert_eq!(r.info.stopped_by.as_deref(), Some("time_budget"));
        assert_eq!(r.hits[0].count, 1, "the part before the stop was scanned");
        assert!(p.pauses >= 1 && p.pauses <= 2);
        // Throttling: a full scan pauses once per PAUSE_EVERY bytes.
        let mut p = pace();
        let r = scan(&s, &targets(BASE), &[], &[], &mut p);
        assert!(r.info.complete);
        assert_eq!(u64::from(p.pauses), 0x100_0000 / PAUSE_EVERY);
    }

    #[test]
    fn snapshot_dumps_the_first_instance_and_preset_words() {
        let mut s = space(vec![rw(0x2000_0000, 0x4000)]);
        put(&mut s, 0x2000_0100, vt("AntiqueStandPresetDialog"));
        s.regions[0].1[0x108] = 0xAB;
        let off = 0x2000_0100u64;
        let at = (off + 0x295C - 0x2000_0000) as usize;
        s.regions[0].1[at..at + 4].copy_from_slice(&3u32.to_le_bytes());
        let t = targets(BASE);
        let r = scan(&s, &t, &[], &[], &mut pace());
        let snap = snapshot(&s, &t, &r, &[], true, Some(3));
        let preset = snap
            .classes
            .iter()
            .find(|c| c.class == "AntiqueStandPresetDialog")
            .unwrap();
        assert_eq!(preset.count, 1);
        assert_eq!(preset.addresses, ["0x20000100"]);
        let dump = preset.dump.as_ref().unwrap();
        assert_eq!(dump.len(), 0x80);
        assert!(dump.starts_with(&hex(&vt("AntiqueStandPresetDialog").to_le_bytes())));
        // Byte 8 of the object is the 0xAB written above.
        assert_eq!(&dump[16..18], "ab");
        let w = preset.words.iter().find(|w| w.offset == 0x295C).unwrap();
        assert_eq!(w.value, 3);
        assert_eq!(snap.hero_byte, Some(3));
        assert_eq!(snap.hero_type, None);
        assert_eq!(snap.relic_list_open, None);
        // Without dump: counts and addresses only.
        let plain = snapshot(&s, &t, &r, &[], false, None);
        assert!(
            plain
                .classes
                .iter()
                .all(|c| c.dump.is_none() && c.words.is_empty())
        );
        assert_eq!(plain.classes[1].count, 1);
    }

    #[test]
    fn incomplete_scan_is_noted_in_the_snapshot() {
        let s = space(vec![rw(0x2000_0000, 0x1000)]);
        let t = targets(BASE);
        let mut r = scan(&s, &t, &[], &[], &mut pace());
        r.info.complete = false;
        r.info.stopped_by = Some("time_budget".into());
        let snap = snapshot(&s, &t, &r, &[], false, None);
        assert_eq!(snap.relic_list_open, None);
        assert!(snap.notes.iter().any(|n| n.contains("prove nothing")));
    }

    #[test]
    fn target_values_are_not_stored_in_the_clear() {
        let t = Target::new("X", BASE, 0x1234);
        assert_ne!(t.encoded, BASE + 0x1234);
        assert_eq!(t.encoded ^ KEY, BASE + 0x1234);
    }

    #[test]
    fn every_class_has_a_pinned_vtable_rva() {
        // None is silently dropped: the five core classes, then the extras.
        let t = targets(BASE);
        assert_eq!(t.len(), CLASS_NAMES.len() + EXTRA_CLASSES.len());
        assert_eq!(t[0].class, "AntiqueEquipDialog");
        assert_eq!(t[5].class, "AntiqueFilterDialog");
        assert!(common_hi(&t).is_some());
        assert_eq!(common_hi(&[]), None);
    }

    /// Needs the real game: `NR_GAME_DIR=... cargo test -p nr-mod -- --ignored real_exe`.
    #[test]
    #[ignore = "needs NR_GAME_DIR with the game executable"]
    fn real_exe_extra_class_vtables_match_their_rtti() {
        use crate::signatures::{Image, find_vtable};
        let dir = std::env::var("NR_GAME_DIR").expect("NR_GAME_DIR");
        let file = std::fs::read(std::path::Path::new(&dir).join("nightreign.exe")).unwrap();
        let img = Image::from_file(&file).unwrap();
        for (name, rva) in EXTRA_CLASSES {
            let found =
                find_vtable(&img, &format!("{name}@CS")).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(found, rva, "{name}");
        }
    }

    #[test]
    fn stack_hits_are_counted_apart_from_heap_objects() {
        let mut s = space(vec![rw(0x2000_0000, 0x1000), rw(0x7ffe_9000_0000, 0x1000)]);
        put(&mut s, 0x2000_0100, vt("AntiqueEquipDialog"));
        put(&mut s, 0x7ffe_9000_0060, vt("AntiqueEquipDialog"));
        put(&mut s, 0x7ffe_9000_0068, vt("AntiqueEquipDialog"));
        let t = targets(BASE);
        let stacks = [(0x7ffe_8fff_0000, 0x7ffe_9000_0800)];
        let r = scan(&s, &t, &[], &stacks, &mut pace());
        assert_eq!(r.hits[0].count, 1);
        assert_eq!(r.hits[0].addresses, [0x2000_0100]);
        assert_eq!(r.hits[0].stack_count, 2);
        assert_eq!(
            r.hits[0].stack_addresses,
            [0x7ffe_9000_0060, 0x7ffe_9000_0068]
        );
        let ts = [ThreadStack {
            thread_id: 77,
            low: 0x7ffe_8fff_0000,
            high: 0x7ffe_9000_0800,
            start_address: 0,
        }];
        let snap = snapshot(&s, &t, &r, &ts, false, None);
        assert_eq!(snap.classes[0].count, 1);
        assert_eq!(snap.classes[0].stack_hits, 2);
        assert_eq!(
            snap.classes[0].stack_keys,
            [
                "stack:AntiqueEquipDialog:t77:+0x7a0",
                "stack:AntiqueEquipDialog:t77:+0x798"
            ]
        );
        assert_eq!(snap.relic_list_open, None, "a count never decides");
        // Without known stacks the same hits count as objects.
        let r = scan(&s, &t, &[], &[], &mut pace());
        assert_eq!(r.hits[0].count, 3);
    }

    #[test]
    fn stack_range_from_teb_fields() {
        let base = 0x7ffe_9000_0000u64;
        assert_eq!(
            stack_range(base, base - 0x8000, base - 0x10_0000),
            Some((base - 0x10_0000, base))
        );
        // Unknown DeallocationStack: the current limit is used.
        assert_eq!(
            stack_range(base, base - 0x8000, 0),
            Some((base - 0x8000, base))
        );
        // Garbage: inverted, null, absurdly large.
        assert_eq!(stack_range(base, base + 8, 0), None);
        assert_eq!(stack_range(0, 0, 0), None);
        assert_eq!(stack_range(base, 0x1_0000, 0x1_0000), None);
    }

    fn obj_space() -> (Space, Vec<Target>) {
        let mut s = space(vec![rw(0x2000_0000, 0x20000), rw(0x3000_0000, 0x1800)]);
        put(&mut s, 0x2000_0000, vt("AntiqueEquipDialog"));
        s.regions[0].1[0x20..0x24].copy_from_slice(&7u32.to_le_bytes());
        put(&mut s, 0x3000_0000, vt("AntiqueDialogBase"));
        (s, targets(BASE))
    }

    #[test]
    fn capture_reads_whole_objects_and_revalidates_the_vtable() {
        let (s, t) = obj_space();
        // Equip is 0x13fe8 bytes; the region holds 0x20000.
        let snap = capture(&s, &t, &[(0, 0x2000_0000)], 0, Some(4));
        assert_eq!(snap.hero_byte, Some(4));
        assert_eq!(snap.objects.len(), 1);
        let o = &snap.objects[0];
        assert_eq!(
            (o.class.as_str(), o.expected as usize),
            ("AntiqueEquipDialog", 0x13fe8)
        );
        assert_eq!(o.bytes.len(), 0x13fe8);
        assert_eq!(&o.bytes[0x20..0x24], &7u32.to_le_bytes());
        assert!(snap.notes.is_empty());
        // max_per_object lowers the size.
        assert_eq!(
            capture(&s, &t, &[(0, 0x2000_0000)], 0x100, None).objects[0]
                .bytes
                .len(),
            0x100
        );
        // Stale: the first word is not the class vtable any more.
        let stale = capture(
            &s,
            &t,
            &[(1, 0x2000_0000), (0, 0x2000_0008), (0, 0x9000_0000)],
            0,
            None,
        );
        assert!(stale.objects.is_empty());
        assert_eq!(stale.notes.len(), 3);
        assert!(stale.notes[0].contains("stale"));
    }

    #[test]
    fn capture_keeps_the_readable_prefix_and_caps_the_total() {
        let (s, t) = obj_space();
        // The base-class object has 0x1800 readable bytes of the 0x4000 asked;
        // reads go piecewise, so the prefix ends at the last whole piece.
        let snap = capture(&s, &t, &[(3, 0x3000_0000)], 0, None);
        assert_eq!(snap.objects[0].bytes.len(), 0x1000);
        assert_eq!(snap.objects[0].expected, 0x4000);
        assert!(snap.notes[0].contains("unreadable from offset 0x1000"));
        // Total cap: many equip dialogs do not all fit in 512 KiB.
        let many: Vec<(usize, u64)> = (0..10).map(|_| (0usize, 0x2000_0000u64)).collect();
        let snap = capture(&s, &t, &many, 0, None);
        assert_eq!(snap.objects.len(), CAPTURE_TOTAL / 0x13fe8);
        assert!(snap.notes.iter().any(|n| n.contains("capture cap")));
    }

    #[test]
    fn class_sizes_use_the_known_allocation_sizes() {
        assert_eq!(class_size("AntiqueEquipDialog"), 0x13fe8);
        assert_eq!(class_size("AntiqueStandPresetDialog"), 0x3580);
        assert_eq!(class_size("AntiqueStandViewItemList"), 0x4000);
    }

    fn stack_space() -> (Space, Vec<ThreadStack>) {
        // Thread 5: reserved 0x7ffe_9000_0000..0x7ffe_9010_0000; only the top
        // 0x2000 are committed read/write, a guard page and reserved memory below.
        let high = 0x7ffe_9010_0000u64;
        let mut s = space(vec![
            (
                region(high - 0x2000, 0x2000, PAGE_READWRITE, true, true),
                vec![0; 0x2000],
            ),
            (
                region(high - 0x3000, 0x1000, 0x104, true, true),
                vec![0xFF; 0x1000],
            ),
            (
                region(high - 0x10_0000, 0x10_0000 - 0x3000, 0x01, true, false),
                vec![],
            ),
            rw(0x2000_0000, 0x1000),
        ]);
        put(&mut s, high - 0x1060, vt("AntiqueEquipDialog"));
        put(&mut s, high - 0x1ff8, vt("AntiqueStandViewItemList"));
        // A heap object is not a stack hit.
        put(&mut s, 0x2000_0100, vt("AntiqueEquipDialog"));
        // The guard page holds a vtable word too, but is never read.
        s.regions[1].1[0..8].copy_from_slice(&vt("AntiqueEquipDialog").to_le_bytes());
        (
            s,
            vec![ThreadStack {
                thread_id: 5,
                low: high - 0x10_0000,
                high,
                start_address: 0x1234,
            }],
        )
    }

    #[test]
    fn stack_scan_reads_only_the_committed_part_and_keys_hits_by_offset() {
        let (s, stacks) = stack_space();
        let t = targets(BASE);
        let r = scan_stacks(&s, &t, &stacks, &[]);
        assert_eq!(r.stacks_scanned, 1);
        assert_eq!(r.bytes_scanned, 0x2000, "guard and reserved are never read");
        let hits: Vec<_> = r.hits.iter().map(|h| (h.target, h.thread_id)).collect();
        assert_eq!(hits, [(4, 5), (0, 5)]);
        assert_eq!(
            stack_key("AntiqueEquipDialog", r.hits[1].address, &stacks),
            "stack:AntiqueEquipDialog:t5:+0x1060"
        );
        // The key does not change when the whole stack sits elsewhere.
        let moved = [ThreadStack {
            low: stacks[0].low + 0x10_0000,
            high: stacks[0].high + 0x10_0000,
            ..stacks[0]
        }];
        assert_eq!(
            stack_key("AntiqueEquipDialog", r.hits[1].address + 0x10_0000, &moved),
            "stack:AntiqueEquipDialog:t5:+0x1060"
        );
        assert_eq!(stack_key("X", 0x10, &stacks), "stack:X:t?:0x10");
        // Excluded windows (the scanner's own stack) are ignored.
        let own = (r.hits[0].address, r.hits[0].address + 8);
        assert_eq!(scan_stacks(&s, &t, &stacks, &[own]).hits.len(), 1);
        // No stacks, no hits.
        assert!(scan_stacks(&s, &t, &[], &[]).hits.is_empty());
    }

    #[test]
    fn stack_hits_are_captured_as_window_and_object_with_stable_keys() {
        let (mut s, stacks) = stack_space();
        let t = targets(BASE);
        let hit = stacks[0].high - 0x1060;
        // Mark the word after the vtable pointer.
        put(&mut s, hit + 8, 0xABCD);
        let r = scan_stacks(&s, &t, &stacks, &[]);
        let (objs, notes) = stack_objects(&s, &t, &r, &stacks);
        assert!(notes.is_empty(), "{notes:?}");
        let by = |k: &str| objs.iter().find(|o| o.key.as_deref() == Some(k)).unwrap();
        let obj = by("stack:AntiqueEquipDialog:t5:+0x1060#obj");
        // Equip is 0x13fe8 bytes but the stack ends 0x1060 above the hit.
        assert_eq!((obj.address, obj.bytes.len()), (hit, 0x1060));
        assert_eq!(obj.expected, 0x13fe8);
        assert_eq!(&obj.bytes[8..16], &0xABCDu64.to_le_bytes());
        let win = by("stack:AntiqueEquipDialog:t5:+0x1060#win");
        assert_eq!((win.address, win.bytes.len()), (hit - 0x100, 0x200));
        // The second hit sits 8 bytes above the committed bottom: the window
        // is clamped to the region, not extended into the guard page.
        let low_win = by("stack:AntiqueStandViewItemList:t5:+0x1ff8#win");
        assert_eq!(low_win.address, stacks[0].high - 0x2000);
        assert_eq!(low_win.bytes.len(), 8 + 0x100);
        assert_eq!(objs.len(), 4);
    }
}
