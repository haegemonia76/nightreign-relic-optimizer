//! In-memory apply of a build (issue #29, ADR 0007 and 0008): dry run first,
//! real writes only behind every gate.
//!
//! # Mechanism (decided from the disassembly of build 1.03.3.0)
//!
//! The game's own "equip preset" sequence (call site near RVA `0xb4c4c9`) uses
//! three setters on the preset container. Their complete effect:
//!
//! * `VesselRelicsSet` (`0x1dfdc0`, `container, vessel id, handles*, hero`):
//!   looks the vessel record up with `0x1e0400` (a read-only lookup: a param
//!   table query to pick the tree, then two red-black tree searches) and, when
//!   found, copies 24 bytes (six handles) to `record+4`. Two plain stores
//!   (`movups`, `movsd`). No flag, counter, lock, event or call after the copy.
//! * `CurrentVesselSet` (`0x1dfe00`, `container, hero, vessel id`): finds the
//!   hero node and stores one dword at `node+0x2C`. (With vessel id `-1` it
//!   first calls `0xe6cee0` to fetch a default; this module always passes an
//!   explicit id, so that call never happens.)
//! * `CurrentPresetSet` (`0x1dfe60`): one byte store at `node+0x29`; not used
//!   here (presets are left alone).
//!
//! They write only plain data fields: no dirty flag, no lock, no queued event,
//! no UI or singleton state. So the apply replicates exactly those stores as
//! validated direct writes (six handle dwords, one current-vessel dword) and
//! makes **no call into game code**. The lookup is replicated by
//! [`crate::probe::locate_vessel`].
//!
//! What the game's own sequence does *besides* the setters is not replicated:
//! afterwards it reads a per-hero value (`0x1e55c0`) and, if the hero is the
//! selected one, refreshes the player's data (`0x202aa0` writes
//! `PlayerGameData+0xE8` and calls `0x20d090`). That refresh is where the
//! equipped relics' effects reach the character, so effects may only update
//! once the game re-evaluates (opening the Relic Rites screen, loading an area).
//! UNVERIFIED; see `docs/mod-apply.md`.
//!
//! # Safety
//!
//! * Dry run is the default. A real write needs, all together: `dry_run=false`
//!   and `confirmed=true` in the request (the user's one-time acknowledgement
//!   in the app, ADR 0014; an absent field means not confirmed), the guard and
//!   the build gate passed, a loaded character, and every validation.
//! * The only writable things are the [`Field`] kinds: a vessel record's six
//!   handle dwords and a hero node's current-vessel dword, each 4 bytes at a
//!   fixed offset from a node address. [`MemoryWriter`] accepts nothing else.
//! * Old values are snapshotted before the first write; a failed store rolls
//!   the earlier ones back; [`Applier::undo`] restores the snapshot.
//! * No hook, no vtable patch, no page protection change, no thread
//!   suspension. Writes run on the probe thread, not a game thread: see the
//!   docs for the race this accepts.

use std::collections::HashSet;

use nr_proto::{ApplyPlan, PlanStep};

use crate::gaitem;
use crate::probe::{MemoryReader, VesselTarget, locate_vessel, probe, read_vessel_state};

/// The refusal of a real apply or undo that the app did not confirm.
pub const CONFIRMATION_REQUIRED: &str = "confirmation_required: confirm once in the app that the mod may edit the running game before applying";

/// How the changes are made, for the plan.
pub const MECHANISM: &str = "direct field writes identical to the stores of RVA 0x1dfdc0 (vessel relics) and 0x1dfe00 (current vessel); no game code is called";

// ---------------------------------------------------------------------------
// The only writes there are
// ---------------------------------------------------------------------------

/// One writable field. Built only by [`Field::vessel_relic`] and
/// [`Field::current_vessel`]; a [`MemoryWriter`] accepts nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    addr: u64,
    kind: FieldKind,
}

/// The kinds of writable field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    /// One of the six relic handle dwords of a vessel record.
    VesselRelic,
    /// A hero's current vessel id dword.
    CurrentVessel,
}

impl Field {
    /// Relic handle `slot` (0-5) of the vessel whose node is at `node`.
    pub fn vessel_relic(node: u64, slot: usize) -> Option<Field> {
        let t = VesselTarget {
            hero_node: 0,
            vessel_node: node,
            universal: false,
        };
        Some(Field {
            addr: t.handle_addr(slot)?,
            kind: FieldKind::VesselRelic,
        })
    }

    /// The current vessel of the hero whose node is at `hero_node`.
    pub fn current_vessel(hero_node: u64) -> Field {
        let t = VesselTarget {
            hero_node,
            vessel_node: 0,
            universal: false,
        };
        Field {
            addr: t.current_vessel_addr(),
            kind: FieldKind::CurrentVessel,
        }
    }

    /// The address written (always 4 bytes).
    pub fn address(&self) -> u64 {
        self.addr
    }

    /// What kind of field it is.
    pub fn kind(&self) -> FieldKind {
        self.kind
    }
}

/// Writes one 32-bit field. The implementation must check the address before
/// writing and make the store a single aligned 4-byte store.
pub trait MemoryWriter {
    /// Stores `value` into `field`.
    fn write_u32(&self, field: Field, value: u32) -> Result<(), String>;
}

impl MemoryWriter for Box<dyn MemoryWriter> {
    fn write_u32(&self, field: Field, value: u32) -> Result<(), String> {
        (**self).write_u32(field, value)
    }
}

/// A writer that refuses everything (used where writing is not wired).
#[derive(Debug, Default, Clone, Copy)]
pub struct RefuseWriter;

impl MemoryWriter for RefuseWriter {
    fn write_u32(&self, _field: Field, _value: u32) -> Result<(), String> {
        Err("this build has no memory writer".into())
    }
}

/// Validated in-process writes: the address must be 4-aligned, in committed
/// `PAGE_READWRITE` memory that is not a guard page (checked with
/// `VirtualQuery` right before the store); the store is one atomic 4-byte
/// release store. Page protection is never changed.
#[cfg(windows)]
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessWriter;

