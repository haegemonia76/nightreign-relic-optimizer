//! Read-only probe of the game's relic/preset memory (ADR 0007, slice 5).
//!
//! The probe resolves the `GameDataMan` global, walks the structures the
//! game's own preset code uses and reports what it found as a
//! [`ProbeSnapshot`]. It never writes game memory, never hooks and never calls
//! game functions.
//!
//! # Memory layout (build 1.03.3.0, derived from the disassembly)
//!
//! * `GameDataMan` is a global pointer. `[GameDataMan+8]` is `PlayerGameData`
//!   (the preset-equip function at RVA `0xb4c488` loads it as `rsi` and reads
//!   `movzx ebx, byte [rsi+0xC7]`, the current hero, and
//!   `mov rdi, [rsi+0x6F8]`, the preset container).
//! * The hero getter found by pattern (`[rcx+0x5A0]`, then byte `+0xC7`) sits
//!   in vtable slot 47 of `CS::PlayerIns`, `CS::ReplayGhostIns` and
//!   `CS::CSJamaisVuReplayPlayerIns`: its `rcx` is the player entity, whose
//!   `+0x5A0` is the same `PlayerGameData`. The probe therefore reads
//!   `PlayerGameData+0xC7`; the entity route is not used (it would need
//!   `WorldChrMan`).
//! * Preset container `C = [PlayerGameData+0x6F8]`: `i32` slot count at
//!   `C+0x1F78`, then 80-byte preset entries starting at `align8(C+0x30)`
//!   (valid byte `+0`, hero `+1`, name `+4` as 18 UTF-16 units, vessel `+0x2C`,
//!   six handles `+0x30`), the same layout as the save.
//! * Two MSVC `std::map` red-black trees hang off `C`. The head pointers are
//!   `[C+0x08]` (the hero vessels of all heroes, ids x000-x006, keyed by vessel
//!   id) and
//!   `[C+0x20]` (hero records, keyed by hero type). A node has `left +0`,
//!   `parent +8`, `right +0x10`, `isnil` byte `+0x19`; the head node is the
//!   sentinel (`isnil == 1`) and its `+8` field is the root. A hero node holds
//!   the key at `+0x20`, the current preset index (`i8`, `-1` unset) at
//!   `+0x29`, the current vessel id at `+0x2C` and the head of its universal vessel
//!   tree (19xxx) at `+0x38`. A vessel node holds the key at `+0x1C` and a 28-byte record
//!   (vessel id, six handles) at `+0x20`.
//!
//! The vessel tree locations were read from code that is obfuscated with
//! Arxan junk (`0x1e0400`) and confirmed by the maintainer's first run (the
//! first guess had the two trees the wrong way round). Every offset is
//! validated at run time and a failed validation becomes a note in the
//! snapshot instead of a read.
//!
//! # Safety model
//!
//! Structured exceptions cannot be caught in Rust, so no game pointer is
//! dereferenced directly. All reads go through [`MemoryReader`]; the real
//! implementation ([`ProcessReader`], Windows only) checks every region with
//! `VirtualQuery` (committed, readable, not a guard page; verdicts are cached
//! per scan, see [`RegionCache`]) and copies with
//! `ReadProcessMemory`, which reports a failure instead of faulting. Pointers
//! read from the game are checked for null, alignment and range before they are
//! used, trees are walked with a node cap and a visited set (loops end the
//! walk), and every failure is a note, never a panic.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use nr_proto::{
    MAX_PROBE_PRESETS, MAX_PROBE_UNIVERSAL, MAX_PROBE_VESSELS, ModMessage, ProbeHero, ProbePreset,
    ProbeSnapshot, ProbeVessel,
};

use crate::signatures::{Image, SIGNATURES, Signature, find_unique};

/// Offset of `PlayerGameData` in `GameDataMan`.
pub(crate) const GDM_PLAYER_DATA: u64 = 0x8;
/// Offset of the current hero byte in `PlayerGameData`.
pub(crate) const PGD_HERO: u64 = 0xC7;
/// Offset of the preset container pointer in `PlayerGameData`.
pub(crate) const PGD_PRESETS: u64 = 0x6F8;
/// Offset of the hero vessel tree head pointer in the container.
pub(crate) const CONT_HERO_VESSELS: u64 = 0x08;
/// Offset of the hero tree head pointer in the container.
pub(crate) const CONT_HERO_TREE: u64 = 0x20;
/// Offset of the first preset entry (before 8-byte alignment).
pub(crate) const CONT_PRESETS: u64 = 0x30;
/// Offset of the `i32` preset slot count in the container.
pub(crate) const CONT_PRESET_COUNT: u64 = 0x1F78;
/// Size of one preset entry.
pub const PRESET_SIZE: usize = 80;
/// Preset name length in UTF-16 units.
const PRESET_NAME_UNITS: usize = 18;
/// Size of a vessel record (id plus six handles).
pub const VESSEL_SIZE: usize = 28;

/// Tree node field offsets (MSVC `std::map` node).
pub(crate) const NODE_LEFT: usize = 0;
pub(crate) const NODE_RIGHT: usize = 0x10;
pub(crate) const NODE_ISNIL: usize = 0x19;
/// Offset of the root pointer in the head node.
pub(crate) const HEAD_ROOT: u64 = 8;
/// Hero node fields.
pub(crate) const HERO_KEY: usize = 0x20;
pub(crate) const HERO_PRESET_IDX: usize = 0x29;
pub(crate) const HERO_VESSEL: usize = 0x2C;
pub(crate) const HERO_VESSEL_HEAD: usize = 0x38;
/// Bytes read of a hero node.
pub(crate) const HERO_NODE_LEN: usize = 0x40;
/// Vessel node fields.
pub(crate) const VESSEL_KEY: usize = 0x1C;
pub(crate) const VESSEL_REC: usize = 0x20;
/// Bytes read of a vessel node.
pub(crate) const VESSEL_NODE_LEN: usize = VESSEL_REC + VESSEL_SIZE;

/// Largest number of heroes read from the hero tree.
const MAX_HEROES: usize = 32;
/// Nodes visited per vessel tree before the walk is cut off.
const MAX_VESSEL_NODES: usize = 512;
/// Most notes kept in a snapshot.
const MAX_NOTES: usize = 40;
/// Lowest address accepted as a pointer (the first 64 KiB are never mapped).
const MIN_PTR: u64 = 0x1_0000;
/// One past the highest user-mode address on x86-64 Windows.
const MAX_PTR: u64 = 0x8000_0000_0000;

/// Safe, all-or-nothing access to the game's address space.
pub trait MemoryReader {
    /// Fills `buf` from `addr`. Returns `false` (leaving `buf` unspecified)
    /// unless every byte lies in committed, readable memory.
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool;

    /// Drops cached verdicts about the address space. Called at the start of
    /// every probe pass, relic scan and apply. The default has no cache.
    fn reset(&self) {}

    /// Cumulative cost of the underlying system calls; the default does not
    /// measure.
    fn stats(&self) -> ReaderStats {
        ReaderStats::default()
    }
}

/// Time spent in the two Windows calls behind a [`MemoryReader`]; cumulative,
/// the difference of two readings is what a step cost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReaderStats {
    /// `VirtualQuery` calls.
    pub vq_calls: u64,
    /// Nanoseconds spent in them.
    pub vq_nanos: u64,
    /// `ReadProcessMemory` calls.
    pub rpm_calls: u64,
    /// Nanoseconds spent in them.
    pub rpm_nanos: u64,
}

impl ReaderStats {
    /// What was spent since `earlier`.
    pub fn since(self, earlier: ReaderStats) -> ReaderStats {
        ReaderStats {
            vq_calls: self.vq_calls.saturating_sub(earlier.vq_calls),
            vq_nanos: self.vq_nanos.saturating_sub(earlier.vq_nanos),
            rpm_calls: self.rpm_calls.saturating_sub(earlier.rpm_calls),
            rpm_nanos: self.rpm_nanos.saturating_sub(earlier.rpm_nanos),
        }
    }

    /// `vq <n> calls <ms> ms, rpm <n> calls <ms> ms` for the log.
    pub fn describe(&self) -> String {
        format!(
            "vq {} calls {:.1} ms, rpm {} calls {:.1} ms",
            self.vq_calls,
            self.vq_nanos as f64 / 1e6,
            self.rpm_calls,
            self.rpm_nanos as f64 / 1e6
        )
    }
}

/// Most regions a [`RegionCache`] keeps.
pub const REGION_CACHE_LEN: usize = 64;

/// What `VirtualQuery` said about one region: `[base, end)` and whether it is
/// committed, readable and not a guard page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    /// First address of the region.
    pub base: u64,
    /// One past the last address.
    pub end: u64,
    /// Safe to read.
    pub ok: bool,
}

/// A few remembered [`Region`] verdicts. A verdict only ever covers what the
/// query reported, so an address outside every entry is queried afresh.
#[derive(Debug, Default)]
pub struct RegionCache {
    entries: Vec<Region>,
    next: usize,
}

impl RegionCache {
    /// Forgets everything.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.next = 0;
    }

    /// Forgets the entries overlapping `[from, to)`.
    pub fn forget(&mut self, from: u64, to: u64) {
        self.entries.retain(|r| r.end <= from || r.base >= to);
        self.next = 0;
    }

    /// Number of cached regions.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn find(&self, addr: u64) -> Option<Region> {
        self.entries
            .iter()
            .find(|r| r.base <= addr && addr < r.end)
            .copied()
    }

    fn insert(&mut self, r: Region) {
        if self.entries.len() < REGION_CACHE_LEN {
            self.entries.push(r);
        } else {
            self.entries[self.next % REGION_CACHE_LEN] = r;
            self.next = (self.next + 1) % REGION_CACHE_LEN;
        }
    }

    /// Whether every byte of `[addr, end)` is in a readable region. Cached
    /// verdicts are used first; `query` is asked for each address no entry
    /// covers (`None` = the query failed, which refuses and caches nothing).
    pub fn check(
        &mut self,
        addr: u64,
        end: u64,
        mut query: impl FnMut(u64) -> Option<Region>,
    ) -> bool {
        let mut cur = addr;
        while cur < end {
            let region = match self.find(cur) {
                Some(r) => r,
                None => {
                    let Some(r) = query(cur) else {
                        return false;
                    };
                    if r.base > cur || r.end <= cur {
                        return false;
                    }
                    self.insert(r);
                    r
                }
            };
            if !region.ok {
                return false;
            }
            cur = region.end;
        }
        true
    }
}

/// Whether `value` can be the address of an 8-byte aligned game object.
pub fn plausible_pointer(value: u64) -> bool {
    (MIN_PTR..MAX_PTR).contains(&value) && value.is_multiple_of(8)
}

// ---------------------------------------------------------------------------
// Pure parsing of byte buffers
// ---------------------------------------------------------------------------

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(off..off + 8)?.try_into().ok()?))
}

fn handles_at(b: &[u8], off: usize) -> Option<[u32; 6]> {
    let mut out = [0u32; 6];
    for (i, h) in out.iter_mut().enumerate() {
        *h = u32_at(b, off + i * 4)?;
    }
    Some(out)
}

/// Parses one 80-byte preset entry. `None` for a free slot (valid byte not
/// `1`) or a short buffer.
pub fn parse_preset(index: u32, bytes: &[u8]) -> Option<ProbePreset> {
    let entry = bytes.get(..PRESET_SIZE)?;
    if entry[0] != 1 {
        return None;
    }
    let units: Vec<u16> = entry[4..4 + PRESET_NAME_UNITS * 2]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    Some(ProbePreset {
        index,
        hero_id: entry[1],
        name: String::from_utf16_lossy(&units),
        vessel_id: u32_at(entry, 0x2C)?,
        relics: handles_at(entry, 0x30)?,
    })
}

/// Parses a 28-byte vessel record (id, six handles).
pub fn parse_vessel_record(bytes: &[u8]) -> Option<ProbeVessel> {
    Some(ProbeVessel {
        vessel_id: u32_at(bytes, 0)?,
        relics: handles_at(bytes, 4)?,
    })
}

/// Child links and sentinel flag of a tree node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeLinks {
    /// Left child pointer.
    pub left: u64,
    /// Right child pointer.
    pub right: u64,
    /// The node is the sentinel (`isnil != 0`).
    pub is_nil: bool,
}

/// Reads the links of a tree node from its first `0x1A` bytes.
pub fn parse_tree_links(node: &[u8]) -> Option<TreeLinks> {
    Some(TreeLinks {
        left: u64_at(node, NODE_LEFT)?,
        right: u64_at(node, NODE_RIGHT)?,
        is_nil: *node.get(NODE_ISNIL)? != 0,
    })
}

/// A hero record of the hero tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeroNode {
    /// Key: hero type.
    pub hero_type: u8,
    /// Current preset index, `None` when unset (`-1`).
    pub cur_preset_idx: Option<u8>,
    /// Current vessel id.
    pub cur_vessel_id: u32,
    /// Head pointer of the hero's universal vessel tree (not validated).
    pub vessel_head: u64,
}

/// Parses the fields of a hero node (needs [`HERO_NODE_LEN`] bytes).
pub fn parse_hero_node(node: &[u8]) -> Option<HeroNode> {
    let idx = *node.get(HERO_PRESET_IDX)? as i8;
    Some(HeroNode {
        hero_type: *node.get(HERO_KEY)?,
        cur_preset_idx: u8::try_from(idx).ok(),
        cur_vessel_id: u32_at(node, HERO_VESSEL)?,
        vessel_head: u64_at(node, HERO_VESSEL_HEAD)?,
    })
}

/// Parses a vessel node into its tree key and record (needs
/// [`VESSEL_NODE_LEN`] bytes).
pub fn parse_vessel_node(node: &[u8]) -> Option<(u32, ProbeVessel)> {
    Some((
        u32_at(node, VESSEL_KEY)?,
        parse_vessel_record(node.get(VESSEL_REC..VESSEL_REC + VESSEL_SIZE)?)?,
    ))
}

/// Size of `SizeOfImage` from the PE headers of a loaded module.
pub fn pe_size_of_image(headers: &[u8]) -> Option<u32> {
    let pe = u32_at(headers, 0x3C)? as usize;
    if headers.get(..2)? != b"MZ" || headers.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    let opt = pe + 24;
    if headers.get(opt..opt + 2)? != [0x0B, 0x02] {
        return None;
    }
    u32_at(headers, opt + 56)
}

// ---------------------------------------------------------------------------
// Walking game memory
// ---------------------------------------------------------------------------

/// A tree node read from memory.
#[derive(Debug, Clone)]
pub struct TreeNode {
    /// Address of the node.
    pub addr: u64,
    /// The first bytes of the node.
    pub bytes: Vec<u8>,
}

