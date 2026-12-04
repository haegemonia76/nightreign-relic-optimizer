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
//! # Evidence rule
//!
//! `relic_list_open` is `Some(true)` when a complete or partial scan found at
//! least one `AntiqueEquipDialog`; `Some(false)` when a complete scan found
//! none of `AntiqueEquipDialog`, `AntiqueStandPresetDialog` and
//! `AntiquePresetNameEditDialog`; otherwise `None` (incomplete scan without a
//! hit, or only preset/name dialogs, which do not prove the list). It is
//! unverified until the maintainer's labelled session shows the counts follow
//! the screens (a pooled or cached dialog that outlives the screen would make
//! "open" wrong). `hero_type` is always `None`: no dialog field that shows the
//! hero has been verified; raw words are available with `dump`.

use std::time::{Duration, Instant};

use nr_proto::{ScreenClass, ScreenScanInfo, ScreenSnapshot, ScreenWord};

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

/// An address space that can be walked region by region.
pub trait AddressSpace: MemoryReader {
    /// The region containing `addr`, or the next one above it; `None` past the
    /// end of the address space.
    fn region_at(&self, addr: u64) -> Option<RegionInfo>;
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
    /// Target for `class` whose vtable is at `base + rva`; the address is
    /// stored XOR-encoded so it never sits in memory as a plain word.
    pub fn new(class: &'static str, base: u64, rva: u64) -> Self {
        Self {
            class,
            encoded: (base + rva) ^ KEY,
        }
    }
}

/// The five targets for the module at `base`, from the pinned vtable RVAs of
/// [`VTABLES`]. Classes whose RVA is not pinned are left out.
pub fn targets(base: u64) -> Vec<Target> {
    CLASS_NAMES
        .iter()
        .filter_map(|name| {
            let rva = VTABLES.iter().find(|v| v.name == *name)?.expected_rva?;
            Some(Target::new(name, base, u64::from(rva)))
        })
        .collect()
}

/// Hits of one class.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClassHits {
    /// Number of instances.
    pub count: u32,
    /// The first few addresses.
    pub addresses: Vec<u64>,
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
pub fn scan<S: AddressSpace>(
    space: &S,
    targets: &[Target],
    exclude: &[(u64, u64)],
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
                    scan_chunk(&buf[..n], at, targets, &mut result.hits, exclude, own);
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
    own: (u64, u64),
) {
    for (i, w) in chunk.chunks_exact(8).enumerate() {
        let v = u64::from_le_bytes(w.try_into().expect("8 bytes")) ^ KEY;
        // Cheap reject: every target shares the module's upper bits, so the
        // encoded value of a hit must equal one of the few encoded targets.
        let Some(t) = targets.iter().position(|t| t.encoded == v) else {
            continue;
        };
        let a = at + (i as u64) * 8;
        if (own.0..own.1).contains(&a) || exclude.iter().any(|&(s, e)| (s..e).contains(&a)) {
            continue;
        }
        let h = &mut hits[t];
        h.count += 1;
        if h.addresses.len() < MAX_ADDRESSES {
            h.addresses.push(a);
        }
    }
}

/// Applies the documented evidence rule to the counts.
pub fn classify(classes: &[ScreenClass], complete: bool) -> Option<bool> {
    let count = |name: &str| {
        classes
            .iter()
            .find(|c| c.class == name)
            .map_or(0, |c| c.count)
    };
    if count("AntiqueEquipDialog") > 0 {
        Some(true)
    } else if complete
        && count("AntiqueStandPresetDialog") == 0
        && count("AntiquePresetNameEditDialog") == 0
    {
        Some(false)
    } else {
        None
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
        relic_list_open: classify(&classes, result.info.complete),
        classes,
        scan: result.info.clone(),
        hero_byte,
        hero_type: None,
        notes,
    }
}

#[cfg(windows)]
impl AddressSpace for crate::probe::ProcessReader {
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
        assert_eq!(t.len(), 5);
        let r = scan(&s, &t, &[], &mut pace());
        let counts: Vec<u32> = r.hits.iter().map(|h| h.count).collect();
        assert_eq!(counts, [2, 1, 0, 0, 1]);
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
            let r = scan(&s, &targets(BASE), &[], &mut pace());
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
        let r = scan(&s, &targets(BASE), &[], &mut pace());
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
        let r = scan(&s, &targets(BASE), &[], &mut p);
        assert!(!r.info.complete);
        assert_eq!(r.info.stopped_by.as_deref(), Some("time_budget"));
        assert_eq!(r.hits[0].count, 1, "the part before the stop was scanned");
        assert!(p.pauses >= 1 && p.pauses <= 2);
        // Throttling: a full scan pauses once per PAUSE_EVERY bytes.
        let mut p = pace();
        let r = scan(&s, &targets(BASE), &[], &mut p);
        assert!(r.info.complete);
        assert_eq!(u64::from(p.pauses), 0x100_0000 / PAUSE_EVERY);
    }

    fn class(name: &str, count: u32) -> ScreenClass {
        ScreenClass {
            class: name.into(),
            count,
            addresses: vec![],
            dump: None,
            words: vec![],
        }
    }

    #[test]
    fn evidence_rule() {
        let none = [
            class("AntiqueEquipDialog", 0),
            class("AntiqueStandPresetDialog", 0),
            class("AntiquePresetNameEditDialog", 0),
        ];
        assert_eq!(classify(&none, true), Some(false));
        assert_eq!(
            classify(&none, false),
            None,
            "incomplete scan proves nothing"
        );
        let open = [class("AntiqueEquipDialog", 1)];
        assert_eq!(classify(&open, true), Some(true));
        assert_eq!(classify(&open, false), Some(true), "a hit is a hit");
        // Only a preset dialog: no claim about the list.
        let preset = [
            class("AntiqueEquipDialog", 0),
            class("AntiqueStandPresetDialog", 1),
        ];
        assert_eq!(classify(&preset, true), None);
        // The base class and list view do not decide anything.
        let base = [
            class("AntiqueDialogBase", 3),
            class("AntiqueStandViewItemList", 2),
        ];
        assert_eq!(classify(&base, true), Some(false));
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
        let r = scan(&s, &t, &[], &mut pace());
        let snap = snapshot(&s, &t, &r, true, Some(3));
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
        let plain = snapshot(&s, &t, &r, false, None);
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
        let mut r = scan(&s, &t, &[], &mut pace());
        r.info.complete = false;
        r.info.stopped_by = Some("time_budget".into());
        let snap = snapshot(&s, &t, &r, false, None);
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
    fn all_five_vtable_rvas_are_pinned() {
        // The five classes all have a pinned RVA, so none is silently dropped.
        assert_eq!(targets(BASE).len(), CLASS_NAMES.len());
    }
}