#[cfg(windows)]
impl MemoryWriter for ProcessWriter {
    fn write_u32(&self, field: Field, value: u32) -> Result<(), String> {
        use std::ffi::c_void;
        use std::mem::{size_of, zeroed};
        use std::sync::atomic::{AtomicU32, Ordering};
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_READWRITE, VirtualQuery,
        };
        let addr = field.addr;
        if !addr.is_multiple_of(4) || !crate::probe::plausible_pointer(addr & !7) {
            return Err(format!("{addr:#x} is not a valid 4-byte aligned address"));
        }
        // SAFETY: plain-old-data out parameter of the size passed.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { zeroed() };
        let got = unsafe {
            VirtualQuery(
                addr as usize as *const c_void,
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        let end = (info.BaseAddress as usize as u64).saturating_add(info.RegionSize as u64);
        if got == 0
            || info.State != MEM_COMMIT
            || info.Protect != PAGE_READWRITE
            || info.Protect & PAGE_GUARD != 0
            || addr + 4 > end
        {
            return Err(format!(
                "{addr:#x} is not in committed read/write memory (protect {:#x})",
                info.Protect
            ));
        }
        // SAFETY: the address is 4-aligned and was just verified committed,
        // read/write and large enough; the target is a plain u32 field.
        unsafe { AtomicU32::from_ptr(addr as usize as *mut u32) }.store(value, Ordering::Release);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Requests, outcomes, the engine
// ---------------------------------------------------------------------------

/// An apply request, as received from the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplyRequest {
    /// Id the app gave the request, echoed in the answer and the log.
    pub request_id: u64,
    /// Hero the build is for (1-10).
    pub hero_type: u8,
    /// Vessel id.
    pub vessel_id: u32,
    /// Game handles for the six slots (`0` empty).
    pub relics: [u32; 6],
    /// Plan only, write nothing.
    pub dry_run: bool,
    /// The app confirmed that the mod may write (needed for a real apply).
    pub confirmed: bool,
    /// Replace a pending undo snapshot.
    pub replace: bool,
}

/// What an apply or undo came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Success (of the dry run, apply or undo).
    pub ok: bool,
    /// Why not.
    pub error: Option<String>,
    /// The request was a dry run.
    pub dry_run: bool,
    /// What was or would be written.
    pub plan: Option<ApplyPlan>,
    /// An undo snapshot is pending.
    pub undo_available: bool,
}

/// What the engine needs from its surroundings.
pub struct ApplyEnv<'a, R, W> {
    /// Safe memory reads.
    pub reader: &'a R,
    /// The only writes there are.
    pub writer: &'a W,
    /// Module base.
    pub base: u64,
    /// Address of the `GameDataMan` global.
    pub gdm_slot: u64,
    /// Address of the `CSGaitemImp` global.
    pub gaitem_slot: u64,
    /// The EAC guard passed at start (always true where this runs).
    pub guard_ok: bool,
    /// The build gate passed at start (always true where this runs).
    pub build_ok: bool,
    /// Objects of the most recent relic scan, if any: only used to locate
    /// the relics (see [`gaitem::Inventory::verify`]).
    pub inventory: Option<gaitem::Inventory<'a>>,
    /// Log sink (`nr-mod.log`).
    pub log: &'a dyn Fn(&str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UndoSnapshot {
    target: VesselTarget,
    hero: u8,
    vessel_id: u32,
    old_relics: [u32; 6],
    old_current: u32,
    new_relics: [u32; 6],
    new_current: u32,
}

/// Holds the pending undo snapshot across requests.
#[derive(Debug, Default)]
pub struct Applier {
    undo: Option<UndoSnapshot>,
}

fn refuse(error: impl Into<String>, dry_run: bool, undo: bool) -> Outcome {
    Outcome {
        ok: false,
        error: Some(error.into()),
        dry_run,
        plan: None,
        undo_available: undo,
    }
}

fn hex(v: u32) -> String {
    if v == 0 {
        "0 (empty)".to_owned()
    } else {
        format!("{v:#010x}")
    }
}

fn build_plan(
    hero: u8,
    vessel_id: u32,
    target: &VesselTarget,
    old: ([u32; 6], u32),
    new: ([u32; 6], u32),
    what: &str,
) -> ApplyPlan {
    let mut steps = Vec::new();
    for slot in 0..6 {
        steps.push(PlanStep {
            kind: "write".into(),
            description: format!(
                "{what}: vessel {vessel_id} relic slot {} {} -> {} (the store of RVA 0x1dfdc0)",
                slot + 1,
                hex(old.0[slot]),
                hex(new.0[slot])
            ),
            address: target.handle_addr(slot).unwrap_or(0),
            size: 4,
            old: Some(u64::from(old.0[slot])),
            new: u64::from(new.0[slot]),
        });
    }
    steps.push(PlanStep {
        kind: "write".into(),
        description: format!(
            "{what}: hero {hero} current vessel {} -> {} (the store of RVA 0x1dfe00)",
            old.1, new.1
        ),
        address: target.current_vessel_addr(),
        size: 4,
        old: Some(u64::from(old.1)),
        new: u64::from(new.1),
    });
    ApplyPlan {
        hero_type: hero,
        vessel_id,
        old_relics: old.0,
        new_relics: new.0,
        old_current_vessel: Some(old.1),
        new_current_vessel: new.1,
        mechanism: MECHANISM.to_owned(),
        steps,
    }
}

impl Applier {
    /// A new applier with nothing to undo.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether an undo snapshot is pending.
    pub fn undo_available(&self) -> bool {
        self.undo.is_some()
    }

    /// The gate and confirmation check shared by real apply and undo.
    fn check_write_gates<R, W>(
        &self,
        env: &ApplyEnv<'_, R, W>,
        confirmed: bool,
    ) -> Result<(), String> {
        if !env.guard_ok {
            return Err("the Easy Anti-Cheat guard did not pass: writes are refused".into());
        }
        if !env.build_ok {
            return Err("the game build gate did not pass: writes are refused".into());
        }
        if !confirmed {
            return Err(CONFIRMATION_REQUIRED.into());
        }
        Ok(())
    }