struct Notes(Vec<String>);

impl Notes {
    fn add(&mut self, text: String) {
        if self.0.len() < MAX_NOTES && !self.0.contains(&text) {
            self.0.push(text);
        }
    }
}

struct Walker<'a, R: MemoryReader> {
    r: &'a R,
    notes: Notes,
}

impl<R: MemoryReader> Walker<'_, R> {
    fn bytes(&mut self, addr: u64, len: usize, what: &str) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; len];
        if self.r.read(addr, &mut buf) {
            Some(buf)
        } else {
            self.notes
                .add(format!("{what}: memory at {addr:#x} is not readable"));
            None
        }
    }

    /// Reads the pointer stored at `at` and checks it (non-null, aligned,
    /// user-mode range). Does not read the pointee.
    fn pointer(&mut self, at: u64, what: &str) -> Option<u64> {
        let raw = self.bytes(at, 8, what)?;
        let value = u64::from_le_bytes(raw.try_into().ok()?);
        if value == 0 {
            self.notes
                .add(format!("{what}: pointer at {at:#x} is null"));
            return None;
        }
        if !plausible_pointer(value) {
            self.notes.add(format!(
                "{what}: pointer {value:#x} at {at:#x} is implausible"
            ));
            return None;
        }
        Some(value)
    }

    /// In-order walk of the MSVC red-black tree whose head node is at `head`,
    /// reading `node_len` bytes per node (at least `0x1A`). Stops at
    /// `max_nodes` nodes, at any unreadable or implausible node, and when a
    /// node is reached twice. An empty tree (root equals head) is valid.
    fn tree(&mut self, head: u64, node_len: usize, max_nodes: usize, what: &str) -> Vec<TreeNode> {
        let mut out = Vec::new();
        let Some(head_bytes) = self.bytes(head, 0x1A, what) else {
            return out;
        };
        if !parse_tree_links(&head_bytes).is_some_and(|l| l.is_nil) {
            self.notes
                .add(format!("{what}: {head:#x} is not a tree head (isnil != 1)"));
            return out;
        }
        let Some(root) = self.pointer(head + HEAD_ROOT, what) else {
            return out;
        };
        if root == head {
            return out;
        }
        let mut seen: HashSet<u64> = HashSet::new();
        let mut stack: Vec<TreeNode> = Vec::new();
        let mut cur = root;
        loop {
            while cur != head {
                if !plausible_pointer(cur) {
                    self.notes
                        .add(format!("{what}: child pointer {cur:#x} is implausible"));
                    break;
                }
                if !seen.insert(cur) {
                    self.notes
                        .add(format!("{what}: loop detected at node {cur:#x}"));
                    break;
                }
                if seen.len() >= max_nodes * 2 + 8 {
                    self.notes
                        .add(format!("{what}: more than {max_nodes} nodes, cut off"));
                    break;
                }
                let Some(bytes) = self.bytes(cur, node_len.max(0x1A), what) else {
                    break;
                };
                let Some(links) = parse_tree_links(&bytes) else {
                    break;
                };
                if links.is_nil {
                    self.notes
                        .add(format!("{what}: unexpected sentinel node at {cur:#x}"));
                    break;
                }
                stack.push(TreeNode { addr: cur, bytes });
                cur = links.left;
            }
            let Some(node) = stack.pop() else {
                break;
            };
            let right = parse_tree_links(&node.bytes).map_or(head, |l| l.right);
            if out.len() >= max_nodes {
                self.notes
                    .add(format!("{what}: more than {max_nodes} nodes, cut off"));
                break;
            }
            out.push(node);
            cur = right;
        }
        out
    }

    /// Reads a vessel tree through its head pointer.
    fn vessels(&mut self, head: u64, what: &str) -> Vec<ProbeVessel> {
        let mut out = Vec::new();
        for node in self.tree(head, VESSEL_NODE_LEN, MAX_VESSEL_NODES, what) {
            match parse_vessel_node(&node.bytes) {
                Some((key, v)) => {
                    if key != v.vessel_id {
                        self.notes.add(format!(
                            "{what}: node {:#x} key {key} differs from record id {}",
                            node.addr, v.vessel_id
                        ));
                    }
                    out.push(v);
                }
                None => self
                    .notes
                    .add(format!("{what}: node {:#x} too short", node.addr)),
            }
        }
        out
    }
}

/// Where the stores of an in-memory apply go: the hero's record in the hero
/// tree and the vessel's node in the container's vessel tree (or in the hero's
/// own universal tree). Addresses only; nothing has been read from them except
/// the keys that located them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VesselTarget {
    /// Address of the hero's node in the hero tree.
    pub hero_node: u64,
    /// Address of the vessel's node (its record is at `+0x20`).
    pub vessel_node: u64,
    /// The vessel is one of the hero's universal vessels (19xxx), found in
    /// the hero's own tree, rather than a hero vessel in the container tree.
    pub universal: bool,
}

impl VesselTarget {
    /// Address of relic handle `slot` (0-5) of the vessel record: the record
    /// holds the vessel id at `+0` and the six handles from `+4`
    /// (the destination of the store at RVA `0x1dfdc0`).
    pub fn handle_addr(&self, slot: usize) -> Option<u64> {
        (slot < 6).then(|| self.vessel_node + VESSEL_REC as u64 + 4 + 4 * slot as u64)
    }

    /// Address of the hero's current vessel id (`+0x2C` of the hero node, the
    /// destination of the store at RVA `0x1dfe00`).
    pub fn current_vessel_addr(&self) -> u64 {
        self.hero_node + HERO_VESSEL as u64
    }
}

/// The values at a [`VesselTarget`]: the vessel's six handles and the hero's
/// current vessel id. `None` when a read fails.
pub fn read_vessel_state<R: MemoryReader>(
    reader: &R,
    target: &VesselTarget,
) -> Option<([u32; 6], u32)> {
    let mut raw = [0u8; 24];
    if !reader.read(target.handle_addr(0)?, &mut raw) {
        return None;
    }
    let mut cur = [0u8; 4];
    if !reader.read(target.current_vessel_addr(), &mut cur) {
        return None;
    }
    let mut relics = [0u32; 6];
    for (i, r) in relics.iter_mut().enumerate() {
        *r = u32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().ok()?);
    }
    Some((relics, u32::from_le_bytes(cur)))
}

/// Finds the nodes of `(hero, vessel_id)` the way the game's own lookup
/// (RVA `0x1e0400`) does: hero vessels (x000-x006) live in the container's
/// vessel tree, universal vessels (19xxx) in the hero's own tree. Read-only;
/// the error says why it could not be located.
pub fn locate_vessel<R: MemoryReader>(
    reader: &R,
    gdm_slot: u64,
    hero: u8,
    vessel_id: u32,
) -> Result<VesselTarget, String> {
    let mut w = Walker {
        r: reader,
        notes: Notes(Vec::new()),
    };
    let fail = |w: &Walker<'_, R>, what: &str| format!("{what} ({})", w.notes.0.join("; "));
    let gdm = w
        .pointer(gdm_slot, "GameDataMan")
        .ok_or_else(|| fail(&w, "GameDataMan is not readable"))?;
    let pgd = w
        .pointer(gdm + GDM_PLAYER_DATA, "PlayerGameData")
        .ok_or_else(|| fail(&w, "PlayerGameData is not readable"))?;
    let container = w
        .pointer(pgd + PGD_PRESETS, "preset container")
        .ok_or_else(|| fail(&w, "the preset container is not readable"))?;
    let head = w
        .pointer(container + CONT_HERO_TREE, "hero tree head")
        .ok_or_else(|| fail(&w, "the hero tree is not readable"))?;
    let hero_node = w
        .tree(head, HERO_NODE_LEN, MAX_HEROES, "hero tree")
        .into_iter()
        .find(|n| parse_hero_node(&n.bytes).is_some_and(|h| h.hero_type == hero))
        .ok_or_else(|| format!("hero {hero} is not in the game's hero tree"))?;
    let hero_info = parse_hero_node(&hero_node.bytes).ok_or("the hero node is too short")?;
    let find_in = |w: &mut Walker<'_, R>, head: u64, what: &str| {
        w.tree(head, VESSEL_NODE_LEN, MAX_VESSEL_NODES, what)
            .into_iter()
            .find(|n| {
                parse_vessel_node(&n.bytes)
                    .is_some_and(|(key, v)| key == vessel_id && v.vessel_id == vessel_id)
            })
            .map(|n| n.addr)
    };
    if let Some(vhead) = w.pointer(container + CONT_HERO_VESSELS, "hero vessel tree head")
        && let Some(addr) = find_in(&mut w, vhead, "hero vessels")
    {
        if vessel_id / 1000 != u32::from(hero) {
            return Err(format!(
                "vessel {vessel_id} belongs to another hero, not {hero}"
            ));
        }
        return Ok(VesselTarget {
            hero_node: hero_node.addr,
            vessel_node: addr,
            universal: false,
        });
    }
    if plausible_pointer(hero_info.vessel_head)
        && let Some(addr) = find_in(&mut w, hero_info.vessel_head, "universal vessels")
    {
        return Ok(VesselTarget {
            hero_node: hero_node.addr,
            vessel_node: addr,
            universal: true,
        });
    }
    Err(format!(
        "vessel {vessel_id} is not one of hero {hero}'s vessels in the game ({})",
        w.notes.0.join("; ")
    ))
}

/// Reads everything reachable from the `GameDataMan` global at `slot`.
/// Total: every failure becomes a note and leaves the field empty.
pub fn probe<R: MemoryReader>(reader: &R, slot: u64) -> ProbeSnapshot {
    let mut w = Walker {
        r: reader,
        notes: Notes(Vec::new()),
    };
    let mut snap = ProbeSnapshot::default();
    probe_into(&mut w, slot, &mut snap);
    snap.notes = w.notes.0;
    snap
}

fn probe_into<R: MemoryReader>(w: &mut Walker<'_, R>, slot: u64, snap: &mut ProbeSnapshot) {
    let Some(gdm) = w.pointer(slot, "GameDataMan") else {
        return;
    };
    let Some(pgd) = w.pointer(gdm + GDM_PLAYER_DATA, "PlayerGameData") else {
        return;
    };
    // The hero byte doubles as the readability check of `PlayerGameData`.
    let Some(b) = w.bytes(pgd + PGD_HERO, 1, "hero byte") else {
        return;
    };
    snap.game_data_man_ok = true;
    if (1..=10).contains(&b[0]) {
        snap.hero_type = Some(b[0]);
    } else {
        w.notes.add(format!(
            "hero byte at {:#x} is {} (expected 1-10)",
            pgd + PGD_HERO,
            b[0]
        ));
    }

    let Some(container) = w.pointer(pgd + PGD_PRESETS, "preset container") else {
        return;
    };
    read_presets(w, container, snap);

    if let Some(head) = w.pointer(container + CONT_HERO_VESSELS, "hero vessel tree head") {
        let mut v = w.vessels(head, "hero vessels");
        v.truncate(MAX_PROBE_VESSELS);
        snap.hero_vessels = v;
    }
    if let Some(head) = w.pointer(container + CONT_HERO_TREE, "hero tree head") {
        for node in w.tree(head, HERO_NODE_LEN, MAX_HEROES, "hero tree") {
            let Some(h) = parse_hero_node(&node.bytes) else {
                continue;
            };
            if !(1..=10).contains(&h.hero_type) {
                w.notes.add(format!(
                    "hero tree: node {:#x} has key {} (expected 1-10), skipped",
                    node.addr, h.hero_type
                ));
                continue;
            }
            let what = format!("hero {} universal vessels", h.hero_type);
            let mut universal = if plausible_pointer(h.vessel_head) {
                w.vessels(h.vessel_head, &what)
            } else {
                w.notes.add(format!(
                    "{what}: tree head {:#x} (node {:#x}) is implausible",
                    h.vessel_head, node.addr
                ));
                Vec::new()
            };
            universal.truncate(MAX_PROBE_UNIVERSAL);
            snap.per_hero.push(ProbeHero {
                hero_type: h.hero_type,
                cur_vessel_id: Some(h.cur_vessel_id),
                cur_preset_idx: h.cur_preset_idx,
                universal_vessels: universal,
            });
        }
    }
    snap.character_loaded = character_loaded(snap);
}

/// Whether the snapshot shows a loaded character. Evidence of loaded data:
/// a valid preset, a non-zero relic handle anywhere (preset or vessel), a
/// hero whose current vessel differs from the fresh-game default
/// (`hero_type * 1000`, the first vessel of that hero) or a hero with a
/// current preset index. A game that has not loaded a character (title screen)
/// holds the defaults and none of these, so their absence reads as "not
/// loaded". A loaded character with nothing equipped, no preset and default
/// vessels is indistinguishable from that and also reads `Some(false)`.
/// `None` when the structures were not reachable (no hero tree or no preset
/// count), because nothing can be said then.
pub fn character_loaded(s: &ProbeSnapshot) -> Option<bool> {
    if !s.game_data_man_ok || s.preset_count.is_none() || s.per_hero.is_empty() {
        return None;
    }
    let handle = |v: &ProbeVessel| v.relics.iter().any(|&h| h != 0);
    let loaded = !s.presets.is_empty()
        || s.hero_vessels.iter().any(handle)
        || s.per_hero.iter().any(|h| {
            h.universal_vessels.iter().any(handle)
                || h.cur_preset_idx.is_some()
                || h.cur_vessel_id
                    .is_some_and(|v| v != u32::from(h.hero_type) * 1000)
        });
    Some(loaded)
}

fn read_presets<R: MemoryReader>(w: &mut Walker<'_, R>, container: u64, snap: &mut ProbeSnapshot) {
    let Some(raw) = w.bytes(container + CONT_PRESET_COUNT, 4, "preset count") else {
        return;
    };
    let count = i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let Ok(count) = u32::try_from(count) else {
        w.notes.add(format!("preset count {count} is negative"));
        return;
    };
    if count as usize > MAX_PROBE_PRESETS {
        w.notes.add(format!(
            "preset count {count} exceeds {MAX_PROBE_PRESETS}, presets not read"
        ));
        return;
    }
    snap.preset_count = Some(count);
    if count == 0 {
        return;
    }
    let first = (container + CONT_PRESETS).next_multiple_of(8);
    let Some(all) = w.bytes(first, count as usize * PRESET_SIZE, "preset array") else {
        return;
    };
    snap.presets = all
        .chunks_exact(PRESET_SIZE)
        .enumerate()
        .filter_map(|(i, e)| parse_preset(i as u32, e))
        .collect();
}

