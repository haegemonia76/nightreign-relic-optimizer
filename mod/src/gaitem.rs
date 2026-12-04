//! Read-only scan of the game's relic inventory (ADR 0007, slice 5b, issue #34).
//!
//! # Structures (build 1.03.3.0, from the disassembly)
//!
//! * The `CS::CSGaitemImp` singleton pointer lives in the global at RVA
//!   `0x3c131c8`. Its constructor (RVA `0x69ec30`, called from `0xe22881`,
//!   which stores the result in that global at `0xe2288b`) writes the vtable
//!   RVA `0x2c32260` first; the scan requires `[instance] == base + 0x2c32260`
//!   before it trusts anything else.
//! * Inside the instance: `+8` is an array of `0x1400` (5120) pointers to item
//!   objects (zeroed `0xa000` bytes by the constructor; the save also has 5120
//!   item states). `+0xa008` and `+0x14008` hold two more per-slot arrays that
//!   are not used here.
//! * Item objects share a base class: vtable at `+0`, handle at `+8`, item id
//!   at `+0xC` (the game's setter stores `(id & 0xfffffff) | 0x80000000`).
//!   Relics are `CS::CSAtqGaitemIns` (vtable RVA `0x2c321d0`, object size
//!   `0xf8`, created for handle type `(handle >> 28) & 7 == 4`). Their
//!   save-stream reader (vtable slot 7, RVA `0x69e790`) copies the 0x40 payload
//!   bytes that follow the 8-byte handle/item-id header of the save's 80-byte
//!   item state into the object at `+0x10`, so object offset = state offset
//!   plus 8: effects at `+0x18/+0x1C/+0x20` (state `+0x10..`), curses at
//!   `+0x40/+0x44/+0x48` (state `+0x38..`).
//!
//! # What is verified
//!
//! The vtable, singleton and offsets above are read from code; the
//! maintainer's run is the first check against live memory. The index
//! function from a handle to its table slot was not recovered and is not
//! needed: the scan walks all 5120 slots and selects relics by vtable.
//!
//! # Safety model
//!
//! Same as [`crate::probe`]: every read goes through [`MemoryReader`], every
//! pointer is checked before use, nothing is written, no game function is
//! called.

use nr_proto::{RelicEntry, RelicsSnapshot};

use crate::probe::{MemoryReader, plausible_pointer};
use std::cell::Cell;
use std::time::{Duration, Instant};

/// RVA of the global holding the `CSGaitemImp` instance pointer.
pub const GAITEM_IMP_GLOBAL_RVA: u64 = 0x3c1_31c8;
/// RVA of the `CSGaitemImp` vtable (pinned in `signatures.rs`).
pub const GAITEM_IMP_VTABLE_RVA: u64 = 0x2c3_2260;
/// RVA of the `CSAtqGaitemIns` (relic) vtable (pinned in `signatures.rs`).
pub const ATQ_GAITEM_VTABLE_RVA: u64 = 0x2c3_21d0;

/// Offset of the item pointer array in the instance.
const IMP_TABLE: u64 = 8;
/// Number of pointers in the table.
pub const TABLE_SLOTS: usize = 0x1400;

const OBJ_HANDLE: usize = 8;
const OBJ_ITEM_ID: usize = 0xC;
const OBJ_AUX0: usize = 0x10;
const OBJ_AUX1: usize = 0x14;
const OBJ_EFFECTS: usize = 0x18;
const OBJ_AUX2: usize = 0x24;
const OBJ_AUX3: usize = 0x28;
const OBJ_CURSES: usize = 0x40;
/// Bytes read of a relic object (through the last curse).
const OBJ_LEN: usize = OBJ_CURSES + 12;
/// Most notes kept.
const MAX_NOTES: usize = 20;

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

fn triple(b: &[u8], off: usize) -> Option<[u32; 3]> {
    Some([u32_at(b, off)?, u32_at(b, off + 4)?, u32_at(b, off + 8)?])
}