    /// Validates and plans `req`; writes it unless it is a dry run. Every
    /// outcome is logged. Never panics on bad input.
    pub fn apply<R: MemoryReader, W: MemoryWriter>(
        &mut self,
        env: &ApplyEnv<'_, R, W>,
        req: &ApplyRequest,
    ) -> Outcome {
        let out = self.apply_inner(env, req);
        (env.log)(&format!(
            "apply: id={} hero {} vessel {} relics {:x?} dry_run={} replace={} confirmed={}: {}",
            req.request_id,
            req.hero_type,
            req.vessel_id,
            req.relics,
            req.dry_run,
            req.replace,
            req.confirmed,
            match (&out.ok, &out.error) {
                (true, _) if req.dry_run => "dry run ok (nothing written)".to_owned(),
                (true, _) => "applied".to_owned(),
                (false, e) => format!("refused/failed: {}", e.clone().unwrap_or_default()),
            }
        ));
        out
    }

    fn apply_inner<R: MemoryReader, W: MemoryWriter>(
        &mut self,
        env: &ApplyEnv<'_, R, W>,
        req: &ApplyRequest,
    ) -> Outcome {
        let pending = self.undo.is_some();
        let dry = req.dry_run;
        // 1. The request itself.
        if !(1..=10).contains(&req.hero_type) {
            return refuse(format!("hero {} is not 1-10", req.hero_type), dry, pending);
        }
        let mut seen = HashSet::new();
        for &h in req.relics.iter().filter(|&&h| h != 0) {
            if !seen.insert(h) {
                return refuse(
                    format!("relic handle {h:#010x} is listed twice"),
                    dry,
                    pending,
                );
            }
        }
        // 2. The write gates (only for a real apply).
        if !dry && let Err(e) = self.check_write_gates(env, req.confirmed) {
            return refuse(e, dry, pending);
        }
        // 3. A loaded character.
        let snap = probe(env.reader, env.gdm_slot);
        if !snap.game_data_man_ok {
            return refuse(
                format!(
                    "the game's data is not readable yet ({})",
                    snap.notes.join("; ")
                ),
                dry,
                pending,
            );
        }
        if snap.character_loaded != Some(true) {
            return refuse(
                "the game has no loaded character (load it and stand in the Hold), so nothing is applied",
                dry,
                pending,
            );
        }
        // 4. Hero and vessel in the game's memory.
        if !snap.per_hero.iter().any(|h| h.hero_type == req.hero_type) {
            return refuse(
                format!("hero {} is not in the game's hero tree", req.hero_type),
                dry,
                pending,
            );
        }
        let target = match locate_vessel(env.reader, env.gdm_slot, req.hero_type, req.vessel_id) {
            Ok(t) => t,
            Err(e) => return refuse(e, dry, pending),
        };
        // 5. Every handle in the live inventory. The objects of a recent scan
        // are enough to locate them when each is re-read and still matches;
        // otherwise the whole inventory is scanned again.
        let wanted: Vec<u32> = req.relics.iter().copied().filter(|&h| h != 0).collect();
        let reused = env
            .inventory
            .map(|inv| (inv, inv.verify(env.reader, env.base, &wanted)));
        match reused {
            Some((inv, Ok(()))) => (env.log)(&format!(
                "apply: relics located from the scan of generation {} ({} ms old), {} verified",
                inv.generation,
                inv.age.as_millis(),
                wanted.len()
            )),
            other => {
                if let Some((_, Err(why))) = other {
                    (env.log)(&format!("apply: scanning the inventory again: {why}"));
                }
                let inv = gaitem::scan(env.reader, env.base, env.gaitem_slot);
                if inv.relics.is_empty() {
                    return refuse(
                        format!(
                            "the relic inventory could not be read ({}); nothing is applied",
                            inv.notes.join("; ")
                        ),
                        dry,
                        pending,
                    );
                }
                let known: HashSet<u32> = inv.relics.iter().map(|r| r.handle).collect();
                let missing: Vec<String> = wanted
                    .iter()
                    .filter(|h| !known.contains(h))
                    .map(|h| format!("{h:#010x}"))
                    .collect();
                if !missing.is_empty() {
                    return refuse(
                        format!(
                            "relic handle(s) {} are not in the game's inventory (refresh the probe and translate again)",
                            missing.join(", ")
                        ),
                        dry,
                        pending,
                    );
                }
            }
        }
        // 6. The current state, read before anything else.
        let Some(old) = read_vessel_state(env.reader, &target) else {
            return refuse("the vessel's current values are not readable", dry, pending);
        };
        // 7. Pending undo.
        if !dry && pending && !req.replace {
            return refuse(
                "an earlier apply can still be undone: undo it first, or send the request with replace",
                dry,
                pending,
            );
        }
        let new = (req.relics, req.vessel_id);
        let plan = build_plan(req.hero_type, req.vessel_id, &target, old, new, "plan");
        if dry {
            for s in &plan.steps {
                (env.log)(&format!("  plan: {}", s.description));
            }
            return Outcome {
                ok: true,
                error: None,
                dry_run: true,
                plan: Some(plan),
                undo_available: pending,
            };
        }
        // 8. Write, verify, roll back on failure.
        match write_state(env, &target, old, new) {
            Ok(()) => {
                self.undo = Some(UndoSnapshot {
                    target,
                    hero: req.hero_type,
                    vessel_id: req.vessel_id,
                    old_relics: old.0,
                    old_current: old.1,
                    new_relics: new.0,
                    new_current: new.1,
                });
                (env.log)("apply: done; undo snapshot kept");
                Outcome {
                    ok: true,
                    error: None,
                    dry_run: false,
                    plan: Some(build_plan(
                        req.hero_type,
                        req.vessel_id,
                        &target,
                        old,
                        new,
                        "applied",
                    )),
                    undo_available: true,
                }
            }
            Err(e) => Outcome {
                ok: false,
                error: Some(e),
                dry_run: false,
                plan: Some(plan),
                undo_available: pending,
            },
        }
    }

    /// Restores what the last real apply changed.
    pub fn undo<R: MemoryReader, W: MemoryWriter>(
        &mut self,
        env: &ApplyEnv<'_, R, W>,
        confirmed: bool,
    ) -> Outcome {
        let out = self.undo_inner(env, confirmed);
        (env.log)(&format!(
            "undo: {}",
            if out.ok {
                "restored".to_owned()
            } else {
                format!("refused/failed: {}", out.error.clone().unwrap_or_default())
            }
        ));
        out
    }