// ---------------------------------------------------------------------------
// Resolving GameDataMan
// ---------------------------------------------------------------------------

/// The `GameDataMan` signature of [`SIGNATURES`].
fn game_data_man_signature() -> Option<&'static Signature> {
    SIGNATURES.iter().find(|s| s.name == "GameDataMan")
}

/// Resolves `sig` on `image` and requires the pinned target. Returns the RVA
/// of the global. Fails closed on no match, several matches, or a target other
/// than `sig.expected_target`.
pub fn resolve_global(image: &Image<'_>, sig: &Signature) -> Result<u32, String> {
    let expected = sig
        .expected_target
        .ok_or_else(|| format!("{}: no pinned target", sig.name))?;
    let m = find_unique(image, sig).map_err(|e| format!("{}: signature: {e}", sig.name))?;
    match m.target {
        Some(t) if t == expected => Ok(t),
        other => Err(format!(
            "{}: signature resolves to {other:x?}, pinned target is {expected:#x}",
            sig.name
        )),
    }
}

/// Copies the module mapped at `base` into a buffer indexed by RVA. Pages that
/// cannot be read stay zero.
pub fn load_image<R: MemoryReader>(reader: &R, base: u64) -> Result<Vec<u8>, String> {
    const CHUNK: usize = 1 << 20;
    const PAGE: usize = 0x1000;
    let mut head = vec![0u8; PAGE];
    if !reader.read(base, &mut head) {
        return Err(format!("module headers at {base:#x} are not readable"));
    }
    let size = pe_size_of_image(&head).ok_or("module headers are not a PE64 image")? as usize;
    if !(PAGE..=1 << 30).contains(&size) {
        return Err(format!("implausible SizeOfImage {size:#x}"));
    }
    let mut image = vec![0u8; size];
    for start in (0..size).step_by(CHUNK) {
        let end = (start + CHUNK).min(size);
        if reader.read(base + start as u64, &mut image[start..end]) {
            continue;
        }
        for page in (start..end).step_by(PAGE) {
            let pend = (page + PAGE).min(end);
            let _ = reader.read(base + page as u64, &mut image[page..pend]);
        }
    }
    Ok(image)
}

/// Finds the address of the `GameDataMan` global in the module at `base`:
/// scans the in-memory image for the signature, requires a unique match that
/// resolves to the pinned RVA, and returns `base + rva`.
pub fn resolve_game_data_man<R: MemoryReader>(reader: &R, base: u64) -> Result<u64, String> {
    let sig = game_data_man_signature().ok_or("GameDataMan signature missing")?;
    let bytes = load_image(reader, base)?;
    let image = Image::from_memory(&bytes, base).map_err(|e| format!("module image: {e}"))?;
    Ok(base + u64::from(resolve_global(&image, sig)?))
}

// ---------------------------------------------------------------------------
// Fitting a snapshot into one protocol line
// ---------------------------------------------------------------------------

/// Trims `snapshot` until its message fits one protocol line, noting what was
/// dropped. The limits only matter for unusually large saves.
pub fn fit_for_wire(mut snapshot: ProbeSnapshot) -> ProbeSnapshot {
    let fits = |s: &ProbeSnapshot| {
        nr_proto::encode(&ModMessage::Probe {
            snapshot: s.clone(),
        })
        .is_ok()
    };
    if fits(&snapshot) {
        return snapshot;
    }
    for (vessels, universal, presets) in [(64, 8, 100), (24, 4, 50), (0, 0, 20), (0, 0, 0)] {
        for h in &mut snapshot.per_hero {
            h.universal_vessels.truncate(universal);
        }
        snapshot.hero_vessels.truncate(vessels);
        snapshot.presets.truncate(presets);
        snapshot.notes.push(format!(
            "snapshot trimmed to {vessels} hero vessels, {universal} universal, {presets} presets to fit one message"
        ));
        if fits(&snapshot) {
            break;
        }
    }
    snapshot
}

// ---------------------------------------------------------------------------
// Scheduling: rate limit, retry with backoff, logging on state change
// ---------------------------------------------------------------------------

/// Minimum time between two probes.
pub const MIN_INTERVAL: Duration = Duration::from_secs(1);
/// First retry delay while the data is not readable yet.
const RETRY_BASE: Duration = Duration::from_secs(1);
/// Retry delay cap.
const RETRY_MAX: Duration = Duration::from_secs(5);
/// Delay between automatic probes once everything is readable: the probe keeps
/// watching so a character loaded later (or a changed loadout) is picked up.
const WATCH_INTERVAL: Duration = Duration::from_secs(5);

/// Whether a snapshot holds everything a probe is expected to find.
pub fn is_complete(s: &ProbeSnapshot) -> bool {
    s.game_data_man_ok
        && s.hero_type.is_some()
        && s.preset_count.is_some()
        && !s.per_hero.is_empty()
}

/// A short summary of the state of a snapshot; a change is logged.
pub fn state_key(s: &ProbeSnapshot) -> String {
    format!(
        "{}|{:?}|{:?}|{}|{}|{}|{}|{:?}|{}",
        s.game_data_man_ok,
        s.hero_type,
        s.preset_count,
        s.presets.len(),
        s.per_hero.len(),
        s.hero_vessels.len(),
        s.character_loaded
            .map_or("?", |l| if l { "loaded" } else { "unloaded" }),
        s.per_hero
            .iter()
            .map(|h| h.cur_vessel_id)
            .collect::<Vec<_>>(),
        s.notes.join(";")
    )
}

/// The complete content of a snapshot as a string; a change is sent to the app
/// (a loaded character changes handles, names and vessels, not only counts).
pub fn content_key(s: &ProbeSnapshot) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// What to do with a finished probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Send the snapshot to the app.
    pub send: bool,
    /// Log one line (the state changed since the last logged probe).
    pub log: bool,
}

/// Decides when to probe. Pure: time is passed in.
#[derive(Debug, Default)]
pub struct Scheduler {
    last_run: Option<Instant>,
    connected: bool,
    auto_pending: bool,
    next_auto: Option<Instant>,
    request_pending: bool,
    running_for_request: bool,
    retry_step: u32,
    last_logged: Option<String>,
    last_sent: Option<String>,
}

impl Scheduler {
    /// New scheduler (disconnected).
    pub fn new() -> Self {
        Self::default()
    }

    /// Called every tick. `connected` is the link state, `request` whether the
    /// app asked for a probe since the last tick. Returns `true` when a probe
    /// must run now; the caller then reports it with [`Scheduler::finished`].
    pub fn tick(&mut self, now: Instant, connected: bool, request: bool) -> bool {
        if !connected {
            self.connected = false;
            self.auto_pending = false;
            self.request_pending = false;
            return false;
        }
        if !self.connected {
            // Fresh connection: probe now, then keep probing (backoff while
            // unreadable, a steady interval afterwards).
            self.connected = true;
            self.auto_pending = true;
            self.next_auto = Some(now);
            self.retry_step = 0;
            self.last_sent = None;
        }
        self.request_pending |= request;
        if self
            .last_run
            .is_some_and(|t| now.saturating_duration_since(t) < MIN_INTERVAL)
        {
            return false;
        }
        let auto_due = self.auto_pending && self.next_auto.is_none_or(|t| now >= t);
        if self.request_pending || auto_due {
            self.running_for_request = self.request_pending;
            self.request_pending = false;
            self.last_run = Some(now);
            return true;
        }
        false
    }

    /// Reports the probe started by the last `tick`.
    pub fn finished(&mut self, now: Instant, snapshot: &ProbeSnapshot) -> Outcome {
        let key = state_key(snapshot);
        let content = content_key(snapshot);
        if is_complete(snapshot) {
            self.auto_pending = true;
            self.next_auto = Some(now + WATCH_INTERVAL);
            self.retry_step = 0;
        } else {
            let factor = 1u32 << self.retry_step.min(8);
            self.next_auto = Some(now + RETRY_BASE.saturating_mul(factor).min(RETRY_MAX));
            self.retry_step = self.retry_step.saturating_add(1);
            self.auto_pending = true;
        }
        let log = self.last_logged.as_deref() != Some(key.as_str());
        if log {
            self.last_logged = Some(key.clone());
        }
        let changed = self.last_sent.as_deref() != Some(content.as_str());
        let send = self.running_for_request || changed;
        if send {
            self.last_sent = Some(content);
        }
        Outcome { send, log }
    }
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

/// What the app asked for since the last poll.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Requests {
    /// A fresh probe was requested.
    pub probe: bool,
    /// A fresh relic inventory was requested.
    pub relics: bool,
    /// A relic-screen scan was requested: (request id, include dumps).
    pub screen: Option<(u64, bool)>,
    /// An object capture was requested: (request id, max bytes per object).
    pub objects: Option<(u64, u32)>,
    /// A fast stack-only scan was requested (request id).
    pub stack: Option<u64>,
    /// Apply and undo requests, in arrival order.
    pub ops: Vec<ApplyOp>,
    /// One note per message taken from the link, for the log.
    pub received: Vec<Received>,
}

/// A request as the link delivered it, for the `request: ... received` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    /// Request kind: `probe`, `relics`, `stack`, `objects`, `screen`, `apply`
    /// or `undo`.
    pub kind: &'static str,
    /// The request id; probe and relics requests carry none.
    pub id: Option<u64>,
    /// How long it waited between the link thread reading it and the probe
    /// loop taking it.
    pub age: Duration,
}

impl Received {
    /// The log line announcing the request.
    pub fn line(&self) -> String {
        format!(
            "request: {} id={} received (queue age {} ms)",
            self.kind,
            fmt_id(self.id),
            self.age.as_millis()
        )
    }
}

fn fmt_id(id: Option<u64>) -> String {
    id.map_or_else(|| "-".to_owned(), |i| i.to_string())
}

fn fmt_hero(hero: Option<u8>) -> String {
    hero.map_or_else(|| "-".to_owned(), |h| h.to_string())
}

/// One `Driver::tick` taking this long or longer is logged.
pub const TICK_OVERRUN: Duration = Duration::from_secs(2);
/// A probe taking this long or longer is logged.
pub const SLOW_PROBE: Duration = Duration::from_millis(200);
/// A relic scan taking this long or longer is logged.
pub const SLOW_RELICS: Duration = Duration::from_millis(200);
/// Interval of the `status:` line while connected.
pub const STATUS_INTERVAL: Duration = Duration::from_secs(300);

/// The `tick:` line when a tick of `total` overran, else `None`. `other` is
/// what the three named parts do not explain.
pub fn tick_overrun_line(
    total: Duration,
    probe: Duration,
    relics: Duration,
    ops: Duration,
) -> Option<String> {
    (total >= TICK_OVERRUN).then(|| {
        let other = total.saturating_sub(probe + relics + ops);
        format!(
            "tick: took {} ms (probe {}, relics {}, ops {}, other {})",
            total.as_millis(),
            probe.as_millis(),
            relics.as_millis(),
            ops.as_millis(),
            other.as_millis()
        )
    })
}

/// Request bookkeeping for the periodic `status:` line.
#[derive(Debug, Default)]
struct Stats {
    handled: u64,
    last: Option<(&'static str, Instant)>,
    connected_since: Option<Instant>,
    last_status: Option<Instant>,
}

impl Stats {
    /// Follows the link state; returns the status line when one is due.
    fn status_line(&mut self, now: Instant, connected: bool, undo: bool) -> Option<String> {
        if !connected {
            self.connected_since = None;
            self.last_status = None;
            return None;
        }
        let since = *self.connected_since.get_or_insert(now);
        let last = *self.last_status.get_or_insert(now);
        if now.saturating_duration_since(last) < STATUS_INTERVAL {
            return None;
        }
        self.last_status = Some(now);
        let last_request = self.last.map_or_else(
            || "none".to_owned(),
            |(kind, at)| {
                format!(
                    "{kind} {} s ago",
                    now.saturating_duration_since(at).as_secs()
                )
            },
        );
        Some(format!(
            "status: connected for {} s, requests handled {}, last request {last_request}, undo available {undo}",
            now.saturating_duration_since(since).as_secs(),
            self.handled
        ))
    }
}

/// An in-memory apply request or undo request (issue #29).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyOp {
    /// Validate and apply (or dry-run) a build (the request carries its id).
    Apply(crate::apply::ApplyRequest),
    /// Undo the last real apply: request id and whether the app confirmed.
    Undo(u64, bool),
}

/// Link side of the probe: connection state, incoming requests, outgoing
/// snapshots.
pub trait Transport {
    /// The handshake with the app is established.
    fn connected(&self) -> bool;
    /// Drains incoming app messages and reports what was requested.
    fn take_requests(&self) -> Requests;
    /// Queues the snapshot for the app.
    fn send(&self, snapshot: ProbeSnapshot);
    /// Queues messages (relic chunks, screen scan results) for the app.
    fn send_messages(&self, messages: Vec<ModMessage>);
}

/// Minimum time between two relic scans.
const RELICS_MIN_INTERVAL: Duration = Duration::from_secs(1);

/// The object addresses of the most recent relic scan, kept so an apply can
/// find the relics without scanning the inventory again.
struct StoredInventory {
    at: Instant,
    generation: u32,
    objects: Vec<crate::gaitem::Located>,
}

/// Runs the probe on a schedule. One instance, driven by [`Driver::tick`].
pub struct Driver<R, T> {
    reader: R,
    transport: T,
    base: u64,
    slot: Option<Result<u64, String>>,
    gaitem_slot: u64,
    scheduler: Scheduler,
    log: fn(&str),
    loaded: bool,
    relics_pending: bool,
    relics_auto_done: bool,
    last_relics: Option<Instant>,
    relics_generation: u32,
    last_relics_key: Option<String>,
    last_objects: Vec<(usize, u64)>,
    last_inventory: Option<StoredInventory>,
    applier: crate::apply::Applier,
    writer: Box<dyn crate::apply::MemoryWriter>,
    hero: Option<u8>,
    logged_state: Option<(bool, Option<u8>, bool)>,
    stats: Stats,
    probe_requested_at: Option<Instant>,
    relics_requested_at: Option<Instant>,
}

impl<R: crate::screen::AddressSpace, T: Transport> Driver<R, T> {
    /// A driver for the module mapped at `base`. `log` receives one line per
    /// state change.
    pub fn new(reader: R, transport: T, base: u64, log: fn(&str)) -> Self {
        Self {
            reader,
            transport,
            base,
            slot: None,
            gaitem_slot: base + crate::gaitem::GAITEM_IMP_GLOBAL_RVA,
            scheduler: Scheduler::new(),
            log,
            loaded: false,
            relics_pending: false,
            relics_auto_done: false,
            last_relics: None,
            relics_generation: 0,
            last_relics_key: None,
            last_objects: Vec::new(),
            last_inventory: None,
            applier: crate::apply::Applier::new(),
            writer: Box::new(crate::apply::RefuseWriter),
            hero: None,
            logged_state: None,
            stats: Stats::default(),
            probe_requested_at: None,
            relics_requested_at: None,
        }
    }