/// Parses the fields of a relic object (needs [`OBJ_LEN`] bytes).
pub fn parse_relic_object(obj: &[u8]) -> Option<RelicEntry> {
    Some(RelicEntry {
        handle: u32_at(obj, OBJ_HANDLE)?,
        item_id: u32_at(obj, OBJ_ITEM_ID)?,
        effects: triple(obj, OBJ_EFFECTS)?,
        curses: triple(obj, OBJ_CURSES)?,
        aux: [
            u32_at(obj, OBJ_AUX0)?,
            u32_at(obj, OBJ_AUX1)?,
            u32_at(obj, OBJ_AUX2)?,
            u32_at(obj, OBJ_AUX3)?,
        ],
    })
}

struct Notes(Vec<String>);

impl Notes {
    fn add(&mut self, text: String) {
        if self.0.len() < MAX_NOTES && !self.0.contains(&text) {
            self.0.push(text);
        }
    }
}

/// Scans the relic inventory. `base` is the module base, `slot` the address of
/// the `CSGaitemImp` global (`base + GAITEM_IMP_GLOBAL_RVA`). Total: failures
/// become notes and an empty or partial list.
pub fn scan<R: MemoryReader>(reader: &R, base: u64, slot: u64) -> RelicsSnapshot {
    scan_located(reader, base, slot).0
}

/// Where a relic scan spent its time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanTimings {
    /// Locating and reading the item table.
    pub table: Duration,
    /// Reading the objects the table points to.
    pub objects: Duration,
    /// Memory reads performed in total.
    pub reads: u32,
}

/// Counts the reads made through it; used only by [`scan_located`].
struct CountingReader<'a, R> {
    inner: &'a R,
    reads: Cell<u32>,
}

impl<R: MemoryReader> MemoryReader for CountingReader<'_, R> {
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        self.reads.set(self.reads.get().saturating_add(1));
        self.inner.read(addr, buf)
    }

    fn reset(&self) {
        self.inner.reset();
    }

    fn stats(&self) -> crate::probe::ReaderStats {
        self.inner.stats()
    }
}

/// [`scan`] plus its [`ScanTimings`] and where each relic object lives.
pub fn scan_located<R: MemoryReader>(
    reader: &R,
    base: u64,
    slot: u64,
) -> (RelicsSnapshot, ScanTimings, Vec<Located>) {
    let counting = CountingReader {
        inner: reader,
        reads: Cell::new(0),
    };
    let mut snap = RelicsSnapshot::default();
    let mut located = Vec::new();
    let mut notes = Notes(Vec::new());
    let started = Instant::now();
    let table = locate_table(&counting, base, slot, &mut notes);
    let mut timings = ScanTimings {
        table: started.elapsed(),
        ..ScanTimings::default()
    };
    if let Some(table) = table {
        let objects_started = Instant::now();
        read_objects(&counting, base, &table, &mut snap, &mut located, &mut notes);
        timings.objects = objects_started.elapsed();
    }
    timings.reads = counting.reads.get();
    snap.notes = notes.0;
    (snap, timings, located)
}

/// Where one relic object of a scan lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Located {
    /// The relic's handle.
    pub handle: u32,
    /// Address of its `CSAtqGaitemIns` object.
    pub addr: u64,
}

/// How old a scan may be for an apply to locate relics with it.
pub const INVENTORY_MAX_AGE: Duration = Duration::from_secs(60);

/// The object addresses of an earlier scan. Used only to find relic objects
/// without scanning the whole table again; [`Inventory::verify`] re-reads
/// every object it relies on.
#[derive(Debug, Clone, Copy)]
pub struct Inventory<'a> {
    /// Relic objects of the scan.
    pub objects: &'a [Located],
    /// Time since the scan finished.
    pub age: Duration,
    /// Generation number of the scan (as sent to the app).
    pub generation: u32,
}