    fn undo_inner<R: MemoryReader, W: MemoryWriter>(
        &mut self,
        env: &ApplyEnv<'_, R, W>,
        confirmed: bool,
    ) -> Outcome {
        let Some(snap) = self.undo.clone() else {
            return refuse("there is nothing to undo", false, false);
        };
        if let Err(e) = self.check_write_gates(env, confirmed) {
            return refuse(e, false, true);
        }
        let located = locate_vessel(env.reader, env.gdm_slot, snap.hero, snap.vessel_id);
        if located != Ok(snap.target) {
            return refuse(
                "the game's structures moved since the apply: undo refused (nothing written)",
                false,
                true,
            );
        }
        let Some(current) = read_vessel_state(env.reader, &snap.target) else {
            return refuse("the vessel's current values are not readable", false, true);
        };
        if current != (snap.new_relics, snap.new_current) {
            return refuse(
                "the game changed this vessel since the apply: undo refused so it does not overwrite newer changes (apply again with replace, or leave it)",
                false,
                true,
            );
        }
        let old = (snap.old_relics, snap.old_current);
        let plan = build_plan(
            snap.hero,
            snap.vessel_id,
            &snap.target,
            current,
            old,
            "undo",
        );
        match write_state(env, &snap.target, current, old) {
            Ok(()) => {
                self.undo = None;
                Outcome {
                    ok: true,
                    error: None,
                    dry_run: false,
                    plan: Some(plan),
                    undo_available: false,
                }
            }
            Err(e) => Outcome {
                ok: false,
                error: Some(e),
                dry_run: false,
                plan: Some(plan),
                undo_available: true,
            },
        }
    }
}