    /// Sets the writer that real applies use (default: one that refuses).
    pub fn with_writer(mut self, writer: Box<dyn crate::apply::MemoryWriter>) -> Self {
        self.writer = writer;
        self
    }

    /// A driver whose `GameDataMan` slot is already known (tests). `base` and
    /// `gaitem_slot` locate the relic inventory.
    pub fn with_slot(
        reader: R,
        transport: T,
        slot: u64,
        base: u64,
        gaitem_slot: u64,
        log: fn(&str),
    ) -> Self {
        let mut d = Self::new(reader, transport, base, log);
        d.slot = Some(Ok(slot));
        d.gaitem_slot = gaitem_slot;
        d
    }

    /// One step: poll the transport, probe and scan relics when the schedule
    /// says so. Never panics: a panic inside is turned into a note.
    pub fn tick(&mut self, now: Instant) {
        let started = Instant::now();
        self.reader.reset();
        let requests = self.transport.take_requests();
        let connected = self.transport.connected();
        for r in &requests.received {
            (self.log)(&r.line());
        }
        if !connected && !requests.received.is_empty() {
            (self.log)(&format!(
                "request: {} request(s) ignored, the link is not connected",
                requests.received.len()
            ));
        }
        if connected && requests.probe {
            self.probe_requested_at.get_or_insert(started);
        } else if !connected {
            self.probe_requested_at = None;
        }
        // Apply and undo first: a relic scan can take many seconds on a slow
        // machine (9 s seen on Windows), and the app waits for the answer.
        let ops_started = Instant::now();
        if connected {
            for op in requests.ops {
                self.apply_op(op);
            }
        }
        let ops_took = ops_started.elapsed();
        let mut probe_took = Duration::ZERO;
        if self.scheduler.tick(now, connected, requests.probe) {
            let t = Instant::now();
            self.run_probe(now);
            probe_took = t.elapsed();
        }
        let relics_started = Instant::now();
        self.relics_tick(now, connected, requests.relics);
        let relics_took = relics_started.elapsed();
        if let (true, Some((id, dump))) = (connected, requests.screen) {
            let t = Instant::now();
            let ok = self.screen_scan(id, dump);
            self.answered("screen", Some(id), ok, t);
        }
        if let (true, Some((id, max))) = (connected, requests.objects) {
            let t = Instant::now();
            let ok = self.objects_capture(id, max);
            self.answered("objects", Some(id), ok, t);
        }
        if let (true, Some(id)) = (connected, requests.stack) {
            let t = Instant::now();
            self.stack_request(id);
            self.answered("stack", Some(id), true, t);
        }
        let state = (self.loaded, self.hero, connected);
        if self.logged_state != Some(state) {
            self.logged_state = Some(state);
            (self.log)(&format!(
                "state: loaded={} hero={} connected={}",
                state.0,
                fmt_hero(state.1),
                state.2
            ));
        }
        if let Some(line) = self
            .stats
            .status_line(now, connected, self.applier.undo_available())
        {
            (self.log)(&line);
        }
        if let Some(line) = tick_overrun_line(started.elapsed(), probe_took, relics_took, ops_took)
        {
            (self.log)(&line);
        }
    }

    /// Logs the `answered` line of a handled request and counts it.
    fn answered(&mut self, kind: &'static str, id: Option<u64>, ok: bool, since: Instant) {
        self.stats.handled += 1;
        self.stats.last = Some((kind, Instant::now()));
        (self.log)(&format!(
            "request: {kind} id={} answered ok={ok} in {} ms",
            fmt_id(id),
            Instant::now().saturating_duration_since(since).as_millis()
        ));
    }