impl Inventory<'_> {
    /// Whether this scan can locate every handle of `wanted`: young enough,
    /// every handle present, and each object still has the relic vtable and
    /// the same handle at the same address (one 16-byte read each).
    pub fn verify<R: MemoryReader>(&self, r: &R, base: u64, wanted: &[u32]) -> Result<(), String> {
        if self.age > INVENTORY_MAX_AGE {
            return Err(format!("the last scan is {} s old", self.age.as_secs()));
        }
        if self.objects.is_empty() {
            return Err("the last scan found no relics".into());
        }
        let relic_vtable = base + ATQ_GAITEM_VTABLE_RVA;
        for &h in wanted {
            let Some(l) = self.objects.iter().find(|l| l.handle == h) else {
                return Err(format!("handle {h:#010x} is not in the last scan"));
            };
            let mut b = [0u8; 16];
            let ok = r.read(l.addr, &mut b)
                && u64::from_le_bytes(b[..8].try_into().expect("8 bytes")) == relic_vtable
                && u32::from_le_bytes(b[OBJ_HANDLE..OBJ_HANDLE + 4].try_into().expect("4 bytes"))
                    == h;
            if !ok {
                return Err(format!(
                    "the object of handle {h:#010x} at {:#x} changed since the last scan",
                    l.addr
                ));
            }
        }
        Ok(())
    }
}

fn read_u64<R: MemoryReader>(r: &R, at: u64) -> Option<u64> {
    let mut b = [0u8; 8];
    r.read(at, &mut b).then(|| u64::from_le_bytes(b))
}

/// Validates `CSGaitemImp` and reads its item table; `None` (with a note)
/// when anything is off.
fn locate_table<R: MemoryReader>(
    r: &R,
    base: u64,
    slot: u64,
    notes: &mut Notes,
) -> Option<Vec<u8>> {
    let Some(imp) = read_u64(r, slot) else {
        notes.add(format!("CSGaitemImp global at {slot:#x} is not readable"));
        return None;
    };
    if imp == 0 {
        notes.add("CSGaitemImp is not allocated yet".into());
        return None;
    }
    if !plausible_pointer(imp) {
        notes.add(format!("CSGaitemImp pointer {imp:#x} is implausible"));
        return None;
    }
    let want = base + GAITEM_IMP_VTABLE_RVA;
    match read_u64(r, imp) {
        Some(v) if v == want => {}
        Some(v) => {
            notes.add(format!(
                "CSGaitemImp at {imp:#x} has vtable {v:#x}, expected {want:#x}: refusing to read"
            ));
            return None;
        }
        None => {
            notes.add(format!("CSGaitemImp at {imp:#x} is not readable"));
            return None;
        }
    }
    let mut table = vec![0u8; TABLE_SLOTS * 8];
    if !r.read(imp + IMP_TABLE, &mut table) {
        notes.add(format!(
            "item table at {:#x} is not readable",
            imp + IMP_TABLE
        ));
        return None;
    }
    Some(table)
}