/// Writes `new` over `old` at `target`: six handles then the current vessel,
/// reading each back; on any failure the fields already written are restored.
fn write_state<R: MemoryReader, W: MemoryWriter>(
    env: &ApplyEnv<'_, R, W>,
    target: &VesselTarget,
    old: ([u32; 6], u32),
    new: ([u32; 6], u32),
) -> Result<(), String> {
    let mut done: Vec<(Field, u32)> = Vec::new();
    let mut steps: Vec<(Field, u32, u32)> = Vec::new();
    for slot in 0..6 {
        let f = Field::vessel_relic(target.vessel_node, slot).ok_or("bad slot")?;
        steps.push((f, old.0[slot], new.0[slot]));
    }
    steps.push((Field::current_vessel(target.hero_node), old.1, new.1));
    for (field, before, after) in steps {
        let result = env.writer.write_u32(field, after).and_then(|()| {
            let mut b = [0u8; 4];
            if env.reader.read(field.address(), &mut b) && u32::from_le_bytes(b) == after {
                Ok(())
            } else {
                Err(format!(
                    "read back of {:#x} did not show the new value",
                    field.address()
                ))
            }
        });
        match result {
            Ok(()) => {
                (env.log)(&format!(
                    "  write {:#x}: {before:#010x} -> {after:#010x}",
                    field.address()
                ));
                done.push((field, before));
            }
            Err(e) => {
                (env.log)(&format!(
                    "  write {:#x} failed: {e}; rolling back",
                    field.address()
                ));
                let mut rollback_failed = false;
                for (f, v) in done.iter().rev() {
                    if env.writer.write_u32(*f, *v).is_err() {
                        rollback_failed = true;
                    }
                }
                return Err(format!(
                    "{e}; earlier writes were {}",
                    if rollback_failed {
                        "NOT all restored (see nr-mod.log)"
                    } else {
                        "rolled back"
                    }
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::{
        CONT_HERO_TREE, CONT_HERO_VESSELS, GDM_PLAYER_DATA, HEAD_ROOT, HERO_KEY, HERO_NODE_LEN,
        HERO_PRESET_IDX, HERO_VESSEL, HERO_VESSEL_HEAD, NODE_ISNIL, PGD_HERO, PGD_PRESETS,
        VESSEL_KEY, VESSEL_NODE_LEN, VESSEL_REC,
    };
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    const BASE: u64 = 0x7ff7_0000_0000;

    /// Synthetic address space that is both readable and writable; every write
    /// goes through `MemoryWriter` and is recorded.
    struct Space {
        regions: RefCell<BTreeMap<u64, Vec<u8>>>,
        next: RefCell<u64>,
        writes: RefCell<Vec<(u64, u32)>>,
        fail_write_at: RefCell<Option<usize>>,
        /// Writes that report success but store nothing (for the read-back check).
        lie: RefCell<bool>,
        /// Reads of the size of the whole item table (one per inventory scan).
        table_reads: RefCell<u32>,
    }

    impl MemoryReader for Space {
        fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
            if buf.len() == gaitem::TABLE_SLOTS * 8 {
                *self.table_reads.borrow_mut() += 1;
            }
            let regions = self.regions.borrow();
            let Some((&start, data)) = regions.range(..=addr).next_back() else {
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

    impl MemoryWriter for Space {
        fn write_u32(&self, field: Field, value: u32) -> Result<(), String> {
            let n = self.writes.borrow().len();
            if *self.fail_write_at.borrow() == Some(n) {
                self.fail_write_at.borrow_mut().take();
                return Err("injected write failure".into());
            }
            self.writes.borrow_mut().push((field.address(), value));
            if *self.lie.borrow() {
                return Ok(());
            }
            let mut regions = self.regions.borrow_mut();
            let (&start, data) = regions
                .range_mut(..=field.address())
                .next_back()
                .ok_or("unmapped")?;
            let off = (field.address() - start) as usize;
            data.get_mut(off..off + 4)
                .ok_or("out of range")?
                .copy_from_slice(&value.to_le_bytes());
            Ok(())
        }
    }

    impl Space {
        fn new() -> Self {
            Space {
                regions: RefCell::new(BTreeMap::new()),
                next: RefCell::new(0x1000_0000),
                writes: RefCell::new(Vec::new()),
                fail_write_at: RefCell::new(None),
                lie: RefCell::new(false),
                table_reads: RefCell::new(0),
            }
        }
        fn alloc(&self, len: usize) -> u64 {
            let mut n = self.next.borrow_mut();
            let a = *n;
            *n += (len as u64 + 0x1F) & !0xF;
            self.regions.borrow_mut().insert(a, vec![0; len]);
            a
        }
        fn put(&self, addr: u64, data: &[u8]) {
            let mut r = self.regions.borrow_mut();
            let (&s, d) = r.range_mut(..=addr).next_back().unwrap();
            let o = (addr - s) as usize;
            d[o..o + data.len()].copy_from_slice(data);
        }
        fn put64(&self, a: u64, v: u64) {
            self.put(a, &v.to_le_bytes());
        }
        fn put32(&self, a: u64, v: u32) {
            self.put(a, &v.to_le_bytes());
        }
        fn get32(&self, a: u64) -> u32 {
            let mut b = [0u8; 4];
            assert!(self.read(a, &mut b));
            u32::from_le_bytes(b)
        }
        fn tree(&self, nodes: Vec<Vec<u8>>) -> (u64, Vec<u64>) {
            let head = self.alloc(0x40);
            self.put(head + NODE_ISNIL as u64, &[1]);
            let addrs: Vec<u64> = nodes
                .iter()
                .map(|n| {
                    let a = self.alloc(n.len());
                    self.put(a, n);
                    a
                })
                .collect();
            fn link(s: &Space, addrs: &[u64], head: u64, parent: u64) -> u64 {
                if addrs.is_empty() {
                    return head;
                }
                let mid = addrs.len() / 2;
                let node = addrs[mid];
                let l = link(s, &addrs[..mid], head, node);
                let r = link(s, &addrs[mid + 1..], head, node);
                s.put64(node, l);
                s.put64(node + 8, parent);
                s.put64(node + 0x10, r);
                node
            }
            let root = link(self, &addrs, head, head);
            self.put64(head + HEAD_ROOT, root);
            (head, addrs)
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

    fn hero_node(hero: u8, cur: u32, vessel_head: u64) -> Vec<u8> {
        let mut n = vec![0u8; HERO_NODE_LEN];
        n[HERO_KEY] = hero;
        n[HERO_PRESET_IDX] = 0xFF;
        n[HERO_VESSEL..HERO_VESSEL + 4].copy_from_slice(&cur.to_le_bytes());
        n[HERO_VESSEL_HEAD..HERO_VESSEL_HEAD + 8].copy_from_slice(&vessel_head.to_le_bytes());
        n
    }

    const R1: u32 = 0xC080_0001;
    const R2: u32 = 0xC080_0002;
    const R3: u32 = 0xC080_0003;
    const R4: u32 = 0xC080_0004;

    struct World {
        s: Space,
        gdm_slot: u64,
        gaitem_slot: u64,
        hero4_node: u64,
        vessel4000: u64,
        vessel3000: u64,
        universal4: u64,
        hero3_node: u64,
    }

    /// Heroes 3 and 4 with vessels 3000, 4000, 4001 and universal 19000, a
    /// loaded character (R1 equipped in vessel 4001) and a relic inventory of
    /// R1-R4.
    fn world(loaded: bool, inventory: &[u32]) -> World {
        let s = Space::new();
        let slot = s.alloc(8);
        let gdm = s.alloc(0x20);
        let pgd = s.alloc(0x800);
        let cont = s.alloc(0x2000);
        s.put64(slot, gdm);
        s.put64(gdm + GDM_PLAYER_DATA, pgd);
        s.put(pgd + PGD_HERO, &[4]);
        s.put64(pgd + PGD_PRESETS, cont);
        s.put32(cont + 0x1F78, 100);
        let (hv, hv_nodes) = s.tree(vec![
            vessel_node(3000, [0; 6]),
            vessel_node(4000, [0; 6]),
            vessel_node(4001, [if loaded { R1 } else { 0 }, 0, 0, 0, 0, 0]),
        ]);
        let (uni4, uni_nodes) = s.tree(vec![vessel_node(19000, [0; 6])]);
        let (uni3, _) = s.tree(vec![vessel_node(19000, [0; 6])]);
        let cur4 = if loaded { 4001 } else { 4000 };
        let (heroes, hero_nodes) = s.tree(vec![hero_node(3, 3000, uni3), hero_node(4, cur4, uni4)]);
        s.put64(cont + CONT_HERO_VESSELS, hv);
        s.put64(cont + CONT_HERO_TREE, heroes);
        if loaded {
            // A valid preset marks the character as loaded.
            let mut p = [0u8; 80];
            p[0] = 1;
            p[1] = 4;
            s.put(cont + 0x30, &p);
        }
        // Relic inventory.
        let gslot = s.alloc(8);
        let imp = s.alloc(8 + 0x1400 * 8);
        s.put64(gslot, imp);
        s.put64(imp, BASE + gaitem::GAITEM_IMP_VTABLE_RVA);
        for (i, h) in inventory.iter().enumerate() {
            let obj = s.alloc(0xF8);
            s.put64(obj, BASE + gaitem::ATQ_GAITEM_VTABLE_RVA);
            s.put32(obj + 8, *h);
            s.put64(imp + 8 + i as u64 * 8, obj);
        }
        World {
            gdm_slot: slot,
            gaitem_slot: gslot,
            hero4_node: hero_nodes[1],
            hero3_node: hero_nodes[0],
            vessel4000: hv_nodes[1],
            vessel3000: hv_nodes[0],
            universal4: uni_nodes[0],
            s,
        }
    }

    struct Fx {
        w: World,
        log: RefCell<Vec<String>>,
    }

    impl Fx {
        fn new(loaded: bool, inventory: &[u32]) -> Fx {
            Fx {
                w: world(loaded, inventory),
                log: RefCell::new(Vec::new()),
            }
        }
        fn env<'a>(&'a self, logf: &'a dyn Fn(&str)) -> ApplyEnv<'a, Space, Space> {
            ApplyEnv {
                reader: &self.w.s,
                writer: &self.w.s,
                base: BASE,
                gdm_slot: self.w.gdm_slot,
                gaitem_slot: self.w.gaitem_slot,
                guard_ok: true,
                build_ok: true,
                inventory: None,
                log: logf,
            }
        }
    }

    /// A request the app confirmed.
    fn req(hero: u8, vessel: u32, relics: [u32; 6], dry: bool) -> ApplyRequest {
        ApplyRequest {
            request_id: 1,
            hero_type: hero,
            vessel_id: vessel,
            relics,
            dry_run: dry,
            confirmed: true,
            replace: false,
        }
    }

    /// Runs `f` with an env whose log goes to the fixture.
    fn run<T>(fx: &Fx, f: impl FnOnce(&ApplyEnv<'_, Space, Space>) -> T) -> T {
        let logf = |l: &str| fx.log.borrow_mut().push(l.to_owned());
        f(&fx.env(&logf))
    }

    #[test]
    fn dry_run_plans_exactly_the_stores_and_writes_nothing() {
        let fx = Fx::new(true, &[R1, R2, R3, R4]);
        let r = req(4, 4000, [R2, R3, 0, R4, 0, 0], true);
        let out = Applier::new().apply(&fx.env(&|_| {}), &r);
        assert!(out.ok && out.dry_run, "{out:?}");
        let plan = out.plan.unwrap();
        assert_eq!((plan.hero_type, plan.vessel_id), (4, 4000));
        assert_eq!(plan.old_relics, [0; 6]);
        assert_eq!(plan.new_relics, [R2, R3, 0, R4, 0, 0]);
        assert_eq!(
            (plan.old_current_vessel, plan.new_current_vessel),
            (Some(4001), 4000)
        );
        assert_eq!(plan.steps.len(), 7);
        assert!(plan.steps.iter().all(|s| s.kind == "write" && s.size == 4));
        // The six handle stores are at record+4.., the last is the hero's current vessel.
        let base = fx.w.vessel4000 + VESSEL_REC as u64 + 4;
        for (i, step) in plan.steps[..6].iter().enumerate() {
            assert_eq!(step.address, base + 4 * i as u64);
        }
        assert_eq!(plan.steps[6].address, fx.w.hero4_node + 0x2C);
        assert_eq!(plan.steps[6].old, Some(4001));
        assert!(fx.w.s.writes.borrow().is_empty(), "a dry run never writes");
        assert!(!out.undo_available);
    }

    #[test]
    fn dry_run_also_works_for_universal_vessels_and_reports_old_values() {
        let fx = Fx::new(true, &[R1]);
        let out = Applier::new().apply(&fx.env(&|_| {}), &req(4, 19000, [R1, 0, 0, 0, 0, 0], true));
        assert!(out.ok, "{out:?}");
        assert_eq!(
            out.plan.unwrap().steps[0].address,
            fx.w.universal4 + VESSEL_REC as u64 + 4
        );
        // Existing relics are shown as the old values.
        let out = Applier::new().apply(&fx.env(&|_| {}), &req(4, 4001, [0; 6], true));
        assert_eq!(out.plan.unwrap().old_relics, [R1, 0, 0, 0, 0, 0]);
    }

    fn refusal(fx: &Fx, r: ApplyRequest) -> String {
        let out = run(fx, |env| Applier::new().apply(env, &r));
        assert!(!out.ok, "{out:?}");
        assert!(
            fx.w.s.writes.borrow().is_empty(),
            "a refusal writes nothing"
        );
        out.error.unwrap()
    }

    #[test]
    fn the_refusal_matrix() {
        let good = [R2, 0, 0, 0, 0, 0];
        // Request: hero range, duplicates (checked before anything is read).
        let fx = Fx::new(true, &[R1, R2]);
        assert!(refusal(&fx, req(0, 4000, good, true)).contains("not 1-10"));
        assert!(refusal(&fx, req(11, 4000, good, true)).contains("not 1-10"));
        assert!(refusal(&fx, req(4, 4000, [R1, R2, R1, 0, 0, 0], true)).contains("listed twice"));
        // Hero not in the game's tree; vessel of another hero; unknown vessel.
        assert!(
            refusal(&fx, req(5, 5000, good, true))
                .contains("hero 5 is not in the game's hero tree")
        );
        assert!(refusal(&fx, req(4, 3000, good, true)).contains("belongs to another hero"));
        assert!(refusal(&fx, req(4, 4999, good, true)).contains("not one of hero 4's vessels"));
        // A handle that is not in the inventory.
        let e = refusal(&fx, req(4, 4000, [R2, 0xC080_0999, 0, 0, 0, 0], true));
        assert!(
            e.contains("0xc0800999") && e.contains("not in the game's inventory"),
            "{e}"
        );
        // No character loaded.
        let fx2 = Fx::new(false, &[R1, R2]);
        assert!(refusal(&fx2, req(4, 4000, good, true)).contains("no loaded character"));
        // Empty inventory: not readable.
        let fx3 = Fx::new(true, &[]);
        assert!(refusal(&fx3, req(4, 4000, good, true)).contains("inventory could not be read"));
    }

    #[test]
    fn real_apply_needs_every_gate() {
        let good = [R2, 0, 0, 0, 0, 0];
        let r = req(4, 4000, good, false);
        // Not confirmed (also what a request without the field decodes to).
        let fx = Fx::new(true, &[R1, R2]);
        let e = refusal(
            &fx,
            ApplyRequest {
                confirmed: false,
                ..r
            },
        );
        assert!(e.starts_with("confirmation_required"), "{e}");
        // Guard or build gate not passed.
        for (g, b, word) in [(false, true, "guard"), (true, false, "build gate")] {
            let out = Applier::new().apply(
                &ApplyEnv {
                    guard_ok: g,
                    build_ok: b,
                    ..fx.env(&|_| {})
                },
                &r,
            );
            assert!(out.error.unwrap().contains(word), "{word}");
        }
        assert!(fx.w.s.writes.borrow().is_empty());
        // A dry run does not need the confirmation.
        let dry = ApplyRequest {
            confirmed: false,
            ..req(4, 4000, good, true)
        };
        assert!(run(&fx, |env| Applier::new().apply(env, &dry)).ok);
        assert!(fx.w.s.writes.borrow().is_empty());
    }

    #[test]
    fn real_apply_is_accepted_with_confirmation() {
        let fx = Fx::new(true, &[R1, R2]);
        let out = run(&fx, |env| {
            Applier::new().apply(env, &req(4, 4000, [R2, 0, 0, 0, 0, 0], false))
        });
        assert!(out.ok && !out.dry_run && out.undo_available, "{out:?}");
        assert_eq!(fx.w.s.writes.borrow().len(), 7);
    }

    #[test]
    fn undo_needs_the_confirmation_too() {
        let fx = Fx::new(true, &[R1, R2]);
        let mut a = Applier::new();
        assert!(
            run(&fx, |e| a
                .apply(e, &req(4, 4000, [R2, 0, 0, 0, 0, 0], false)))
            .ok
        );
        let writes = fx.w.s.writes.borrow().len();
        let out = run(&fx, |e| a.undo(e, false));
        assert!(
            !out.ok && out.error.unwrap().starts_with("confirmation_required"),
            "the snapshot is kept"
        );
        assert!(a.undo_available());
        assert_eq!(fx.w.s.writes.borrow().len(), writes, "nothing was written");
        assert!(run(&fx, |e| a.undo(e, true)).ok);
    }

    #[test]
    fn real_apply_writes_only_the_seven_fields_and_undo_restores_them() {
        let fx = Fx::new(true, &[R1, R2, R3, R4]);
        let before: Vec<u8> = {
            let r = fx.w.s.regions.borrow();
            r.values().flatten().copied().collect()
        };
        let mut a = Applier::new();
        let out = run(&fx, |env| {
            a.apply(env, &req(4, 4000, [R2, R3, 0, R4, 0, 0], false))
        });
        assert!(out.ok && !out.dry_run && out.undo_available, "{out:?}");
        // Seven writes: six handles then the current vessel; values as asked.
        let writes = fx.w.s.writes.borrow().clone();
        assert_eq!(writes.len(), 7);
        let base = fx.w.vessel4000 + VESSEL_REC as u64 + 4;
        let want: Vec<(u64, u32)> = [R2, R3, 0, R4, 0, 0]
            .iter()
            .enumerate()
            .map(|(i, v)| (base + 4 * i as u64, *v))
            .chain([(fx.w.hero4_node + 0x2C, 4000)])
            .collect();
        assert_eq!(writes, want);
        assert_eq!(fx.w.s.get32(fx.w.hero4_node + 0x2C), 4000);
        // Nothing else in the whole address space changed.
        let after: Vec<u8> = {
            let r = fx.w.s.regions.borrow();
            r.values().flatten().copied().collect()
        };
        let changed = before.iter().zip(&after).filter(|(x, y)| x != y).count();
        assert!(
            changed <= 7 * 4,
            "only the seven dwords differ ({changed} bytes)"
        );
        // The other hero, the other vessels and the preset are untouched.
        assert_eq!(fx.w.s.get32(fx.w.hero3_node + 0x2C), 3000);
        assert_eq!(fx.w.s.get32(fx.w.vessel3000 + VESSEL_REC as u64 + 4), 0);
        // A second apply is refused while the undo is pending; replace allows it.
        let again = run(&fx, |env| {
            a.apply(env, &req(4, 4000, [R1, 0, 0, 0, 0, 0], false))
        });
        assert!(
            !again.ok && again.error.as_ref().unwrap().contains("undone"),
            "{again:?}"
        );
        assert!(again.undo_available);
        // Undo restores every old value and clears the snapshot.
        let undo = run(&fx, |env| a.undo(env, true));
        assert!(undo.ok && !undo.undo_available, "{undo:?}");
        assert_eq!(fx.w.s.get32(fx.w.hero4_node + 0x2C), 4001);
        for i in 0..6 {
            assert_eq!(fx.w.s.get32(base + 4 * i), 0);
        }
        let plan = undo.plan.unwrap();
        assert_eq!(plan.new_relics, [0; 6]);
        assert_eq!(plan.old_relics, [R2, R3, 0, R4, 0, 0]);
        let nothing = run(&fx, |env| a.undo(env, true));
        assert!(!nothing.ok && nothing.error.unwrap().contains("nothing to undo"));
        // The log shows plan, old and new values.
        let log = fx.log.borrow().join("\n");
        assert!(log.contains("apply: id=1 hero 4 vessel 4000"));
        assert!(log.contains("write 0x") && log.contains("-> 0xc0800002"));
        assert!(log.contains("undo: restored"));
    }

    #[test]
    fn replace_takes_a_new_snapshot_and_undo_goes_back_one_step() {
        let fx = Fx::new(true, &[R1, R2, R3]);
        let mut a = Applier::new();
        assert!(
            run(&fx, |e| a
                .apply(e, &req(4, 4000, [R1, 0, 0, 0, 0, 0], false)))
            .ok
        );
        let second = ApplyRequest {
            replace: true,
            ..req(4, 4000, [R2, 0, 0, 0, 0, 0], false)
        };
        assert!(run(&fx, |e| a.apply(e, &second)).ok);
        assert!(run(&fx, |e| a.undo(e, true)).ok);
        // Back to the state before the second apply (R1), not before the first.
        let base = fx.w.vessel4000 + VESSEL_REC as u64 + 4;
        assert_eq!(fx.w.s.get32(base), R1);
    }

    #[test]
    fn undo_refuses_when_the_game_changed_the_vessel_since() {
        let fx = Fx::new(true, &[R1, R2]);
        let mut a = Applier::new();
        assert!(
            run(&fx, |e| a
                .apply(e, &req(4, 4000, [R2, 0, 0, 0, 0, 0], false)))
            .ok
        );
        // The player changes the vessel in game.
        fx.w.s.put32(fx.w.vessel4000 + VESSEL_REC as u64 + 4, R1);
        let out = run(&fx, |e| a.undo(e, true));
        assert!(!out.ok && out.error.unwrap().contains("changed this vessel"));
        assert!(out.undo_available, "the snapshot is kept");
    }

    #[test]
    fn a_failed_store_rolls_the_earlier_ones_back() {
        let fx = Fx::new(true, &[R1, R2, R3]);
        *fx.w.s.fail_write_at.borrow_mut() = Some(3);
        let mut a = Applier::new();
        let out = run(&fx, |e| {
            a.apply(e, &req(4, 4000, [R1, R2, R3, 0, 0, 0], false))
        });
        assert!(!out.ok);
        assert!(
            out.error.as_ref().unwrap().contains("rolled back"),
            "{out:?}"
        );
        assert!(!out.undo_available && !a.undo_available());
        // Slots 0-2 were written then restored; the current vessel never written.
        let base = fx.w.vessel4000 + VESSEL_REC as u64 + 4;
        for i in 0..6 {
            assert_eq!(fx.w.s.get32(base + 4 * i), 0);
        }
        assert_eq!(fx.w.s.get32(fx.w.hero4_node + 0x2C), 4001);
    }

    #[test]
    fn a_store_that_does_not_stick_is_detected_by_the_read_back() {
        let fx = Fx::new(true, &[R1, R2]);
        *fx.w.s.lie.borrow_mut() = true;
        let out = run(&fx, |e| {
            Applier::new().apply(e, &req(4, 4000, [R2, 0, 0, 0, 0, 0], false))
        });
        assert!(!out.ok);
        assert!(out.error.unwrap().contains("read back"));
    }

    #[test]
    fn the_writer_api_cannot_name_other_fields() {
        // Slots are limited to the six handle dwords; offsets are fixed.
        assert!(Field::vessel_relic(0x1000, 6).is_none());
        let f = Field::vessel_relic(0x1000, 5).unwrap();
        assert_eq!(
            (f.address(), f.kind()),
            (0x1000 + 0x20 + 4 + 20, FieldKind::VesselRelic)
        );
        let c = Field::current_vessel(0x2000);
        assert_eq!(
            (c.address(), c.kind()),
            (0x2000 + 0x2C, FieldKind::CurrentVessel)
        );
        assert!(RefuseWriter.write_u32(c, 1).is_err());
    }

    fn located(fx: &Fx) -> Vec<gaitem::Located> {
        gaitem::scan_located(&fx.w.s, BASE, fx.w.gaitem_slot).2
    }

    /// Applies `r` with the inventory of an earlier scan (`objects`, `age`) in
    /// the environment; returns the outcome and the table reads it cost.
    fn apply_reusing(
        fx: &Fx,
        inv: Option<(&[gaitem::Located], std::time::Duration)>,
        r: &ApplyRequest,
    ) -> (Outcome, u32) {
        let logf = |_: &str| {};
        let mut env = fx.env(&logf);
        env.inventory = inv.map(|(objects, age)| gaitem::Inventory {
            objects,
            age,
            generation: 7,
        });
        *fx.w.s.table_reads.borrow_mut() = 0;
        let out = Applier::new().apply(&env, r);
        let reads = *fx.w.s.table_reads.borrow();
        (out, reads)
    }

    const FRESH: std::time::Duration = std::time::Duration::from_secs(5);

    #[test]
    fn a_fresh_inventory_locates_the_relics_without_scanning_the_table() {
        let r = req(4, 4000, [R2, R3, 0, R4, 0, 0], true);
        let fx = Fx::new(true, &[R1, R2, R3, R4]);
        let objects = located(&fx);
        let (reused, reads) = apply_reusing(&fx, Some((&objects, FRESH)), &r);
        let (scanned, scan_reads) = apply_reusing(&fx, None, &r);
        assert_eq!((reads, scan_reads), (0, 1));
        assert!(reused.ok, "{reused:?}");
        assert_eq!(reused, scanned, "same outcome as the scanning path");
        // A real apply takes the same path and writes the same stores.
        let real = ApplyRequest {
            dry_run: false,
            ..r
        };
        let (out, reads) = apply_reusing(&fx, Some((&objects, FRESH)), &real);
        assert_eq!(reads, 0);
        assert!(out.ok && !out.dry_run, "{out:?}");
        assert_eq!(fx.w.s.writes.borrow().len(), 7);
    }

    #[test]
    fn a_stale_or_missing_inventory_means_a_full_scan() {
        let r = req(4, 4000, [R2, R3, 0, 0, 0, 0], true);
        let fx = Fx::new(true, &[R1, R2, R3, R4]);
        let objects = located(&fx);
        let (want, _) = apply_reusing(&fx, None, &r);
        let stale = gaitem::INVENTORY_MAX_AGE + std::time::Duration::from_secs(1);
        let (out, reads) = apply_reusing(&fx, Some((&objects, stale)), &r);
        assert_eq!((out, reads), (want.clone(), 1));
        // A relic the old scan did not know (it appeared since).
        let without_r3: Vec<_> = objects.iter().copied().filter(|l| l.handle != R3).collect();
        let (out, reads) = apply_reusing(&fx, Some((&without_r3, FRESH)), &r);
        assert_eq!((out, reads), (want.clone(), 1));
        // An empty earlier scan.
        let (out, reads) = apply_reusing(&fx, Some((&[], FRESH)), &r);
        assert_eq!((out, reads), (want, 1));
    }

    #[test]
    fn a_changed_object_means_a_full_scan_and_the_scan_decides() {
        let r = req(4, 4000, [R2, R3, 0, 0, 0, 0], true);
        let fx = Fx::new(true, &[R1, R2, R3, R4]);
        let (want, _) = apply_reusing(&fx, None, &r);
        // The remembered address of R2 now holds R3's object: handle mismatch.
        let mut objects = located(&fx);
        let r3_addr = objects.iter().find(|l| l.handle == R3).unwrap().addr;
        objects.iter_mut().find(|l| l.handle == R2).unwrap().addr = r3_addr;
        let (out, reads) = apply_reusing(&fx, Some((&objects, FRESH)), &r);
        assert_eq!((out, reads), (want.clone(), 1));
        // The object was freed and reused: vtable no longer a relic's.
        let objects = located(&fx);
        let r2_addr = objects.iter().find(|l| l.handle == R2).unwrap().addr;
        fx.w.s.put64(r2_addr, 0x1234_5670);
        let (out, reads) = apply_reusing(&fx, Some((&objects, FRESH)), &r);
        assert_eq!(reads, 1);
        assert!(
            !out.ok && out.error.unwrap().contains("not in the game's inventory"),
            "the full scan no longer finds R2"
        );
        // The handle in the object changed: also refused by the scan.
        let fx = Fx::new(true, &[R1, R2, R3, R4]);
        let objects = located(&fx);
        let r2_addr = objects.iter().find(|l| l.handle == R2).unwrap().addr;
        fx.w.s.put32(r2_addr + 8, 0xC080_0999);
        let (out, reads) = apply_reusing(&fx, Some((&objects, FRESH)), &r);
        assert_eq!(reads, 1);
        assert!(!out.ok, "{out:?}");
    }
}