    /// Runs one apply or undo request and answers it. A panic is an error
    /// answer, never a crash.
    fn apply_op(&mut self, op: ApplyOp) {
        use crate::apply::{ApplyEnv, ApplyRequest, Outcome};
        let started = Instant::now();
        self.reader.reset();
        let slot = match &self.slot {
            Some(s) => s.clone(),
            None => {
                let r = resolve_game_data_man(&self.reader, self.base);
                self.slot = Some(r.clone());
                r
            }
        };
        let fail = |e: String, dry: bool| Outcome {
            ok: false,
            error: Some(e),
            dry_run: dry,
            plan: None,
            undo_available: false,
        };
        let outcome = match slot {
            Err(e) => fail(format!("GameDataMan not resolved: {e}"), false),
            Ok(gdm_slot) => {
                let inventory = self
                    .last_inventory
                    .as_ref()
                    .map(|s| crate::gaitem::Inventory {
                        objects: &s.objects,
                        age: s.at.elapsed(),
                        generation: s.generation,
                    });
                let env = ApplyEnv {
                    reader: &self.reader,
                    writer: &self.writer,
                    base: self.base,
                    gdm_slot,
                    gaitem_slot: self.gaitem_slot,
                    guard_ok: true,
                    build_ok: true,
                    inventory,
                    log: &|l| (self.log)(l),
                };
                let applier = &mut self.applier;
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match op {
                    ApplyOp::Apply(req) => {
                        let req: ApplyRequest = req;
                        applier.apply(&env, &req)
                    }
                    ApplyOp::Undo(_, confirmed) => applier.undo(&env, confirmed),
                }));
                run.unwrap_or_else(|payload| {
                    (self.log)(&format!(
                        "apply: panicked: {}",
                        crate::log::panic_message(&*payload)
                    ));
                    fail(
                        "the mod panicked while handling the request (see nr-mod.log)".into(),
                        false,
                    )
                })
            }
        };
        // A panic may have left the snapshot in an unknown state; it is only
        // ever set after a fully verified write, so it stays as it is.
        let undo_available = self.applier.undo_available();
        let (kind, id, ok) = match op {
            ApplyOp::Apply(req) => ("apply", req.request_id, outcome.ok),
            ApplyOp::Undo(id, _) => ("undo", id, outcome.ok),
        };
        let msg = match op {
            ApplyOp::Apply(req) => ModMessage::ApplyResult {
                request_id: req.request_id,
                ok: outcome.ok,
                error: outcome.error,
                dry_run: req.dry_run,
                plan: outcome.plan,
                undo_available,
            },
            ApplyOp::Undo(request_id, _) => ModMessage::UndoResult {
                request_id,
                ok: outcome.ok,
                error: outcome.error,
                plan: outcome.plan,
                undo_available,
            },
        };
        self.transport.send_messages(vec![msg]);
        self.answered(kind, Some(id), ok, started);
    }

    fn run_probe(&mut self, now: Instant) {
        let log = self.log;
        self.reader.reset();
        let stats_before = self.reader.stats();
        let started = Instant::now();
        let snapshot = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.run()))
            .unwrap_or_else(|payload| {
                log(&format!(
                    "probe: panicked: {}",
                    crate::log::panic_message(&*payload)
                ));
                ProbeSnapshot {
                    notes: vec!["probe panicked, see the mod log".into()],
                    ..ProbeSnapshot::default()
                }
            });
        let took = started.elapsed();
        if took >= SLOW_PROBE {
            log(&format!(
                "probe: took {} ms ({})",
                took.as_millis(),
                self.reader.stats().since(stats_before).describe()
            ));
        }
        self.loaded = snapshot.character_loaded == Some(true);
        self.hero = snapshot.hero_type;
        let outcome = self.scheduler.finished(now, &snapshot);
        if outcome.log {
            (self.log)(&format!(
                "probe: game_data_man_ok={} hero={:?} presets={:?}/{} heroes={} hero_vessels={} loaded={:?} notes={:?}",
                snapshot.game_data_man_ok,
                snapshot.hero_type,
                snapshot.preset_count,
                snapshot.presets.len(),
                snapshot.per_hero.len(),
                snapshot.hero_vessels.len(),
                snapshot.character_loaded,
                snapshot.notes,
            ));
        }
        let ok = snapshot.game_data_man_ok;
        if outcome.send {
            self.transport.send(fit_for_wire(snapshot));
        }
        if self.scheduler.running_for_request
            && let Some(at) = self.probe_requested_at.take()
        {
            self.answered("probe", None, ok, at);
        }
    }

    /// The probe chain's hero byte, for the screen diagnostics.
    fn hero_byte(&self) -> Option<u8> {
        match &self.slot {
            Some(Ok(slot)) => probe(&self.reader, *slot).hero_type,
            _ => None,
        }
    }

    /// One heap scan; remembers the heap objects it found for later captures.
    #[allow(clippy::type_complexity)]
    fn run_scan(
        &mut self,
    ) -> Option<(
        Vec<crate::screen::Target>,
        crate::screen::ScanResult,
        Vec<crate::screen::ThreadStack>,
    )> {
        use crate::screen;
        let targets = screen::targets(self.base);
        let excluded = [screen::own_stack_window()];
        let stacks = self.reader.thread_stacks();
        let ranges = screen::stack_ranges(&stacks);
        let mut pace = screen::RealPace::new();
        let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            screen::scan(&self.reader, &targets, &excluded, &ranges, &mut pace)
        })) {
            Ok(r) => r,
            Err(payload) => {
                (self.log)(&format!(
                    "screen: scan panicked: {}",
                    crate::log::panic_message(&*payload)
                ));
                return None;
            }
        };
        self.last_objects = result
            .hits
            .iter()
            .enumerate()
            .flat_map(|(ci, h)| h.addresses.iter().map(move |&a| (ci, a)))
            .collect();
        Some((targets, result, stacks))
    }

    /// Runs one relic-screen scan for the app (read-only, bounded, see
    /// [`crate::screen`]) and sends its snapshot. A count never decides
    /// whether the relic list is open, so no `Screen` state is published.
    fn screen_scan(&mut self, request_id: u64, dump: bool) -> bool {
        let Some((targets, result, stacks)) = self.run_scan() else {
            return false;
        };
        let snapshot = crate::screen::snapshot(
            &self.reader,
            &targets,
            &result,
            &stacks,
            dump,
            self.hero_byte(),
        );
        let counts: Vec<String> = snapshot
            .classes
            .iter()
            .map(|c| format!("{}={}+{}stack", c.class, c.count, c.stack_hits))
            .collect();
        let keys: Vec<&String> = snapshot
            .classes
            .iter()
            .flat_map(|c| c.stack_keys.iter())
            .collect();
        (self.log)(&format!(
            "screen: {} stack_keys={:?} hero_byte={:?} {} MiB in {} ms complete={} {:?}",
            counts.join(" "),
            keys,
            snapshot.hero_byte,
            snapshot.scan.bytes_scanned >> 20,
            snapshot.scan.duration_ms,
            snapshot.scan.complete,
            snapshot.notes,
        ));
        self.transport.send_messages(vec![ModMessage::ScreenScan {
            request_id,
            snapshot,
        }]);
        true
    }

    /// The fast stack-only scan: stack-resident dialog objects with their
    /// memory, notes describing every thread, the hits logged.
    fn stack_capture(&mut self) -> nr_proto::ObjectsSnapshot {
        use crate::screen;
        let started = Instant::now();
        let targets = screen::targets(self.base);
        let excluded = [screen::own_stack_window()];
        let stacks = self.reader.thread_stacks();
        let scan = screen::scan_stacks(&self.reader, &targets, &stacks, &excluded);
        let (objects, mut notes) = screen::stack_objects(&self.reader, &targets, &scan, &stacks);
        let micros = started.elapsed().as_micros();
        let mut lines = vec![format!(
            "stack scan: {} threads, {} KiB read, {} hits, {} us",
            scan.stacks_scanned,
            scan.bytes_scanned >> 10,
            scan.hits.len(),
            micros
        )];
        for t in &stacks {
            let start = if t.start_address >= self.base && t.start_address - self.base < 0x800_0000
            {
                format!("rva {:#x}", t.start_address - self.base)
            } else {
                format!("{:#x}", t.start_address)
            };
            let hits: Vec<String> = scan
                .hits
                .iter()
                .filter(|h| h.thread_id == t.thread_id)
                .map(|h| format!("{}+{:#x}", targets[h.target].class, t.high - h.address))
                .collect();
            lines.push(format!(
                "thread {} start {} stack {:#x}-{:#x} hits {:?}",
                t.thread_id, start, t.low, t.high, hits
            ));
        }
        (self.log)(&format!("stack: {}", lines.join("; ")));
        lines.append(&mut notes);
        nr_proto::ObjectsSnapshot {
            hero_byte: self.hero_byte(),
            objects,
            notes: lines,
        }
    }

    /// Answers a stack request with the keyed stack objects.
    fn stack_request(&mut self, request_id: u64) {
        let snap = self.stack_capture();
        self.transport.send_messages(snap.to_messages(request_id));
    }

    /// Reads the persistent dialog objects found by the last scan (scanning
    /// first when there is none), plus the stack-resident ones, and sends them
    /// as capture fragments.
    fn objects_capture(&mut self, request_id: u64, max_per_object: u32) -> bool {
        let mut notes = Vec::new();
        if self.last_objects.is_empty() {
            notes.push("no earlier scan: scanned first".to_owned());
            if self.run_scan().is_none() {
                return false;
            }
        }
        let targets = crate::screen::targets(self.base);
        let mut snap = crate::screen::capture(
            &self.reader,
            &targets,
            &self.last_objects,
            max_per_object,
            self.hero_byte(),
        );
        notes.append(&mut snap.notes);
        let mut stack = self.stack_capture();
        snap.objects.append(&mut stack.objects);
        notes.append(&mut stack.notes);
        snap.notes = notes;
        (self.log)(&format!(
            "capture: {} objects, {} bytes, hero_byte={:?} {:?}",
            snap.objects.len(),
            snap.objects.iter().map(|o| o.bytes.len()).sum::<usize>(),
            snap.hero_byte,
            snap.notes
        ));
        self.transport.send_messages(snap.to_messages(request_id));
        true
    }

    /// Scans the relic inventory on request and once after each character
    /// load; at most once a second.
    fn relics_tick(&mut self, now: Instant, connected: bool, requested: bool) {
        if !connected {
            self.relics_pending = false;
            self.relics_auto_done = false;
            self.relics_requested_at = None;
            return;
        }
        self.relics_pending |= requested;
        if requested {
            self.relics_requested_at.get_or_insert(now);
        }
        if !self.loaded {
            self.relics_auto_done = false;
        }
        let wanted = self.relics_pending || (self.loaded && !self.relics_auto_done);
        let due = self
            .last_relics
            .is_none_or(|t| now.saturating_duration_since(t) >= RELICS_MIN_INTERVAL);
        if !wanted || !due || !matches!(self.slot, Some(Ok(_))) {
            return;
        }
        self.last_relics = Some(now);
        self.relics_pending = false;
        if self.loaded {
            self.relics_auto_done = true;
        }
        let log = self.log;
        self.reader.reset();
        let stats_before = self.reader.stats();
        let started = Instant::now();
        let (scan, timings, objects) =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::gaitem::scan_located(&self.reader, self.base, self.gaitem_slot)
            }))
            .unwrap_or_else(|payload| {
                log(&format!(
                    "relics: scan panicked: {}",
                    crate::log::panic_message(&*payload)
                ));
                (
                    nr_proto::RelicsSnapshot {
                        notes: vec!["relic scan panicked, see the mod log".into()],
                        ..Default::default()
                    },
                    crate::gaitem::ScanTimings::default(),
                    Vec::new(),
                )
            });
        let took = started.elapsed();
        let stats = self.reader.stats().since(stats_before);
        let key = format!(
            "{}|{}|{}|{:?}",
            scan.relics.len(),
            scan.slots_scanned,
            scan.other_objects,
            scan.notes
        );
        if self.last_relics_key.as_deref() != Some(key.as_str()) {
            (self.log)(&format!(
                "relics: {} relics, {} other objects, {} slots, notes={:?}",
                scan.relics.len(),
                scan.other_objects,
                scan.slots_scanned,
                scan.notes
            ));
            self.last_relics_key = Some(key);
        }
        self.relics_generation = self.relics_generation.wrapping_add(1);
        self.last_inventory = Some(StoredInventory {
            at: Instant::now(),
            generation: self.relics_generation,
            objects,
        });
        let send_started = Instant::now();
        self.transport
            .send_messages(scan.to_chunks(self.relics_generation));
        let send_took = send_started.elapsed();
        if took + send_took >= SLOW_RELICS {
            (self.log)(&format!(
                "relics: scan took {} ms (table read {} ms, objects read {} ms, {} reads, chunk send {} ms) ({})",
                took.as_millis(),
                timings.table.as_millis(),
                timings.objects.as_millis(),
                timings.reads,
                send_took.as_millis(),
                stats.describe()
            ));
        }
        if let Some(at) = self.relics_requested_at.take() {
            self.answered("relics", None, scan.notes.is_empty(), at);
        }
    }

    fn run(&mut self) -> ProbeSnapshot {
        let slot = match &self.slot {
            Some(s) => s.clone(),
            None => {
                let r = resolve_game_data_man(&self.reader, self.base);
                self.slot = Some(r.clone());
                r
            }
        };
        match slot {
            Ok(slot) => probe(&self.reader, slot),
            Err(e) => ProbeSnapshot {
                notes: vec![format!("GameDataMan not resolved: {e}")],
                ..ProbeSnapshot::default()
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Real memory access (Windows)
// ---------------------------------------------------------------------------

/// Reads the current process. Every region touched is checked with
/// `VirtualQuery` (committed, readable, not a guard page); the verdicts are
/// kept in a small [`RegionCache`] until [`MemoryReader::reset`], so a scan
/// that touches thousands of objects in the same heap region asks Windows
/// once. Copies use `ReadProcessMemory`.
#[cfg(windows)]
#[derive(Debug, Default)]
pub struct ProcessReader {
    cache: std::cell::RefCell<RegionCache>,
    stats: std::cell::Cell<ReaderStats>,
}

#[cfg(windows)]
impl ProcessReader {
    /// A reader with an empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// One `VirtualQuery` verdict for the region holding `addr`, timed.
    fn query(&self, addr: u64) -> Option<Region> {
        use std::ffi::c_void;
        use std::mem::{size_of, zeroed};
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
            PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY,
            VirtualQuery,
        };

        const READABLE: u32 = PAGE_READONLY
            | PAGE_READWRITE
            | PAGE_WRITECOPY
            | PAGE_EXECUTE_READ
            | PAGE_EXECUTE_READWRITE
            | PAGE_EXECUTE_WRITECOPY;
        // SAFETY: `info` is a plain-old-data out parameter of the size
        // passed; VirtualQuery only reads the address space description.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { zeroed() };
        let started = Instant::now();
        let got = unsafe {
            VirtualQuery(
                addr as usize as *const c_void,
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        let mut s = self.stats.get();
        s.vq_calls += 1;
        s.vq_nanos += started.elapsed().as_nanos() as u64;
        self.stats.set(s);
        if got == 0 {
            return None;
        }
        let base = info.BaseAddress as usize as u64;
        Some(Region {
            base,
            end: base.saturating_add(info.RegionSize as u64),
            ok: info.State == MEM_COMMIT
                && info.Protect & READABLE != 0
                && info.Protect & PAGE_GUARD == 0,
        })
    }
}

#[cfg(windows)]
impl MemoryReader for ProcessReader {
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        use std::ffi::c_void;
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        if buf.is_empty() {
            return true;
        }
        let Some(end) = addr.checked_add(buf.len() as u64) else {
            return false;
        };
        if addr < MIN_PTR || end > MAX_PTR {
            return false;
        }
        if !self
            .cache
            .borrow_mut()
            .check(addr, end, |at| self.query(at))
        {
            return false;
        }
        let mut read = 0usize;
        let started = Instant::now();
        // SAFETY: the range was just verified committed and readable;
        // ReadProcessMemory on the own process returns an error instead of
        // faulting should the pages vanish in between, and `buf` is valid for
        // `buf.len()` writes.
        let ok = unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                addr as usize as *const c_void,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut read,
            )
        };
        let mut s = self.stats.get();
        s.rpm_calls += 1;
        s.rpm_nanos += started.elapsed().as_nanos() as u64;
        self.stats.set(s);
        let ok = ok != 0 && read == buf.len();
        if !ok {
            // The cached verdict was wrong (the pages changed): forget it.
            self.cache.borrow_mut().forget(addr, end);
        }
        ok
    }

    fn reset(&self) {
        self.cache.borrow_mut().clear();
    }

    fn stats(&self) -> ReaderStats {
        self.stats.get()
    }
}

/// Starts the probe thread for the running game. `transport` connects it to
/// the link; call this only after the link has started.
#[cfg(windows)]
pub fn spawn<T: Transport + Send + 'static>(transport: T) {
    use std::ptr;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

    // SAFETY: a null name asks for the handle of the process executable.
    let base = unsafe { GetModuleHandleW(ptr::null()) } as usize as u64;
    if base == 0 {
        crate::log::warn("probe: cannot resolve the game module base");
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("nr-probe".into())
        .spawn(move || {
            let mut driver = Driver::new(ProcessReader::new(), transport, base, crate::log::info)
                .with_writer(Box::new(crate::apply::ProcessWriter));
            loop {
                driver.tick(Instant::now());
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    match spawned {
        Ok(_) => crate::log::info("probe: started (read-only)"),
        Err(e) => crate::log::warn(&format!("probe: cannot start thread: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    /// A synthetic address space: disjoint readable regions.
    #[derive(Default)]
    struct Mem {
        regions: BTreeMap<u64, Vec<u8>>,
        next: u64,
    }

    impl MemoryReader for Mem {
        fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
            let Some((&start, data)) = self.regions.range(..=addr).next_back() else {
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

    impl Mem {
        fn new() -> Self {
            Mem {
                regions: BTreeMap::new(),
                next: 0x1000_0000,
            }
        }
        /// Allocates a zeroed, 16-byte aligned region.
        fn alloc(&mut self, len: usize) -> u64 {
            let addr = self.next;
            self.next += (len as u64 + 0x1F) & !0xF;
            self.regions.insert(addr, vec![0; len]);
            addr
        }
        fn write(&mut self, addr: u64, data: &[u8]) {
            let (&start, region) = self.regions.range_mut(..=addr).next_back().unwrap();
            let off = (addr - start) as usize;
            region[off..off + data.len()].copy_from_slice(data);
        }
        fn put_u64(&mut self, addr: u64, v: u64) {
            self.write(addr, &v.to_le_bytes());
        }
        fn put_u32(&mut self, addr: u64, v: u32) {
            self.write(addr, &v.to_le_bytes());
        }
        /// Builds a tree from node images (links are filled in), returns the head.
        fn tree(&mut self, nodes: Vec<Vec<u8>>) -> u64 {
            let head = self.alloc(0x40);
            self.write(head + NODE_ISNIL as u64, &[1]);
            let addrs: Vec<u64> = nodes
                .iter()
                .map(|n| {
                    let a = self.alloc(n.len());
                    self.write(a, n);
                    a
                })
                .collect();
            fn link(m: &mut Mem, addrs: &[u64], head: u64, parent: u64) -> u64 {
                if addrs.is_empty() {
                    return head;
                }
                let mid = addrs.len() / 2;
                let node = addrs[mid];
                let left = link(m, &addrs[..mid], head, node);
                let right = link(m, &addrs[mid + 1..], head, node);
                m.put_u64(node, left);
                m.put_u64(node + 8, parent);
                m.put_u64(node + 0x10, right);
                node
            }
            let root = link(self, &addrs, head, head);
            self.put_u64(head + HEAD_ROOT, root);
            head
        }
    }

    fn vessel_node(id: u32, relics: [u32; 6]) -> Vec<u8> {
        let mut n = vec![0u8; VESSEL_NODE_LEN];
        n[VESSEL_KEY..VESSEL_KEY + 4].copy_from_slice(&id.to_le_bytes());
        n[VESSEL_REC..VESSEL_REC + 4].copy_from_slice(&id.to_le_bytes());
        for (i, r) in relics.iter().enumerate() {
            n[VESSEL_REC + 4 + i * 4..VESSEL_REC + 8 + i * 4].copy_from_slice(&r.to_le_bytes());
        }
        n
    }

    fn hero_node(hero: u8, preset_idx: i8, vessel: u32, vessel_head: u64) -> Vec<u8> {
        let mut n = vec![0u8; HERO_NODE_LEN];
        n[HERO_KEY] = hero;
        n[HERO_PRESET_IDX] = preset_idx as u8;
        n[HERO_VESSEL..HERO_VESSEL + 4].copy_from_slice(&vessel.to_le_bytes());
        n[HERO_VESSEL_HEAD..HERO_VESSEL_HEAD + 8].copy_from_slice(&vessel_head.to_le_bytes());
        n
    }

    fn preset_entry(hero: u8, name: &str, vessel: u32, relics: [u32; 6]) -> [u8; PRESET_SIZE] {
        let mut e = [0u8; PRESET_SIZE];
        e[0] = 1;
        e[1] = hero;
        for (i, u) in name.encode_utf16().take(PRESET_NAME_UNITS).enumerate() {
            e[4 + i * 2..6 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
        e[0x2C..0x30].copy_from_slice(&vessel.to_le_bytes());
        for (i, r) in relics.iter().enumerate() {
            e[0x30 + i * 4..0x34 + i * 4].copy_from_slice(&r.to_le_bytes());
        }
        e
    }

    /// Everything a healthy game would have; returns (memory, slot, container).
    fn world() -> (Mem, u64, u64) {
        let mut m = Mem::new();
        let slot = m.alloc(8);
        let gdm = m.alloc(0x20);
        let pgd = m.alloc(0x800);
        let container = m.alloc(0x2000);
        m.put_u64(slot, gdm);
        m.put_u64(gdm + 8, pgd);
        m.write(pgd + 0xC7, &[4]);
        m.put_u64(pgd + 0x6F8, container);
        m.put_u32(container + 0x1F78, 100);
        let p0 = preset_entry(4, "Duchess run", 1000, [11, 12, 13, 0, 0, 0]);
        let p7 = preset_entry(3, "\u{e9}t\u{e9}", 2000, [21, 22, 23, 24, 25, 26]);
        m.write(container + 0x30, &p0);
        m.write(container + 0x30 + 7 * 80, &p7);
        let shared = m.tree(vec![vessel_node(9000, [0; 6]), vessel_node(9001, [1; 6])]);
        let h3v = m.tree(vec![vessel_node(2000, [21, 22, 23, 24, 25, 26])]);
        let h4v = m.tree(vec![
            vessel_node(1000, [11, 12, 13, 0, 0, 0]),
            vessel_node(1001, [0; 6]),
            vessel_node(1002, [0; 6]),
        ]);
        let heroes = m.tree(vec![
            hero_node(3, 7, 2000, h3v),
            hero_node(4, 0, 1000, h4v),
            hero_node(9, -1, 3000, shared),
        ]);
        m.put_u64(container + 8, shared);
        m.put_u64(container + 0x20, heroes);
        (m, slot, container)
    }

    #[test]
    fn preset_entry_parsing() {
        let e = preset_entry(4, "Duchess", 1000, [1, 2, 3, 4, 5, 6]);
        let p = parse_preset(9, &e).unwrap();
        assert_eq!(p.index, 9);
        assert_eq!(p.hero_id, 4);
        assert_eq!(p.name, "Duchess");
        assert_eq!(p.vessel_id, 1000);
        assert_eq!(p.relics, [1, 2, 3, 4, 5, 6]);
        // Free slot, valid byte 0 and 2, short buffer.
        let mut free = e;
        free[0] = 0;
        assert_eq!(parse_preset(0, &free), None);
        free[0] = 2;
        assert_eq!(parse_preset(0, &free), None);
        assert_eq!(parse_preset(0, &e[..79]), None);
        // A name that fills all 18 units has no terminator.
        let full = preset_entry(1, &"x".repeat(18), 1, [0; 6]);
        assert_eq!(parse_preset(0, &full).unwrap().name, "x".repeat(18));
    }

    #[test]
    fn vessel_and_hero_node_parsing() {
        let v = vessel_node(7, [1, 2, 3, 4, 5, 6]);
        let (key, rec) = parse_vessel_node(&v).unwrap();
        assert_eq!(key, 7);
        assert_eq!(rec.relics, [1, 2, 3, 4, 5, 6]);
        assert_eq!(parse_vessel_node(&v[..VESSEL_NODE_LEN - 1]), None);
        assert_eq!(parse_vessel_record(&v[VESSEL_REC..VESSEL_REC + 27]), None);

        let h = parse_hero_node(&hero_node(2, 5, 77, 0x1234_0000)).unwrap();
        assert_eq!(h.hero_type, 2);
        assert_eq!(h.cur_preset_idx, Some(5));
        assert_eq!(h.cur_vessel_id, 77);
        assert_eq!(h.vessel_head, 0x1234_0000);
        assert_eq!(
            parse_hero_node(&hero_node(2, -1, 1, 0))
                .unwrap()
                .cur_preset_idx,
            None
        );
        assert_eq!(parse_hero_node(&[0; 0x3F]), None);

        let mut n = vec![0u8; 0x1A];
        n[0..8].copy_from_slice(&5u64.to_le_bytes());
        n[0x10..0x18].copy_from_slice(&6u64.to_le_bytes());
        n[0x19] = 1;
        assert_eq!(
            parse_tree_links(&n),
            Some(TreeLinks {
                left: 5,
                right: 6,
                is_nil: true
            })
        );
        assert_eq!(parse_tree_links(&n[..0x19]), None);
    }

    #[test]
    fn walks_the_whole_chain() {
        let (m, slot, _) = world();
        let s = probe(&m, slot);
        assert!(s.game_data_man_ok);
        assert_eq!(s.hero_type, Some(4));
        assert_eq!(s.preset_count, Some(100));
        assert_eq!(s.presets.len(), 2);
        assert_eq!(s.presets[0].index, 0);
        assert_eq!(s.presets[0].name, "Duchess run");
        assert_eq!(s.presets[1].index, 7);
        assert_eq!(s.presets[1].name, "\u{e9}t\u{e9}");
        assert_eq!(s.presets[1].relics, [21, 22, 23, 24, 25, 26]);
        let heroes: Vec<_> = s.per_hero.iter().map(|h| h.hero_type).collect();
        assert_eq!(heroes, [3, 4, 9]);
        assert_eq!(s.per_hero[0].cur_preset_idx, Some(7));
        assert_eq!(s.per_hero[1].cur_vessel_id, Some(1000));
        assert_eq!(s.per_hero[2].cur_preset_idx, None);
        let ids: Vec<_> = s.per_hero[1]
            .universal_vessels
            .iter()
            .map(|v| v.vessel_id)
            .collect();
        assert_eq!(ids, [1000, 1001, 1002]);
        assert_eq!(
            s.per_hero[1].universal_vessels[0].relics,
            [11, 12, 13, 0, 0, 0]
        );
        let shared: Vec<_> = s.hero_vessels.iter().map(|v| v.vessel_id).collect();
        assert_eq!(shared, [9000, 9001]);
        assert!(s.notes.is_empty(), "{:?}", s.notes);
        assert!(is_complete(&s));
    }

    #[test]
    fn null_game_data_man_is_a_note_not_a_read() {
        let (mut m, slot, _) = world();
        m.put_u64(slot, 0);
        let s = probe(&m, slot);
        assert!(!s.game_data_man_ok);
        assert_eq!(s.hero_type, None);
        assert!(
            s.notes
                .iter()
                .any(|n| n.contains("GameDataMan") && n.contains("null"))
        );
        assert!(!is_complete(&s));
    }

    #[test]
    fn unreadable_slot_and_bad_pointers_stop_the_chain() {
        let (m, _, _) = world();
        let s = probe(&m, 0x7000_0000);
        assert!(!s.game_data_man_ok);
        assert!(s.notes[0].contains("not readable"));

        // Pointers that are misaligned, tiny or non canonical are not followed.
        for bad in [0x1001u64, 0x20, 0xFFFF_8000_0000_0000, u64::MAX] {
            let (mut m, slot, _) = world();
            let gdm = {
                let mut b = [0u8; 8];
                assert!(m.read(slot, &mut b));
                u64::from_le_bytes(b)
            };
            m.put_u64(gdm + 8, bad);
            let s = probe(&m, slot);
            assert!(!s.game_data_man_ok, "{bad:#x}");
            assert!(
                s.notes.iter().any(|n| n.contains("implausible")),
                "{bad:#x}"
            );
        }
        // A plausible pointer into unmapped memory is "not readable".
        let (mut m, slot, _) = world();
        let gdm = {
            let mut b = [0u8; 8];
            m.read(slot, &mut b);
            u64::from_le_bytes(b)
        };
        m.put_u64(gdm + 8, 0x5000_0000);
        let s = probe(&m, slot);
        assert!(!s.game_data_man_ok);
        assert!(
            s.notes
                .iter()
                .any(|n| n.contains("0x500000c7") && n.contains("not readable"))
        );
    }

    #[test]
    fn missing_container_keeps_hero_and_flags_the_rest() {
        let (mut m, slot, _) = world();
        let pgd = {
            let mut b = [0u8; 8];
            m.read(slot, &mut b);
            let gdm = u64::from_le_bytes(b);
            m.read(gdm + 8, &mut b);
            u64::from_le_bytes(b)
        };
        m.put_u64(pgd + 0x6F8, 0);
        let s = probe(&m, slot);
        assert!(s.game_data_man_ok);
        assert_eq!(s.hero_type, Some(4));
        assert_eq!(s.preset_count, None);
        assert!(s.per_hero.is_empty());
        assert!(
            s.notes
                .iter()
                .any(|n| n.contains("preset container") && n.contains("null"))
        );
        assert!(!is_complete(&s));
    }

    #[test]
    fn implausible_hero_byte_and_preset_count() {
        let (mut m, slot, container) = world();
        let pgd = {
            let mut b = [0u8; 8];
            m.read(slot, &mut b);
            let gdm = u64::from_le_bytes(b);
            m.read(gdm + 8, &mut b);
            u64::from_le_bytes(b)
        };
        m.write(pgd + 0xC7, &[0]);
        m.put_u32(container + 0x1F78, 101);
        let s = probe(&m, slot);
        assert_eq!(s.hero_type, None);
        assert_eq!(s.preset_count, None);
        assert!(s.presets.is_empty());
        assert!(s.notes.iter().any(|n| n.contains("hero byte")));
        assert!(s.notes.iter().any(|n| n.contains("preset count 101")));
        m.put_u32(container + 0x1F78, u32::MAX);
        assert!(probe(&m, slot).notes.iter().any(|n| n.contains("negative")));
        m.put_u32(container + 0x1F78, 0);
        let s = probe(&m, slot);
        assert_eq!(s.preset_count, Some(0));
        assert!(s.presets.is_empty());
    }

    #[test]
    fn preset_array_in_short_memory_is_not_over_read() {
        let (mut m, slot, container) = world();
        // Part of the claimed array is unmapped; the count field is mapped.
        let data = m.regions.remove(&container).unwrap();
        m.regions.insert(container, data[..0x1000].to_vec());
        m.regions
            .insert(container + 0x1F78, data[0x1F78..].to_vec());
        let s = probe(&m, slot);
        assert_eq!(s.preset_count, Some(100));
        assert!(s.presets.is_empty());
        assert!(s.notes.iter().any(|n| n.contains("preset array")));
    }

    #[test]
    fn tree_loop_is_detected_and_ends() {
        let (mut m, slot, container) = world();
        // Make the hero tree's root a node whose left child is itself.
        let mut b = [0u8; 8];
        m.read(container + 0x20, &mut b);
        let head = u64::from_le_bytes(b);
        m.read(head + HEAD_ROOT, &mut b);
        let root = u64::from_le_bytes(b);
        m.put_u64(root, root);
        let s = probe(&m, slot);
        assert!(
            s.notes.iter().any(|n| n.contains("loop detected")),
            "{:?}",
            s.notes
        );
        // It still terminates and still reads the preset part.
        assert_eq!(s.presets.len(), 2);
    }

    #[test]
    fn cyclic_right_chain_terminates_with_cap() {
        let (mut m, slot, container) = world();
        let mut b = [0u8; 8];
        m.read(container + CONT_HERO_VESSELS, &mut b);
        let head = u64::from_le_bytes(b);
        m.read(head + HEAD_ROOT, &mut b);
        let root = u64::from_le_bytes(b);
        // right child points back to the root
        m.put_u64(root + 0x10, root);
        let s = probe(&m, slot);
        assert!(s.notes.iter().any(|n| n.contains("loop detected")));
    }

    #[test]
    fn broken_tree_pieces_are_noted_and_skipped() {
        let (mut m, slot, container) = world();
        // A hero node with an out of range key, one with a bad vessel head.
        let bad_head = m.alloc(0x40); // isnil stays 0
        let heroes = m.tree(vec![
            hero_node(0, 0, 1, 0),
            hero_node(2, 1, 5, bad_head),
            hero_node(5, 1, 5, 0x10),
        ]);
        m.put_u64(container + 0x20, heroes);
        let s = probe(&m, slot);
        let types: Vec<_> = s.per_hero.iter().map(|h| h.hero_type).collect();
        assert_eq!(types, [2, 5]);
        assert!(s.per_hero.iter().all(|h| h.universal_vessels.is_empty()));
        assert!(s.notes.iter().any(|n| n.contains("key 0")));
        assert!(s.notes.iter().any(|n| n.contains("not a tree head")));
        assert!(s.notes.iter().any(|n| n.contains("implausible")));
    }

    #[test]
    fn child_pointer_into_unmapped_memory_keeps_readable_part() {
        let (mut m, slot, container) = world();
        let mut b = [0u8; 8];
        m.read(container + CONT_HERO_VESSELS, &mut b);
        let head = u64::from_le_bytes(b);
        m.read(head + HEAD_ROOT, &mut b);
        let root = u64::from_le_bytes(b);
        m.put_u64(root + 0x10, 0x6000_0000);
        let s = probe(&m, slot);
        assert!(
            s.notes
                .iter()
                .any(|n| n.contains("0x6000000") && n.contains("not readable"))
        );
        assert!(!s.hero_vessels.is_empty());
    }

    #[test]
    fn empty_tree_is_valid() {
        let (mut m, slot, container) = world();
        let empty = m.tree(vec![]);
        m.put_u64(container + CONT_HERO_VESSELS, empty);
        let s = probe(&m, slot);
        assert!(s.hero_vessels.is_empty());
        assert!(s.notes.is_empty(), "{:?}", s.notes);
    }

    #[test]
    fn huge_tree_is_cut_off() {
        let (mut m, slot, container) = world();
        let nodes = (0..(MAX_VESSEL_NODES + 40) as u32)
            .map(|i| vessel_node(i, [0; 6]))
            .collect();
        let big = m.tree(nodes);
        m.put_u64(container + CONT_HERO_VESSELS, big);
        let s = probe(&m, slot);
        assert!(s.notes.iter().any(|n| n.contains("cut off")));
        assert_eq!(s.hero_vessels.len(), MAX_PROBE_VESSELS);
    }

    #[test]
    fn pe_size_of_image_reads_the_header() {
        let mut h = vec![0u8; 0x200];
        h[..2].copy_from_slice(b"MZ");
        h[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        h[0x80..0x84].copy_from_slice(b"PE\0\0");
        h[0x80 + 24..0x80 + 26].copy_from_slice(&[0x0B, 0x02]);
        h[0x80 + 24 + 56..0x80 + 24 + 60].copy_from_slice(&0x4000_0000u32.to_le_bytes());
        assert_eq!(pe_size_of_image(&h), Some(0x4000_0000));
        h[0x80] = b'X';
        assert_eq!(pe_size_of_image(&h), None);
        assert_eq!(pe_size_of_image(&h[..0x10]), None);
    }

    /// A tiny PE64 with one executable section holding the test pattern.
    fn tiny_pe(size: usize, text_rva: u32, at: u32, disp_target: u32) -> Vec<u8> {
        let mut f = vec![0u8; size];
        f[..2].copy_from_slice(b"MZ");
        f[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        f[0x80..0x84].copy_from_slice(b"PE\0\0");
        f[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        f[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
        f[0x94..0x96].copy_from_slice(&0xF0u16.to_le_bytes());
        let opt = 0x80 + 24;
        f[opt..opt + 2].copy_from_slice(&[0x0B, 0x02]);
        f[opt + 56..opt + 60].copy_from_slice(&(size as u32).to_le_bytes());
        f[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
        let sec = opt + 0xF0;
        f[sec..sec + 5].copy_from_slice(b".text");
        f[sec + 8..sec + 12].copy_from_slice(&0x1000u32.to_le_bytes());
        f[sec + 12..sec + 16].copy_from_slice(&text_rva.to_le_bytes());
        f[sec + 16..sec + 20].copy_from_slice(&0x1000u32.to_le_bytes());
        f[sec + 20..sec + 24].copy_from_slice(&text_rva.to_le_bytes());
        f[sec + 36..sec + 40].copy_from_slice(&0x6000_0020u32.to_le_bytes());
        let code: [u8; 12] = [0x48, 0x8B, 0x0D, 0, 0, 0, 0, 0xF3, 0x48, 0x0F, 0x2C, 0xC0];
        let a = at as usize;
        f[a..a + 12].copy_from_slice(&code);
        let disp = disp_target as i64 - (at as i64 + 7);
        f[a + 3..a + 7].copy_from_slice(&(disp as i32).to_le_bytes());
        f
    }

    const TEST_SIG: Signature = Signature {
        name: "GameDataMan",
        pattern: "48 8B 0D ?? ?? ?? ?? F3 48 0F 2C C0",
        resolve: crate::signatures::Resolve::RipRelative {
            disp_offset: 3,
            instr_len: 7,
        },
        expected_rva: None,
        expected_target: Some(0x2800),
    };

    #[test]
    fn resolve_global_requires_the_pinned_target() {
        let pe = tiny_pe(0x3000, 0x1000, 0x1100, 0x2800);
        let image = Image::from_memory(&pe, 0x1_4000_0000).unwrap();
        assert_eq!(resolve_global(&image, &TEST_SIG), Ok(0x2800));
        // Same code resolving elsewhere: refused.
        let moved = tiny_pe(0x3000, 0x1000, 0x1100, 0x2808);
        let image = Image::from_memory(&moved, 0x1_4000_0000).unwrap();
        assert!(
            resolve_global(&image, &TEST_SIG)
                .unwrap_err()
                .contains("pinned")
        );
        // No pinned target: refused.
        let unpinned = Signature {
            expected_target: None,
            ..TEST_SIG
        };
        assert!(resolve_global(&image, &unpinned).is_err());
        // No match at all.
        let blank = tiny_pe(0x3000, 0x1000, 0x1100, 0x2800);
        let mut blank = blank;
        blank[0x1100] = 0;
        let image = Image::from_memory(&blank, 0x1_4000_0000).unwrap();
        assert!(
            resolve_global(&image, &TEST_SIG)
                .unwrap_err()
                .contains("signature")
        );
    }

    #[test]
    fn load_image_copies_by_rva_and_tolerates_unreadable_pages() {
        let base = 0x1_4000_0000u64;
        let pe = tiny_pe(0x3000, 0x1000, 0x1100, 0x2800);
        let mut m = Mem::new();
        // Map the module page by page, leaving the last page unmapped.
        for page in 0..2u64 {
            let lo = (page * 0x1000) as usize;
            m.regions
                .insert(base + page * 0x1000, pe[lo..lo + 0x1000].to_vec());
        }
        // The headers page alone is shorter than a chunk read, so the chunk
        // read fails and pages are copied one by one.
        let img = load_image(&m, base).unwrap();
        assert_eq!(img.len(), 0x3000);
        assert_eq!(&img[..0x2000], &pe[..0x2000]);
        assert!(img[0x2000..].iter().all(|&b| b == 0));
        assert!(load_image(&m, 0x2_0000_0000).is_err());
    }

    // ---- scheduler and driver ----

    fn snap(ok: bool) -> ProbeSnapshot {
        if ok {
            ProbeSnapshot {
                game_data_man_ok: true,
                hero_type: Some(1),
                per_hero: vec![ProbeHero {
                    hero_type: 1,
                    cur_vessel_id: Some(1),
                    cur_preset_idx: None,
                    universal_vessels: vec![],
                }],
                preset_count: Some(100),
                ..ProbeSnapshot::default()
            }
        } else {
            ProbeSnapshot {
                notes: vec!["GameDataMan: pointer at 0x1 is null".into()],
                ..ProbeSnapshot::default()
            }
        }
    }

    #[test]
    fn scheduler_probes_once_after_connect_and_rate_limits_requests() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut s = Scheduler::new();
        assert!(!s.tick(at(0), false, true), "not connected: no probe");
        assert!(s.tick(at(10), true, false), "auto probe on connect");
        let o = s.finished(at(10), &snap(true));
        assert!(o.send && o.log);
        assert!(
            !s.tick(at(500), true, false),
            "complete: no more auto probes"
        );
        // A request inside the 1 s window waits for it, then runs once.
        assert!(!s.tick(at(600), true, true));
        assert!(!s.tick(at(900), true, false));
        assert!(s.tick(at(1010), true, false));
        let o = s.finished(at(1010), &snap(true));
        assert!(o.send, "requests are always answered");
        assert!(!o.log, "unchanged state is not logged again");
        assert!(!s.tick(at(1100), true, false));
        // Reconnect: probes again.
        assert!(!s.tick(at(2000), false, false));
        assert!(s.tick(at(3000), true, false));
    }

    #[test]
    fn scheduler_retries_with_backoff_and_reports_changes_only() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut s = Scheduler::new();
        let mut runs = Vec::new();
        let mut sends = 0;
        let mut logs = 0;
        for sec in 0..40 {
            if s.tick(at(sec), true, false) {
                runs.push(sec);
                let incomplete = sec < 25;
                let o = s.finished(at(sec), &snap(!incomplete));
                sends += o.send as u32;
                logs += o.log as u32;
            }
        }
        // Backoff 1, 2, 4, then capped at 5 s; once complete it keeps
        // watching every 5 s.
        assert_eq!(runs, [0, 1, 3, 7, 12, 17, 22, 27, 32, 37]);
        assert_eq!(sends, 2, "one incomplete state, one complete state");
        assert_eq!(logs, 2);
    }

    #[test]
    fn scheduler_sends_when_the_content_changes_not_only_the_counts() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut s = Scheduler::new();
        let mut unloaded = snap(true);
        unloaded.character_loaded = Some(false);
        let mut loaded = snap(true);
        loaded.character_loaded = Some(true);
        let mut renamed = loaded.clone();
        renamed.presets = vec![ProbePreset {
            index: 0,
            hero_id: 1,
            name: "a".into(),
            vessel_id: 1,
            relics: [0; 6],
        }];
        let mut other = renamed.clone();
        other.presets[0].relics[0] = 7; // same counts, different handle
        let mut seen = Vec::new();
        for (sec, snapshot) in [
            (0, &unloaded),
            (5, &unloaded),
            (10, &loaded),
            (15, &loaded),
            (20, &renamed),
            (25, &other),
            (30, &other),
        ] {
            assert!(s.tick(at(sec), true, false), "watching at {sec}");
            let o = s.finished(at(sec), snapshot);
            seen.push((sec, o.send, o.log));
        }
        assert_eq!(
            seen,
            [
                (0, true, true),
                (5, false, false),
                (10, true, true),
                (15, false, false),
                (20, true, true),
                (25, true, false),
                (30, false, false),
            ]
        );
    }

    #[test]
    fn character_loaded_heuristic() {
        let base = |hero, cur, idx| ProbeSnapshot {
            game_data_man_ok: true,
            hero_type: Some(1),
            preset_count: Some(100),
            per_hero: vec![ProbeHero {
                hero_type: hero,
                cur_vessel_id: Some(cur),
                cur_preset_idx: idx,
                universal_vessels: vec![],
            }],
            ..ProbeSnapshot::default()
        };
        // Fresh defaults: unloaded.
        assert_eq!(character_loaded(&base(3, 3000, None)), Some(false));
        // Each kind of evidence on its own.
        assert_eq!(character_loaded(&base(3, 3001, None)), Some(true));
        assert_eq!(character_loaded(&base(3, 3000, Some(0))), Some(true));
        let mut s = base(3, 3000, None);
        s.hero_vessels = vec![ProbeVessel {
            vessel_id: 3000,
            relics: [0, 0, 5, 0, 0, 0],
        }];
        assert_eq!(character_loaded(&s), Some(true));
        let mut s = base(3, 3000, None);
        s.per_hero[0].universal_vessels = vec![ProbeVessel {
            vessel_id: 19000,
            relics: [1, 0, 0, 0, 0, 0],
        }];
        assert_eq!(character_loaded(&s), Some(true));
        let mut s = base(3, 3000, None);
        s.presets = vec![ProbePreset {
            index: 0,
            hero_id: 3,
            name: String::new(),
            vessel_id: 3000,
            relics: [0; 6],
        }];
        assert_eq!(character_loaded(&s), Some(true));
        // All-zero vessels are not evidence.
        let mut s = base(3, 3000, None);
        s.hero_vessels = vec![ProbeVessel {
            vessel_id: 3000,
            relics: [0; 6],
        }];
        assert_eq!(character_loaded(&s), Some(false));
        // Unreachable structures: no claim.
        assert_eq!(character_loaded(&ProbeSnapshot::default()), None);
        let mut s = base(3, 3001, None);
        s.preset_count = None;
        assert_eq!(character_loaded(&s), None);
    }

    #[test]
    fn probe_reports_loaded_state() {
        let (mut m, slot, container) = world();
        let s = probe(&m, slot);
        assert_eq!(s.character_loaded, Some(true));
        // Fresh game: no valid preset, default vessels, no handles.
        m.write(container + 0x30, &[0u8; 80]);
        m.write(container + 0x30 + 7 * 80, &[0u8; 80]);
        let mut b = [0u8; 8];
        m.read(container + 0x20, &mut b);
        let head = u64::from_le_bytes(b);
        m.read(head + HEAD_ROOT, &mut b);
        // Rebuild trees with defaults only.
        let hv = m.tree(vec![vessel_node(1000, [0; 6])]);
        let v4 = m.tree(vec![vessel_node(19000, [0; 6])]);
        let heroes = m.tree(vec![hero_node(4, -1, 4000, v4)]);
        m.put_u64(container + CONT_HERO_VESSELS, hv);
        m.put_u64(container + 0x20, heroes);
        let s = probe(&m, slot);
        assert_eq!(s.presets.len(), 0);
        assert_eq!(s.character_loaded, Some(false));
    }

    struct FakeTransport {
        connected: Cell<bool>,
        request: Cell<Requests>,
        sent: RefCell<Vec<ProbeSnapshot>>,
        relics: RefCell<Vec<Vec<ModMessage>>>,
        screens: RefCell<Vec<Vec<ModMessage>>>,
    }

    impl FakeTransport {
        fn new() -> Self {
            FakeTransport {
                connected: Cell::new(true),
                request: Cell::new(Requests::default()),
                sent: RefCell::new(Vec::new()),
                relics: RefCell::new(Vec::new()),
                screens: RefCell::new(Vec::new()),
            }
        }
    }

    impl Transport for &FakeTransport {
        fn connected(&self) -> bool {
            self.connected.get()
        }
        fn take_requests(&self) -> Requests {
            self.request.take()
        }
        fn send(&self, snapshot: ProbeSnapshot) {
            self.sent.borrow_mut().push(snapshot);
        }
        fn send_messages(&self, messages: Vec<ModMessage>) {
            // Screen scans are kept apart from relic chunks.
            if messages.iter().any(|m| {
                matches!(
                    m,
                    ModMessage::ScreenScan { .. } | ModMessage::ObjectsCapture { .. }
                )
            }) {
                self.screens.borrow_mut().push(messages);
            } else {
                self.relics.borrow_mut().push(messages);
            }
        }
    }

    impl crate::screen::AddressSpace for Mem {
        fn region_at(&self, _addr: u64) -> Option<crate::screen::RegionInfo> {
            None
        }
    }

    #[test]
    fn driver_answers_a_screen_request_with_a_snapshot_and_no_screen_state() {
        let (m, slot, _) = world();
        let t = FakeTransport::new();
        let mut d = Driver::with_slot(m, &t, slot, 0, 0, |_| {});
        let t0 = Instant::now();
        d.tick(t0);
        assert!(t.screens.borrow().is_empty(), "never automatic");
        t.request.set(Requests {
            screen: Some((42, true)),
            ..Requests::default()
        });
        d.tick(t0 + Duration::from_secs(1));
        let sent = t.screens.borrow();
        assert_eq!(sent.len(), 1);
        // A count never decides: only the snapshot goes out, no Screen state,
        // with the hero byte of the probe chain.
        assert_eq!(sent[0].len(), 1);
        let ModMessage::ScreenScan {
            request_id,
            snapshot,
        } = &sent[0][0]
        else {
            panic!("no snapshot")
        };
        assert_eq!(*request_id, 42);
        assert_eq!(snapshot.hero_byte, Some(4));
        assert_eq!(snapshot.relic_list_open, None);
        assert!(snapshot.scan.complete);
        assert_eq!(snapshot.classes.len(), 14);
    }

    #[test]
    fn driver_answers_a_stack_request_with_thread_notes() {
        let (m, slot, _) = world();
        let t = FakeTransport::new();
        let mut d = Driver::with_slot(m, &t, slot, GBASE, 0, |_| {});
        let t0 = Instant::now();
        d.tick(t0);
        t.request.set(Requests {
            stack: Some(11),
            ..Requests::default()
        });
        d.tick(t0 + Duration::from_secs(1));
        let mut asm = nr_proto::ObjectsAssembler::default();
        let (id, snap) = t.screens.borrow()[0]
            .iter()
            .find_map(|m| asm.push(m))
            .unwrap();
        assert_eq!(id, 11);
        assert!(snap.objects.is_empty());
        assert!(
            snap.notes[0].starts_with("stack scan: 0 threads"),
            "{:?}",
            snap.notes
        );
        assert_eq!(snap.hero_byte, Some(4));
    }

    #[test]
    fn driver_captures_the_objects_of_the_last_scan_and_scans_first_when_none() {
        let (mut m, slot, _) = world();
        let obj = m.alloc(0x14000);
        m.put_u64(obj, GBASE + 0x2c4_b078); // AntiqueEquipDialog vtable
        m.put_u32(obj + 0x40, 9);
        let t = FakeTransport::new();
        let mut d = Driver::with_slot(m, &t, slot, GBASE, 0, |_| {});
        let t0 = Instant::now();
        d.tick(t0);
        // No earlier scan and nothing scannable: scans first, captures nothing.
        t.request.set(Requests {
            objects: Some((1, 0)),
            ..Requests::default()
        });
        d.tick(t0 + Duration::from_secs(1));
        let mut asm = nr_proto::ObjectsAssembler::default();
        let first = t.screens.borrow()[0]
            .iter()
            .find_map(|m| asm.push(m))
            .unwrap();
        assert_eq!(first.0, 1);
        assert!(first.1.objects.is_empty());
        assert!(first.1.notes[0].contains("scanned first"));
        assert_eq!(first.1.hero_byte, Some(4));
        // With a remembered object: the vtable is re-checked and bytes read.
        d.last_objects = vec![(0, obj), (0, obj + 8)];
        t.request.set(Requests {
            objects: Some((2, 0x80)),
            ..Requests::default()
        });
        d.tick(t0 + Duration::from_secs(2));
        let mut asm = nr_proto::ObjectsAssembler::default();
        let (id, snap) = t.screens.borrow()[1]
            .iter()
            .find_map(|m| asm.push(m))
            .unwrap();
        assert_eq!(id, 2);
        assert_eq!(snap.objects.len(), 1);
        assert_eq!(snap.objects[0].address, obj);
        assert_eq!(snap.objects[0].bytes.len(), 0x80);
        assert_eq!(&snap.objects[0].bytes[0x40..0x44], &9u32.to_le_bytes());
        assert!(snap.notes.iter().any(|n| n.contains("stale")));
    }

    const GBASE: u64 = 0x7ff7_0000_0000;

    /// Adds a `CSGaitemImp` with the given relics to `m`; returns its global slot.
    fn add_gaitem(m: &mut Mem, handles: &[u32]) -> u64 {
        let slot = m.alloc(8);
        let imp = m.alloc(8 + 0x1400 * 8);
        m.put_u64(slot, imp);
        m.put_u64(imp, GBASE + crate::gaitem::GAITEM_IMP_VTABLE_RVA);
        for (i, h) in handles.iter().enumerate() {
            let obj = m.alloc(0xF8);
            m.put_u64(obj, GBASE + crate::gaitem::ATQ_GAITEM_VTABLE_RVA);
            m.put_u32(obj + 8, *h);
            m.put_u32(obj + 0xC, 0x8000_0001);
            m.put_u64(imp + 8 + i as u64 * 8, obj);
        }
        slot
    }

    #[test]
    fn driver_sends_after_connect_and_on_request() {
        let (m, slot, _) = world();
        let t = FakeTransport::new();
        let mut d = Driver::with_slot(m, &t, slot, 0, 0, |_| {});
        let t0 = Instant::now();
        d.tick(t0);
        assert_eq!(t.sent.borrow().len(), 1);
        assert!(is_complete(&t.sent.borrow()[0]));
        d.tick(t0 + Duration::from_secs(5));
        assert_eq!(t.sent.borrow().len(), 1, "nothing new");
        t.request.set(Requests {
            probe: true,
            relics: false,
            screen: None,
            objects: None,
            stack: None,
            ops: Vec::new(),
            received: Vec::new(),
        });
        d.tick(t0 + Duration::from_secs(6));
        assert_eq!(t.sent.borrow().len(), 2);
    }

    #[test]
    fn driver_scans_relics_after_load_and_on_request_only() {
        let (mut m, slot, _) = world();
        let g = add_gaitem(&mut m, &[0xC000_0001, 0xC000_0002, 0xC000_0003]);
        let t = FakeTransport::new();
        let mut d = Driver::with_slot(m, &t, slot, GBASE, g, |_| {});
        let t0 = Instant::now();
        // The world() character is loaded: the first tick probes, then scans.
        d.tick(t0);
        assert_eq!(t.relics.borrow().len(), 1, "automatic scan after the load");
        let mut asm = nr_proto::RelicsAssembler::default();
        let got = t.relics.borrow()[0]
            .iter()
            .find_map(|c| asm.push(c))
            .unwrap();
        assert_eq!(got.relics.len(), 3);
        // No further automatic scan; a request triggers one, rate limited.
        d.tick(t0 + Duration::from_secs(10));
        assert_eq!(t.relics.borrow().len(), 1);
        t.request.set(Requests {
            probe: false,
            relics: true,
            screen: None,
            objects: None,
            stack: None,
            ops: Vec::new(),
            received: Vec::new(),
        });
        d.tick(t0 + Duration::from_millis(10_200));
        assert_eq!(t.relics.borrow().len(), 2);
        t.request.set(Requests {
            probe: false,
            relics: true,
            screen: None,
            objects: None,
            stack: None,
            ops: Vec::new(),
            received: Vec::new(),
        });
        d.tick(t0 + Duration::from_millis(10_400));
        assert_eq!(t.relics.borrow().len(), 2, "within one second of the last");
        d.tick(t0 + Duration::from_millis(11_300));
        assert_eq!(t.relics.borrow().len(), 3, "the pending request ran");
        // Disconnecting drops the pending state; reconnecting scans again.
        t.connected.set(false);
        d.tick(t0 + Duration::from_secs(20));
        t.connected.set(true);
        d.tick(t0 + Duration::from_secs(21));
        assert_eq!(t.relics.borrow().len(), 4);
    }

    #[test]
    fn driver_answers_apply_and_undo_requests_and_never_writes_without_a_writer() {
        let (m, slot, _) = world();
        let t = FakeTransport::new();
        let mut d = Driver::with_slot(m, &t, slot, 0, 0, |_| {});
        let req = crate::apply::ApplyRequest {
            request_id: 11,
            hero_type: 3,
            vessel_id: 3000,
            relics: [0; 6],
            dry_run: false,
            confirmed: false,
            replace: false,
        };
        t.request.set(Requests {
            ops: vec![ApplyOp::Apply(req), ApplyOp::Undo(12, false)],
            ..Requests::default()
        });
        d.tick(Instant::now());
        let sent: Vec<ModMessage> = t
            .relics
            .borrow()
            .iter()
            .flatten()
            .filter(|m| !matches!(m, ModMessage::Relics { .. }))
            .cloned()
            .collect();
        assert!(
            matches!(
                &sent[0],
                ModMessage::ApplyResult { request_id: 11, ok: false, dry_run: false, error: Some(e), .. }
                    if e.starts_with("confirmation_required")
            ),
            "{sent:?}"
        );
        assert!(
            matches!(
                &sent[1],
                ModMessage::UndoResult { request_id: 12, ok: false, error: Some(e), .. } if e.contains("nothing to undo")
            ),
            "{sent:?}"
        );
        // Offline: requests are dropped, not answered.
        t.connected.set(false);
        t.request.set(Requests {
            ops: vec![ApplyOp::Undo(13, false)],
            ..Requests::default()
        });
        d.tick(Instant::now());
        let answers = |t: &FakeTransport| {
            t.relics
                .borrow()
                .iter()
                .flatten()
                .filter(|m| !matches!(m, ModMessage::Relics { .. }))
                .count()
        };
        assert_eq!(answers(&t), 2);
    }

    #[test]
    fn driver_skips_relics_while_game_data_man_is_unresolved() {
        let t = FakeTransport::new();
        t.request.set(Requests {
            probe: false,
            relics: true,
            screen: None,
            objects: None,
            stack: None,
            ops: Vec::new(),
            received: Vec::new(),
        });
        let mut d = Driver::new(Mem::new(), &t, 0x1_4000_0000, |_| {});
        d.tick(Instant::now());
        assert!(t.relics.borrow().is_empty());
    }

    #[test]
    fn driver_reports_unresolved_game_data_man() {
        let m = Mem::new();
        let t = FakeTransport::new();
        let mut d = Driver::new(m, &t, 0x1_4000_0000, |_| {});
        d.tick(Instant::now());
        let sent = t.sent.borrow();
        assert_eq!(sent.len(), 1);
        assert!(!sent[0].game_data_man_ok);
        assert!(sent[0].notes[0].contains("not resolved"));
    }

    /// Reader over the real game exe laid out as the loader maps it.
    struct MappedExe {
        base: u64,
        image: Vec<u8>,
    }

    impl MemoryReader for MappedExe {
        fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
            let Some(off) = addr.checked_sub(self.base) else {
                return false;
            };
            match self.image.get(off as usize..off as usize + buf.len()) {
                Some(src) => {
                    buf.copy_from_slice(src);
                    true
                }
                None => false,
            }
        }
    }

    /// Needs the real game: `NR_GAME_DIR=... cargo test -p nr-mod -- --ignored real_exe`.
    #[test]
    #[ignore = "needs NR_GAME_DIR with the game executable"]
    fn real_exe_resolves_game_data_man_in_memory_layout() {
        let dir = std::env::var("NR_GAME_DIR").expect("NR_GAME_DIR");
        let file = std::fs::read(std::path::Path::new(&dir).join("nightreign.exe")).unwrap();
        let disk = Image::from_file(&file).unwrap();
        let mut image = vec![0u8; disk.size_of_image() as usize];
        image[..0x1000].copy_from_slice(&file[..0x1000]);
        for (i, s) in disk.sections().iter().enumerate() {
            let bytes = disk.section_bytes(i);
            image[s.rva as usize..s.rva as usize + bytes.len()].copy_from_slice(bytes);
        }
        let base = 0x7ff6_1234_0000u64;
        let reader = MappedExe { base, image };
        assert_eq!(resolve_game_data_man(&reader, base), Ok(base + 0x3c0_78d0));
    }

    #[test]
    fn fit_for_wire_trims_only_when_needed() {
        let s = snap(true);
        assert_eq!(fit_for_wire(s.clone()), s);
        let mut big = snap(true);
        big.per_hero = (1..=32)
            .map(|h| ProbeHero {
                hero_type: h,
                cur_vessel_id: Some(u32::MAX),
                cur_preset_idx: Some(99),
                universal_vessels: (0..MAX_PROBE_UNIVERSAL as u32)
                    .map(|v| ProbeVessel {
                        vessel_id: u32::MAX - v,
                        relics: [u32::MAX; 6],
                    })
                    .collect(),
            })
            .collect();
        big.hero_vessels = (0..MAX_PROBE_VESSELS as u32)
            .map(|v| ProbeVessel {
                vessel_id: u32::MAX - v,
                relics: [u32::MAX; 6],
            })
            .collect();
        assert!(
            nr_proto::encode(&ModMessage::Probe {
                snapshot: big.clone()
            })
            .is_err()
        );
        let fitted = fit_for_wire(big);
        assert!(
            nr_proto::encode(&ModMessage::Probe {
                snapshot: fitted.clone()
            })
            .is_ok()
        );
        assert!(fitted.notes.iter().any(|n| n.contains("trimmed")));
        assert_eq!(fitted.per_hero.len(), 32, "heroes are kept");
    }

    static LOG: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    fn capture(l: &str) {
        LOG.lock().unwrap().push(l.to_owned());
    }

    #[test]
    fn driver_logs_requests_state_changes_and_status_once() {
        let (m, slot, _) = world();
        let t = FakeTransport::new();
        let mut d = Driver::with_slot(m, &t, slot, 0, 0, capture);
        let t0 = Instant::now();
        d.tick(t0);
        d.tick(t0 + Duration::from_secs(2));
        t.request.set(Requests {
            probe: true,
            received: vec![Received {
                kind: "probe",
                id: None,
                age: Duration::from_millis(42),
            }],
            ..Requests::default()
        });
        d.tick(t0 + Duration::from_secs(3));
        d.tick(t0 + STATUS_INTERVAL + Duration::from_secs(3));
        let log = LOG.lock().unwrap().clone();
        let states: Vec<&String> = log.iter().filter(|l| l.starts_with("state:")).collect();
        assert_eq!(states.len(), 1, "{log:?}");
        assert_eq!(states[0], "state: loaded=true hero=4 connected=true");
        assert!(log.contains(&"request: probe id=- received (queue age 42 ms)".to_owned()));
        assert!(
            log.iter()
                .any(|l| l.starts_with("request: probe id=- answered ok=true in "))
        );
        let status: Vec<&String> = log.iter().filter(|l| l.starts_with("status:")).collect();
        assert_eq!(status.len(), 1, "{log:?}");
        assert!(status[0].contains("requests handled 1, last request probe"));
        assert!(status[0].ends_with("undo available false"));
    }

    #[test]
    fn received_line_and_tick_overrun_shapes() {
        let r = Received {
            kind: "apply",
            id: Some(7),
            age: Duration::from_millis(1500),
        };
        assert_eq!(r.line(), "request: apply id=7 received (queue age 1500 ms)");
        let ms = Duration::from_millis;
        assert_eq!(tick_overrun_line(ms(1999), ms(1), ms(1), ms(1)), None);
        assert_eq!(
            tick_overrun_line(ms(2500), ms(100), ms(2000), ms(50)).unwrap(),
            "tick: took 2500 ms (probe 100, relics 2000, ops 50, other 350)"
        );
    }

    #[test]
    fn status_line_waits_for_the_interval_and_resets_on_disconnect() {
        let t0 = Instant::now();
        let mut st = Stats::default();
        assert!(st.status_line(t0, true, false).is_none());
        assert!(
            st.status_line(t0 + Duration::from_secs(299), true, false)
                .is_none()
        );
        st.handled = 3;
        st.last = Some(("relics", t0 + Duration::from_secs(100)));
        let line = st
            .status_line(t0 + Duration::from_secs(300), true, true)
            .unwrap();
        assert_eq!(
            line,
            "status: connected for 300 s, requests handled 3, last request relics 200 s ago, undo available true"
        );
        assert!(
            st.status_line(t0 + Duration::from_secs(400), true, true)
                .is_none()
        );
        assert!(
            st.status_line(t0 + Duration::from_secs(500), false, true)
                .is_none()
        );
        assert!(st.connected_since.is_none());
    }

    #[test]
    fn relic_scan_reports_timings_and_read_count() {
        let m = Mem::new();
        let (snap, timings, _) = crate::gaitem::scan_located(&m, 0, 0x1000);
        assert!(!snap.notes.is_empty());
        assert_eq!(timings.reads, 1, "only the global was tried");
        assert_eq!(timings.objects, Duration::ZERO);
    }

    fn region(base: u64, end: u64, ok: bool) -> Region {
        Region { base, end, ok }
    }

    #[test]
    fn the_region_cache_asks_once_per_region_and_refuses_unreadable_ones() {
        let mut c = RegionCache::default();
        let mut asked = Vec::new();
        let mut q = |at: u64| {
            asked.push(at);
            Some(match at {
                0x1000..0x9000 => region(0x1000, 0x9000, true),
                0x9000..0xA000 => region(0x9000, 0xA000, false),
                _ => return None,
            })
        };
        assert!(c.check(0x2000, 0x2010, &mut q));
        assert!(c.check(0x3000, 0x8FFF, &mut q));
        assert!(c.check(0x1000, 0x9000, &mut q));
        // A read crossing into a guard/uncommitted region is refused, and so
        // is every later one touching it, without a new query.
        assert!(!c.check(0x8FF0, 0x9010, &mut q));
        assert!(!c.check(0x9100, 0x9108, &mut q));
        // An address the query cannot describe is refused and not cached.
        assert!(!c.check(0xB000, 0xB008, &mut q));
        assert!(!c.check(0xB000, 0xB008, &mut q));
        assert_eq!(asked, [0x2000, 0x9000, 0xB000, 0xB000]);
        assert_eq!(c.len(), 2);
    }

    #[test]
    fn the_region_cache_never_trusts_more_than_the_query_reported() {
        let mut c = RegionCache::default();
        // The query returns a region that does not contain the address.
        assert!(!c.check(0x5000, 0x5008, |_| Some(region(0x6000, 0x7000, true))));
        assert!(c.is_empty());
        // Only the reported span is covered; the next page asks again.
        let mut asked = 0;
        let mut q = |at: u64| {
            asked += 1;
            Some(region(at & !0xFFF, (at & !0xFFF) + 0x1000, true))
        };
        assert!(c.check(0x5000, 0x5FF8, &mut q));
        assert!(c.check(0x5FF8, 0x6008, &mut q));
        assert_eq!(asked, 2, "the second page needed its own query");
    }

    #[test]
    fn the_region_cache_is_bounded_and_forgets_on_demand() {
        let mut c = RegionCache::default();
        let page = |at: u64| Some(region(at, at + 0x1000, true));
        for i in 0..(REGION_CACHE_LEN as u64 + 10) {
            assert!(c.check(i * 0x1000 + 0x1_0000, i * 0x1000 + 0x1_0008, page));
        }
        assert_eq!(c.len(), REGION_CACHE_LEN);
        let asked = Cell::new(0);
        let mut q = |at: u64| {
            asked.set(asked.get() + 1);
            page(at & !0xFFF)
        };
        // The newest is cached; forgetting it makes the next read ask again.
        let last = (REGION_CACHE_LEN as u64 + 9) * 0x1000 + 0x1_0000;
        assert!(c.check(last, last + 8, &mut q));
        assert_eq!(asked.get(), 0);
        c.forget(last, last + 8);
        assert!(c.check(last, last + 8, &mut q));
        assert_eq!(asked.get(), 1);
        c.clear();
        assert!(c.is_empty());
    }

    #[test]
    fn reader_stats_subtract_and_print_the_log_shape() {
        let a = ReaderStats {
            vq_calls: 10,
            vq_nanos: 5_000_000,
            rpm_calls: 30,
            rpm_nanos: 2_500_000,
        };
        let b = ReaderStats {
            vq_calls: 4,
            vq_nanos: 1_000_000,
            rpm_calls: 10,
            rpm_nanos: 500_000,
        };
        assert_eq!(
            a.since(b).describe(),
            "vq 6 calls 4.0 ms, rpm 20 calls 2.0 ms"
        );
        assert_eq!(b.since(a), ReaderStats::default(), "never negative");
    }
}