/// Reads the relic objects the item `table` points to into `snap`.
fn read_objects<R: MemoryReader>(
    r: &R,
    base: u64,
    table: &[u8],
    snap: &mut RelicsSnapshot,
    located: &mut Vec<Located>,
    notes: &mut Notes,
) {
    let relic_vtable = base + ATQ_GAITEM_VTABLE_RVA;
    snap.slots_scanned = TABLE_SLOTS as u32;
    let mut unreadable = 0u32;
    let mut implausible = 0u32;
    for chunk in table.chunks_exact(8) {
        let ptr = u64::from_le_bytes(chunk.try_into().expect("8 bytes"));
        if ptr == 0 {
            continue;
        }
        if !plausible_pointer(ptr) {
            implausible += 1;
            continue;
        }
        // One read of the whole object; objects at the end of a region fall
        // back to the 8-byte vtable read so they are still classified.
        let mut obj = [0u8; OBJ_LEN];
        let vt = if r.read(ptr, &mut obj) {
            u64::from_le_bytes(obj[..8].try_into().expect("8 bytes"))
        } else {
            match read_u64(r, ptr) {
                Some(vt) if vt != relic_vtable => vt,
                _ => {
                    unreadable += 1;
                    continue;
                }
            }
        };
        if vt != relic_vtable {
            snap.other_objects += 1;
            continue;
        }
        if let Some(e) = parse_relic_object(&obj) {
            if e.handle >> 28 != 0xC {
                notes.add(format!(
                    "relic object {ptr:#x} has handle {:#x}, not a 0xC.. handle",
                    e.handle
                ));
            }
            located.push(Located {
                handle: e.handle,
                addr: ptr,
            });
            snap.relics.push(e);
        }
    }
    if unreadable > 0 {
        notes.add(format!("{unreadable} table objects were not readable"));
    }
    if implausible > 0 {
        notes.add(format!(
            "{implausible} table entries were implausible pointers"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Mem(BTreeMap<u64, Vec<u8>>);

    impl MemoryReader for Mem {
        fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
            let Some((&start, data)) = self.0.range(..=addr).next_back() else {
                return false;
            };
            let off = (addr - start) as usize;
            match data.get(off..off + buf.len()) {
                Some(src) => {
                    buf.copy_from_slice(src);
                    true
                }
                None => false,
            }
        }
    }

    const BASE: u64 = 0x7ff7_0000_0000;

    fn relic_obj(handle: u32, item: u32, eff: [u32; 3], cur: [u32; 3]) -> Vec<u8> {
        let mut o = vec![0u8; 0xF8];
        o[..8].copy_from_slice(&(BASE + ATQ_GAITEM_VTABLE_RVA).to_le_bytes());
        o[OBJ_HANDLE..OBJ_HANDLE + 4].copy_from_slice(&handle.to_le_bytes());
        o[OBJ_ITEM_ID..OBJ_ITEM_ID + 4].copy_from_slice(&item.to_le_bytes());
        for (i, v) in eff.iter().enumerate() {
            o[OBJ_EFFECTS + i * 4..OBJ_EFFECTS + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in cur.iter().enumerate() {
            o[OBJ_CURSES + i * 4..OBJ_CURSES + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        o[OBJ_AUX0..OBJ_AUX0 + 4].copy_from_slice(&0xAAu32.to_le_bytes());
        o[OBJ_AUX3..OBJ_AUX3 + 4].copy_from_slice(&0xBBu32.to_le_bytes());
        o
    }

    /// Instance with the given table entries; returns (memory, slot).
    fn world(entries: &[(usize, Vec<u8>)]) -> (Mem, u64) {
        let mut m = Mem::default();
        let slot = 0x2000_0000u64;
        let imp = 0x3000_0000u64;
        m.0.insert(slot, imp.to_le_bytes().to_vec());
        let mut inst = vec![0u8; 8 + TABLE_SLOTS * 8];
        inst[..8].copy_from_slice(&(BASE + GAITEM_IMP_VTABLE_RVA).to_le_bytes());
        m.0.insert(imp, Vec::new());
        let mut next = 0x4000_0000u64;
        for (idx, obj) in entries {
            let at = next;
            next += 0x1000;
            m.0.insert(at, obj.clone());
            inst[8 + idx * 8..16 + idx * 8].copy_from_slice(&at.to_le_bytes());
        }
        m.0.insert(imp, inst);
        (m, slot)
    }

    #[test]
    fn object_fields_are_parsed_in_save_state_order() {
        let e = parse_relic_object(&relic_obj(
            0xC080_0117,
            0x8000_0123,
            [10, 11, u32::MAX],
            [u32::MAX, 5, 6],
        ))
        .unwrap();
        assert_eq!(e.handle, 0xC080_0117);
        assert_eq!(e.item_id, 0x8000_0123);
        assert_eq!(e.effects, [10, 11, u32::MAX]);
        assert_eq!(e.curses, [u32::MAX, 5, 6]);
        assert_eq!(e.aux, [0xAA, 0, 0, 0xBB]);
        assert_eq!(parse_relic_object(&[0; OBJ_LEN - 1]), None);
    }

    #[test]
    fn scan_selects_relics_by_vtable_and_counts_the_rest() {
        let weapon = {
            let mut o = vec![0u8; 0x100];
            o[..8].copy_from_slice(&(BASE + 0x1234_5670).to_le_bytes());
            o
        };
        let (m, slot) = world(&[
            (0, relic_obj(0xC000_0001, 0x8000_0001, [1, 2, 3], [4, 5, 6])),
            (7, weapon),
            (
                5119,
                relic_obj(0xC000_0002, 0x8000_0002, [9, 9, 9], [8, 8, 8]),
            ),
        ]);
        let s = scan(&m, BASE, slot);
        assert_eq!(s.slots_scanned, 5120);
        assert_eq!(s.other_objects, 1);
        let handles: Vec<_> = s.relics.iter().map(|r| r.handle).collect();
        assert_eq!(handles, [0xC000_0001, 0xC000_0002]);
        assert!(s.notes.is_empty(), "{:?}", s.notes);
    }

    #[test]
    fn scan_refuses_unreadable_null_and_foreign_instances() {
        let (m, slot) = world(&[]);
        assert!(scan(&m, BASE, 0x9999_0000).notes[0].contains("not readable"));
        // Wrong base: vtable differs.
        assert!(scan(&m, BASE + 0x1000, slot).notes[0].contains("refusing"));
        // Null instance pointer.
        let mut null = Mem::default();
        null.0.insert(0x10_0000, 0u64.to_le_bytes().to_vec());
        assert!(scan(&null, BASE, 0x10_0000).notes[0].contains("not allocated"));
        // Implausible instance pointer.
        let mut bad = Mem::default();
        bad.0.insert(0x10_0000, 0x1003u64.to_le_bytes().to_vec());
        assert!(scan(&bad, BASE, 0x10_0000).notes[0].contains("implausible"));
        // Instance whose table is cut short.
        let (mut cut, slot) = world(&[]);
        let imp = 0x3000_0000u64;
        cut.0.get_mut(&imp).unwrap().truncate(0x100);
        let s = scan(&cut, BASE, slot);
        assert!(s.relics.is_empty());
        assert!(s.notes[0].contains("item table"));
    }

    #[test]
    fn bad_table_entries_are_skipped_with_notes() {
        let (mut m, slot) = world(&[(1, relic_obj(0xC000_0005, 1, [0; 3], [0; 3]))]);
        let imp = 0x3000_0000u64;
        let inst = m.0.get_mut(&imp).unwrap();
        // Slot 2: unmapped but plausible; slot 3: misaligned.
        inst[8 + 16..8 + 24].copy_from_slice(&0x5000_0000u64.to_le_bytes());
        inst[8 + 24..8 + 32].copy_from_slice(&0x5000_0003u64.to_le_bytes());
        let s = scan(&m, BASE, slot);
        assert_eq!(s.relics.len(), 1);
        assert!(s.notes.iter().any(|n| n.contains("not readable")));
        assert!(s.notes.iter().any(|n| n.contains("implausible")));
    }

    #[test]
    fn truncated_relic_object_and_odd_handle_are_noted() {
        let (mut m, slot) = world(&[
            (0, relic_obj(0x8000_0001, 1, [0; 3], [0; 3])),
            (1, relic_obj(0xC000_0009, 1, [0; 3], [0; 3])),
        ]);
        // Object 1 cut right after its vtable: the full read fails.
        m.0.get_mut(&0x4000_1000).unwrap().truncate(0x20);
        let s = scan(&m, BASE, slot);
        assert_eq!(s.relics.len(), 1);
        assert_eq!(s.relics[0].handle, 0x8000_0001);
        assert!(s.notes.iter().any(|n| n.contains("not a 0xC")));
        assert!(s.notes.iter().any(|n| n.contains("not readable")));
    }

    /// Needs the real game: `NR_GAME_DIR=... cargo test -p nr-mod -- --ignored real_exe`.
    /// Checks the code facts the constants above come from.
    #[test]
    #[ignore = "needs NR_GAME_DIR with the game executable"]
    fn real_exe_code_matches_the_pinned_constants() {
        use crate::signatures::Image;
        let dir = std::env::var("NR_GAME_DIR").expect("NR_GAME_DIR");
        let file = std::fs::read(std::path::Path::new(&dir).join("nightreign.exe")).unwrap();
        let img = Image::from_file(&file).unwrap();
        // `opcode(3) modrm.. disp32`: target = rva + 7 + disp.
        let target = |rva: u32, prefix: [u8; 3]| -> u64 {
            let b = img.read(rva, 7).expect("code bytes");
            assert_eq!(b[..3], prefix, "instruction at {rva:#x}");
            let disp = i32::from_le_bytes(b[3..7].try_into().unwrap());
            (i64::from(rva) + 7 + i64::from(disp)) as u64
        };
        // CSGaitemImp constructor: `lea rax,[vtable]`.
        assert_eq!(target(0x69_ec45, [0x48, 0x8D, 0x05]), GAITEM_IMP_VTABLE_RVA);
        // CSAtqGaitemIns constructor: `lea rax,[vtable]`.
        assert_eq!(target(0x69_e6a8, [0x48, 0x8D, 0x05]), ATQ_GAITEM_VTABLE_RVA);
        // The allocation site stores the new instance in the global.
        assert_eq!(target(0xe2_288b, [0x48, 0x89, 0x05]), GAITEM_IMP_GLOBAL_RVA);
        // A reader of the global: `mov rcx,[global]`.
        assert_eq!(target(0x1d_d5c0, [0x48, 0x8B, 0x0D]), GAITEM_IMP_GLOBAL_RVA);
    }

    /// A reader that answers only reads of exactly 8 bytes for the given
    /// addresses (objects at the end of a region: the long read fails).
    struct ShortOnly<'a> {
        inner: &'a Mem,
        short: Vec<u64>,
    }

    impl MemoryReader for ShortOnly<'_> {
        fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
            if self.short.contains(&addr) && buf.len() > 8 {
                return false;
            }
            self.inner.read(addr, buf)
        }
    }

    #[test]
    fn an_object_whose_long_read_fails_is_still_classified_by_its_vtable() {
        let weapon = {
            let mut o = vec![0u8; 0x100];
            o[..8].copy_from_slice(&(BASE + 0x1234_5670).to_le_bytes());
            o
        };
        let (m, slot) = world(&[
            (0, relic_obj(0xC000_0001, 1, [1, 2, 3], [4, 5, 6])),
            (1, weapon),
            (2, relic_obj(0xC000_0002, 2, [0; 3], [0; 3])),
        ]);
        let whole = scan(&m, BASE, slot);
        // Objects 1 (not a relic) and 2 (a relic) lose their long read.
        let cut = ShortOnly {
            inner: &m,
            short: vec![0x4000_1000, 0x4000_2000],
        };
        let s = scan(&cut, BASE, slot);
        assert_eq!(s.other_objects, whole.other_objects, "weapon still counted");
        assert_eq!(s.relics, whole.relics[..1], "cut relic is unreadable");
        assert!(
            s.notes.iter().any(|n| n.contains("1 table objects")),
            "{:?}",
            s.notes
        );
        // Nothing readable at all: counted as unreadable, not as other.
        let none = ShortOnly {
            inner: &Mem::default(),
            short: vec![],
        };
        assert_eq!(scan(&none, BASE, slot).other_objects, 0);
    }

    #[test]
    fn located_objects_are_parallel_to_the_relics() {
        let (m, slot) = world(&[
            (0, relic_obj(0xC000_0001, 1, [0; 3], [0; 3])),
            (9, relic_obj(0xC000_0002, 2, [0; 3], [0; 3])),
        ]);
        let (snap, _, located) = scan_located(&m, BASE, slot);
        let want: Vec<_> = snap.relics.iter().map(|r| r.handle).collect();
        assert_eq!(located.iter().map(|l| l.handle).collect::<Vec<_>>(), want);
        assert_eq!(located[0].addr, 0x4000_0000);
        assert_eq!(located[1].addr, 0x4000_1000);
    }
}
