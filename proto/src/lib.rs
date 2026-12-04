//! Wire protocol between the in-game mod and the local app (ADR 0007, slice "local link").
//!
//! Transport: TCP on `127.0.0.1`. Framing: one JSON object per line (`\n`
//! terminated, optional `\r` tolerated), at most [`MAX_LINE_BYTES`] bytes per
//! line including the terminator. Every object has a `"type"` discriminator in
//! `snake_case`. Unknown fields are ignored (forward compatible); an unknown
//! `type` is reported as [`ProtoError::UnknownType`] so the receiver can answer
//! with [`AppMessage::Refuse`]. Oversize lines are dropped and reported without
//! buffering them.
//!
//! Handshake: the mod opens the connection and sends [`ModMessage::Hello`]
//! (carrying the protocol version and the per-run token from the link file);
//! the app answers [`AppMessage::Welcome`] or [`AppMessage::Refuse`] and closes.
//! After that either side may send any message of its direction.
//!
//! Link file: the app writes [`LINK_FILE_NAME`] next to the mod DLL
//! (`{"port": 1234, "token": "..."}`), see [`LinkFile`].

use std::collections::VecDeque;
use std::io::{self, Read};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Protocol version. Bumped on any incompatible change of the messages below.
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum size of one framed line in bytes, terminator included.
pub const MAX_LINE_BYTES: usize = 64 * 1024;

/// File name of the link file the app writes next to the mod DLL.
pub const LINK_FILE_NAME: &str = "nr-link.json";

/// Maximum size accepted when reading a link file.
pub const MAX_LINK_FILE_BYTES: u64 = 4 * 1024;

/// Errors of this crate.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProtoError {
    /// A line exceeded [`MAX_LINE_BYTES`].
    #[error("line exceeds {MAX_LINE_BYTES} bytes")]
    Oversize,
    /// The line is not valid JSON, lacks a `type`, or does not match its type.
    #[error("invalid message: {0}")]
    Invalid(String),
    /// Well-formed JSON whose `type` is not a message of this direction.
    #[error("unknown message type {0:?}")]
    UnknownType(String),
    /// The link file is malformed.
    #[error("invalid link file: {0}")]
    BadLinkFile(String),
    /// The link file names an address other than `127.0.0.1`.
    #[error("link file address {0:?} is not 127.0.0.1")]
    NonLoopback(String),
}

/// Most presets a [`ProbeSnapshot`] carries (the game has 100 slots).
pub const MAX_PROBE_PRESETS: usize = 100;

/// Most hero vessels (ids x000-x006 of every hero) a [`ProbeSnapshot`] carries;
/// a save holds 70.
pub const MAX_PROBE_VESSELS: usize = 128;

/// Most universal vessels (19xxx) a [`ProbeHero`] carries; a save holds 4.
pub const MAX_PROBE_UNIVERSAL: usize = 16;

/// A vessel loadout read from game memory: id plus six relic handles
/// (three normal slots, then three deep slots; `0` is an empty slot).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeVessel {
    /// Vessel id.
    pub vessel_id: u32,
    /// Relic handles.
    pub relics: [u32; 6],
}

/// A preset slot read from game memory (only valid slots are listed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbePreset {
    /// Slot index, 0-99.
    pub index: u32,
    /// Hero type the preset belongs to.
    pub hero_id: u8,
    /// Preset name.
    pub name: String,
    /// Vessel id.
    pub vessel_id: u32,
    /// Relic handles.
    pub relics: [u32; 6],
}

/// One hero record of the in-memory hero tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeHero {
    /// Hero type (1-10).
    pub hero_type: u8,
    /// Current vessel id, `None` when unreadable.
    #[serde(default)]
    pub cur_vessel_id: Option<u32>,
    /// Index of the current preset, `None` when unset or unreadable.
    #[serde(default)]
    pub cur_preset_idx: Option<u8>,
    /// The universal vessels (19xxx) of this hero block (at most
    /// [`MAX_PROBE_UNIVERSAL`]).
    #[serde(default)]
    pub universal_vessels: Vec<ProbeVessel>,
}

/// Result of one read-only probe of the game's relic/preset memory (ADR 0007,
/// slice 5). Every value is optional/empty when it could not be read safely;
/// `notes` says why.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeSnapshot {
    /// `GameDataMan` was resolved and its player data pointer was readable.
    #[serde(default)]
    pub game_data_man_ok: bool,
    /// Current hero (`PlayerGameData+0xC7`), `None` when unreadable or
    /// implausible.
    #[serde(default)]
    pub hero_type: Option<u8>,
    /// Hero records, in tree order.
    #[serde(default)]
    pub per_hero: Vec<ProbeHero>,
    /// Hero vessels of all heroes (ids x000-x006), from the container's vessel
    /// tree (at most [`MAX_PROBE_VESSELS`]).
    #[serde(default)]
    pub hero_vessels: Vec<ProbeVessel>,
    /// Number of preset slots the container reports, `None` when unreadable.
    #[serde(default)]
    pub preset_count: Option<u32>,
    /// The valid presets (at most [`MAX_PROBE_PRESETS`]).
    #[serde(default)]
    pub presets: Vec<ProbePreset>,
    /// Whether the game holds a loaded character: `Some(true)` when any
    /// preset is valid, any relic handle is non-zero, any hero's current
    /// vessel differs from the fresh-game default (`hero * 1000`) or any hero
    /// has a current preset; `Some(false)` when memory was read but none of
    /// that holds (title screen, nothing loaded yet); `None` when the
    /// structures were not reachable.
    #[serde(default)]
    pub character_loaded: Option<bool>,
    /// Validation failures and other remarks (for example "pointer at X is
    /// not readable").
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Relics per [`ModMessage::Relics`] chunk (about 190 bytes each on the wire).
pub const RELICS_PER_CHUNK: usize = 200;

/// One relic instance read from the game's item table (`CS::CSAtqGaitemIns`).
/// Fields are raw memory values, in the order of the save's relic state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelicEntry {
    /// The game's own handle (`0xC0......`), as vessels and presets reference it.
    pub handle: u32,
    /// Raw item id field (`EquipParamAntique` row id plus flag bits).
    pub item_id: u32,
    /// The three effect ids (`0xFFFFFFFF` or `0` for an empty slot).
    pub effects: [u32; 3],
    /// The three curse ids (`0xFFFFFFFF` or `0` for an empty slot).
    pub curses: [u32; 3],
    /// Four more raw words kept for diagnosis (object `+0x10`, `+0x14`,
    /// `+0x24`, `+0x28`).
    pub aux: [u32; 4],
}

/// The game's relic inventory, assembled from [`ModMessage::Relics`] chunks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelicsSnapshot {
    /// Every relic found in the table.
    pub relics: Vec<RelicEntry>,
    /// Table slots examined.
    pub slots_scanned: u32,
    /// Table objects that are not relics (weapons, goods, ...).
    pub other_objects: u32,
    /// Validation failures and remarks.
    pub notes: Vec<String>,
}

impl RelicsSnapshot {
    /// Splits the snapshot into wire chunks of at most [`RELICS_PER_CHUNK`]
    /// relics, all tagged with `generation`. An empty snapshot is one chunk.
    pub fn to_chunks(&self, generation: u32) -> Vec<ModMessage> {
        let parts = self.relics.chunks(RELICS_PER_CHUNK).count().max(1) as u32;
        let mut it = self.relics.chunks(RELICS_PER_CHUNK);
        (0..parts)
            .map(|part| ModMessage::Relics {
                generation,
                part,
                parts,
                relics: it.next().map(<[RelicEntry]>::to_vec).unwrap_or_default(),
                slots_scanned: self.slots_scanned,
                other_objects: self.other_objects,
                notes: if part == 0 {
                    self.notes.clone()
                } else {
                    Vec::new()
                },
            })
            .collect()
    }
}

/// Reassembles [`ModMessage::Relics`] chunks. A chunk that does not continue
/// the current generation in order drops what was collected so far.
#[derive(Debug, Default)]
pub struct RelicsAssembler {
    generation: Option<u32>,
    next_part: u32,
    acc: RelicsSnapshot,
}

impl RelicsAssembler {
    /// Feeds one chunk; returns the complete snapshot with the last chunk.
    /// Any message other than `Relics` is ignored.
    pub fn push(&mut self, message: &ModMessage) -> Option<RelicsSnapshot> {
        let ModMessage::Relics {
            generation,
            part,
            parts,
            relics,
            slots_scanned,
            other_objects,
            notes,
        } = message
        else {
            return None;
        };
        if *part == 0 {
            *self = Self::default();
            self.generation = Some(*generation);
            self.acc.slots_scanned = *slots_scanned;
            self.acc.other_objects = *other_objects;
        } else if self.generation != Some(*generation) || self.next_part != *part {
            *self = Self::default();
            return None;
        }
        if *parts == 0 || *part >= *parts {
            *self = Self::default();
            return None;
        }
        self.acc.relics.extend_from_slice(relics);
        self.acc.notes.extend(notes.iter().cloned());
        self.next_part = part + 1;
        if self.next_part == *parts {
            let done = std::mem::take(&mut self.acc);
            *self = Self::default();
            return Some(done);
        }
        None
    }
}

/// One word read from a candidate dialog object, for diagnosis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenWord {
    /// Offset from the object start.
    pub offset: u32,
    /// The 32-bit value found there.
    pub value: u32,
}

/// Live instances of one dialog class found by a [`ScreenSnapshot`] scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenClass {
    /// RTTI class name, for example `AntiqueEquipDialog`.
    pub class: String,
    /// Number of heap objects whose first word is this class's vtable (hits
    /// inside a thread stack are not objects and are counted separately).
    pub count: u32,
    /// Addresses of the first few heap hits (hex strings; at most 8).
    #[serde(default)]
    pub addresses: Vec<String>,
    /// Hits inside a thread stack (stale copies of the pointer, not objects).
    #[serde(default)]
    pub stack_hits: u32,
    /// Addresses of the first few stack hits (hex strings; at most 8).
    #[serde(default)]
    pub stack_addresses: Vec<String>,
    /// Stable identity keys of those stack hits (`stack:<class>:t<thread>:+<offset
    /// from the stack base>`), the same order as `stack_addresses`.
    #[serde(default)]
    pub stack_keys: Vec<String>,
    /// With `dump`: hex of the first 0x40 bytes of the first instance.
    #[serde(default)]
    pub dump: Option<String>,
    /// With `dump`: raw words of the first instance at offsets the ADR names.
    #[serde(default)]
    pub words: Vec<ScreenWord>,
}

/// Cost and coverage of one scan.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenScanInfo {
    /// How the objects were found (`heap_scan`).
    pub method: String,
    /// Bytes of game memory read.
    pub bytes_scanned: u64,
    /// Memory regions scanned.
    pub regions_scanned: u32,
    /// Chunks that could not be read and were skipped.
    pub chunks_unreadable: u32,
    /// Wall time of the scan.
    pub duration_ms: u64,
    /// The whole address space was covered within the budget.
    pub complete: bool,
    /// Why the scan stopped early (`byte_budget`, `time_budget`).
    #[serde(default)]
    pub stopped_by: Option<String>,
}

/// Result of one read-only scan for the relic screen's dialog objects
/// (ADR 0007, slice 6, issue #28).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenSnapshot {
    /// Per dialog class, in a fixed order.
    #[serde(default)]
    pub classes: Vec<ScreenClass>,
    /// Cost and coverage.
    #[serde(default)]
    pub scan: ScreenScanInfo,
    /// The hero byte (`PlayerGameData+0xC7`) at scan time, for comparison.
    #[serde(default)]
    pub hero_byte: Option<u8>,
    /// The derived "relic list open", `None` when the evidence rule gives no
    /// answer. Published to the app as [`ModMessage::Screen`] only when set.
    #[serde(default)]
    pub relic_list_open: Option<bool>,
    /// The derived hero of the open list; always `None` until a field that
    /// proves it is verified.
    #[serde(default)]
    pub hero_type: Option<u8>,
    /// Remarks.
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Most bytes in one [`ObjectFragment`].
pub const FRAGMENT_BYTES: usize = 16 * 1024;

/// Bytes of one object read from game memory, as one wire fragment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectFragment {
    /// RTTI class name of the object.
    pub class: String,
    /// Object address.
    pub address: u64,
    /// Bytes the mod meant to read (the class's allocation size, or a cap).
    pub expected: u32,
    /// Offset of this fragment in the object.
    pub offset: u32,
    /// The bytes as lower-case hex.
    pub hex: String,
    /// Stable identity of a stack-resident object (see [`CapturedObject::key`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// One object of a capture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedObject {
    /// RTTI class name.
    pub class: String,
    /// Address.
    pub address: u64,
    /// Bytes the mod meant to read.
    pub expected: u32,
    /// The bytes that could be read (a prefix when the tail was unreadable).
    pub bytes: Vec<u8>,
    /// Stable identity of a stack-resident object, independent of its address:
    /// `stack:<class>:t<thread id>:+<offset from the stack base>` followed by
    /// `#obj` (the bytes from the hit on, up to the class size) or `#win` (a
    /// window around the hit). `None` for the pooled heap objects, which are
    /// identified by class and address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// The persistent dialog objects read at one moment, reassembled from
/// [`ModMessage::ObjectsCapture`] messages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectsSnapshot {
    /// The hero byte at capture time.
    pub hero_byte: Option<u8>,
    /// The objects.
    pub objects: Vec<CapturedObject>,
    /// Remarks (stale addresses, unreadable tails, caps).
    pub notes: Vec<String>,
}

/// Lower-case hex of `bytes`.
pub fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Decodes [`to_hex`] output; `None` on odd length or a non-hex character.
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    let t = text.as_bytes();
    if !t.len().is_multiple_of(2) {
        return None;
    }
    t.chunks_exact(2)
        .map(|p| {
            let hi = (p[0] as char).to_digit(16)?;
            let lo = (p[1] as char).to_digit(16)?;
            Some((hi * 16 + lo) as u8)
        })
        .collect()
}

impl ObjectsSnapshot {
    /// Splits the capture into one message per fragment of at most
    /// [`FRAGMENT_BYTES`]; an empty capture is one message without fragment.
    pub fn to_messages(&self, request_id: u64) -> Vec<ModMessage> {
        let mut fragments = Vec::new();
        for o in &self.objects {
            if o.bytes.is_empty() {
                fragments.push(ObjectFragment {
                    class: o.class.clone(),
                    address: o.address,
                    expected: o.expected,
                    offset: 0,
                    hex: String::new(),
                    key: o.key.clone(),
                });
            }
            for (i, piece) in o.bytes.chunks(FRAGMENT_BYTES).enumerate() {
                fragments.push(ObjectFragment {
                    class: o.class.clone(),
                    address: o.address,
                    expected: o.expected,
                    offset: (i * FRAGMENT_BYTES) as u32,
                    hex: to_hex(piece),
                    key: o.key.clone(),
                });
            }
        }
        let parts = fragments.len().max(1) as u32;
        let mut it = fragments.into_iter();
        (0..parts)
            .map(|part| ModMessage::ObjectsCapture {
                request_id,
                part,
                parts,
                fragment: it.next(),
                hero_byte: self.hero_byte,
                notes: if part == 0 {
                    self.notes.clone()
                } else {
                    Vec::new()
                },
            })
            .collect()
    }
}

/// Reassembles [`ModMessage::ObjectsCapture`] messages. Out-of-order or
/// foreign messages drop what was collected.
#[derive(Debug, Default)]
pub struct ObjectsAssembler {
    request_id: Option<u64>,
    next_part: u32,
    acc: ObjectsSnapshot,
}

impl ObjectsAssembler {
    /// Feeds one message; returns the request id and the complete capture with
    /// the last one. Other messages are ignored.
    pub fn push(&mut self, message: &ModMessage) -> Option<(u64, ObjectsSnapshot)> {
        let ModMessage::ObjectsCapture {
            request_id,
            part,
            parts,
            fragment,
            hero_byte,
            notes,
        } = message
        else {
            return None;
        };
        if *part == 0 {
            *self = Self::default();
            self.request_id = Some(*request_id);
            self.acc.hero_byte = *hero_byte;
        } else if self.request_id != Some(*request_id) || self.next_part != *part {
            *self = Self::default();
            return None;
        }
        if *parts == 0 || *part >= *parts {
            *self = Self::default();
            return None;
        }
        self.acc.notes.extend(notes.iter().cloned());
        if let Some(f) = fragment {
            let Some(bytes) = from_hex(&f.hex) else {
                *self = Self::default();
                return None;
            };
            let same =
                self.acc.objects.last().is_some_and(|o| {
                    o.class == f.class && o.address == f.address && o.key == f.key
                });
            if f.offset == 0 && !same || bytes.is_empty() && !same {
                self.acc.objects.push(CapturedObject {
                    class: f.class.clone(),
                    address: f.address,
                    expected: f.expected,
                    bytes,
                    key: f.key.clone(),
                });
            } else if let Some(o) = self.acc.objects.last_mut()
                && same
                && o.bytes.len() == f.offset as usize
            {
                o.bytes.extend_from_slice(&bytes);
            } else {
                *self = Self::default();
                return None;
            }
        }
        self.next_part = part + 1;
        if self.next_part == *parts {
            let done = std::mem::take(&mut self.acc);
            let id = *request_id;
            *self = Self::default();
            return Some((id, done));
        }
        None
    }
}

/// One step of an in-memory apply: a write the mod performs (or would
/// perform in a dry run) or a call into game code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    /// `write` (a plain data store) or `call` (a call into game code; the
    /// current mechanism makes none).
    pub kind: String,
    /// What the step does, in plain English.
    pub description: String,
    /// Absolute address written (or of the called function).
    pub address: u64,
    /// Bytes written.
    pub size: u32,
    /// The value there now (`None` for a call).
    pub old: Option<u64>,
    /// The value after the step.
    pub new: u64,
}

/// What an apply changes (or changed): the vessel's relics and the hero's
/// current vessel, with the exact stores.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyPlan {
    /// Hero the build is for.
    pub hero_type: u8,
    /// Vessel id.
    pub vessel_id: u32,
    /// The vessel's relic handles now (game handles; `0` empty).
    pub old_relics: [u32; 6],
    /// The handles after the apply.
    pub new_relics: [u32; 6],
    /// The hero's current vessel now.
    pub old_current_vessel: Option<u32>,
    /// The hero's current vessel after the apply.
    pub new_current_vessel: u32,
    /// How the changes are made (for example `direct field writes`).
    pub mechanism: String,
    /// The exact steps, in order.
    pub steps: Vec<PlanStep>,
}

/// Messages sent by the mod to the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModMessage {
    /// First message of a connection.
    Hello {
        /// Protocol version the mod speaks ([`PROTOCOL_VERSION`]).
        protocol: u32,
        /// Mod version string.
        mod_version: String,
        /// Game version the mod runs in (for example `1.03.3.0`).
        game_version: String,
        /// Build hash (SHA-256 hex) of the game executable.
        build_hash: String,
        /// Per-run token read from the link file. A guard against other local
        /// processes, not strong authentication.
        token: String,
    },
    /// Liveness probe; the app answers [`AppMessage::Pong`].
    Ping,
    /// Current hero (`hero_type` 1-10, `None` when unknown).
    Hero {
        /// Hero type read from the game.
        hero_type: Option<u8>,
    },
    /// Relic screen state.
    Screen {
        /// Whether the relic list is open.
        relic_list_open: bool,
        /// Hero shown, when known.
        hero_type: Option<u8>,
    },
    /// Outcome of an [`AppMessage::Apply`].
    ApplyResult {
        /// Id of the request this answers.
        request_id: u64,
        /// Whether the apply (or dry run) succeeded.
        ok: bool,
        /// Failure description when `ok` is false.
        #[serde(default)]
        error: Option<String>,
        /// The request was a dry run: nothing was written.
        #[serde(default)]
        dry_run: bool,
        /// What was (or, in a dry run, would be) written.
        #[serde(default)]
        plan: Option<ApplyPlan>,
        /// An undo snapshot is pending, so [`AppMessage::Undo`] can restore it.
        #[serde(default)]
        undo_available: bool,
    },
    /// Outcome of an [`AppMessage::Undo`].
    UndoResult {
        /// Id of the request this answers.
        request_id: u64,
        /// Whether the undo succeeded.
        ok: bool,
        /// Failure description when `ok` is false.
        #[serde(default)]
        error: Option<String>,
        /// What was restored.
        #[serde(default)]
        plan: Option<ApplyPlan>,
        /// Another undo snapshot is still pending (normally `false`).
        #[serde(default)]
        undo_available: bool,
    },
    /// Result of a read-only memory probe (answer to
    /// [`AppMessage::ProbeRequest`], also sent once after connecting).
    Probe {
        /// What was read.
        snapshot: ProbeSnapshot,
    },
    /// Result of a read-only scan for the relic screen's dialog objects,
    /// answering [`AppMessage::ScreenRequest`].
    ScreenScan {
        /// The id of the request this answers.
        request_id: u64,
        /// What the scan found.
        snapshot: ScreenSnapshot,
    },
    /// One fragment of a capture of the dialog objects, answering
    /// [`AppMessage::ObjectsRequest`]. Messages of one `request_id` arrive in
    /// order, `part` counts from 0.
    ObjectsCapture {
        /// The id of the request this answers.
        request_id: u64,
        /// Index of this message.
        part: u32,
        /// Number of messages of this capture.
        parts: u32,
        /// The bytes of (part of) one object, if any.
        #[serde(default)]
        fragment: Option<ObjectFragment>,
        /// The hero byte at capture time (same in every message).
        #[serde(default)]
        hero_byte: Option<u8>,
        /// Remarks (first message only).
        #[serde(default)]
        notes: Vec<String>,
    },
    /// One chunk of the relic inventory (answer to
    /// [`AppMessage::RelicsRequest`], also sent after a character loads).
    /// Chunks of one `generation` arrive in order, `part` counts from 0.
    Relics {
        /// Identifies one scan; a new scan uses a new value.
        generation: u32,
        /// Index of this chunk.
        part: u32,
        /// Number of chunks of this scan.
        parts: u32,
        /// The relics of this chunk.
        #[serde(default)]
        relics: Vec<RelicEntry>,
        /// Table slots examined (same in every chunk).
        #[serde(default)]
        slots_scanned: u32,
        /// Table objects that are not relics (same in every chunk).
        #[serde(default)]
        other_objects: u32,
        /// Remarks of the scan (first chunk only).
        #[serde(default)]
        notes: Vec<String>,
    },
}

/// Messages sent by the app to the mod.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AppMessage {
    /// Accepts the mod's hello.
    Welcome {
        /// Protocol version the app speaks.
        protocol: u32,
        /// App version string.
        app_version: String,
    },
    /// Answer to [`ModMessage::Ping`].
    Pong,
    /// Apply a build to the current hero.
    Apply {
        /// Id echoed in the [`ModMessage::ApplyResult`].
        request_id: u64,
        /// Hero the build is for.
        hero_type: u8,
        /// Vessel id.
        vessel_id: u32,
        /// Relic handles, three normal slots then three deep slots.
        relics: [u32; 6],
        /// Validate and log only, do not write.
        dry_run: bool,
        /// Allow replacing a pending undo snapshot (a second apply while an
        /// earlier one can still be undone is refused otherwise).
        #[serde(default)]
        replace: bool,
        /// The user confirmed once in the app that the mod may edit the
        /// running game (ADR 0014). A real apply without it is refused with
        /// `confirmation_required`; a dry run never needs it. Absent means
        /// `false`, so an older app fails closed.
        #[serde(default)]
        confirmed: bool,
    },
    /// Restore what the last real apply changed (needs the confirmation like
    /// an apply does); answered as [`ModMessage::UndoResult`].
    Undo {
        /// Id echoed in the [`ModMessage::UndoResult`].
        request_id: u64,
        /// As [`AppMessage::Apply::confirmed`].
        #[serde(default)]
        confirmed: bool,
    },
    /// Ask the mod for a fresh [`ModMessage::Probe`] (rate limited by the mod).
    ProbeRequest,
    /// Ask the mod for a fresh relic inventory ([`ModMessage::Relics`]).
    RelicsRequest,
    /// Ask the mod for a fast scan of the thread stacks only: stack-resident
    /// dialog objects, answered as [`ModMessage::ObjectsCapture`] with keyed
    /// objects (see [`CapturedObject::key`]) and per-thread notes.
    StackRequest {
        /// Echoed in the [`ModMessage::ObjectsCapture`] answer.
        request_id: u64,
    },
    /// Ask the mod to read the dialog objects found by its last scan (it scans
    /// first when it has none) and send them as [`ModMessage::ObjectsCapture`].
    ObjectsRequest {
        /// Echoed in [`ModMessage::ObjectsCapture`].
        request_id: u64,
        /// Most bytes read per object; `0` means the mod's per-class sizes.
        #[serde(default)]
        max_per_object: u32,
    },
    /// Ask the mod to scan for the relic screen's dialog objects now (costly,
    /// a few seconds of background reads; never automatic).
    ScreenRequest {
        /// Echoed in [`ModMessage::ScreenScan`].
        request_id: u64,
        /// Include raw object dumps.
        #[serde(default)]
        dump: bool,
    },
    /// The app refuses the peer or a message (protocol mismatch, bad token,
    /// unknown message type).
    Refuse {
        /// Human readable reason.
        reason: String,
    },
}

const MOD_TYPES: &[&str] = &[
    "hello",
    "ping",
    "hero",
    "screen",
    "apply_result",
    "probe",
    "relics",
    "screen_scan",
    "objects_capture",
    "undo_result",
];
const APP_TYPES: &[&str] = &[
    "welcome",
    "pong",
    "apply",
    "refuse",
    "probe_request",
    "relics_request",
    "screen_request",
    "objects_request",
    "stack_request",
    "undo",
];

fn decode<T: DeserializeOwned>(line: &[u8], known: &[&str]) -> Result<T, ProtoError> {
    if line.len() > MAX_LINE_BYTES {
        return Err(ProtoError::Oversize);
    }
    let value: serde_json::Value =
        serde_json::from_slice(line).map_err(|e| ProtoError::Invalid(e.to_string()))?;
    let ty = value
        .get("type")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ProtoError::Invalid("missing string field \"type\"".into()))?;
    if !known.contains(&ty) {
        return Err(ProtoError::UnknownType(ty.to_owned()));
    }
    serde_json::from_value(value).map_err(|e| ProtoError::Invalid(e.to_string()))
}

/// Decodes one line (without or with its terminator) sent by the mod.
pub fn decode_mod(line: &[u8]) -> Result<ModMessage, ProtoError> {
    decode(line, MOD_TYPES)
}

/// Decodes one line (without or with its terminator) sent by the app.
pub fn decode_app(line: &[u8]) -> Result<AppMessage, ProtoError> {
    decode(line, APP_TYPES)
}

/// Encodes a message as one `\n` terminated line.
pub fn encode<T: Serialize>(message: &T) -> Result<Vec<u8>, ProtoError> {
    let mut out = serde_json::to_vec(message).map_err(|e| ProtoError::Invalid(e.to_string()))?;
    out.push(b'\n');
    if out.len() > MAX_LINE_BYTES {
        return Err(ProtoError::Oversize);
    }
    Ok(out)
}

/// One framing result of [`FrameReader`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// A complete line, terminator and trailing `\r` stripped.
    Line(Vec<u8>),
    /// A line longer than [`MAX_LINE_BYTES`] was dropped (reported once).
    Oversize,
}

/// Strict line framer over a [`Read`]. Never buffers more than
/// [`MAX_LINE_BYTES`] plus one read chunk, and keeps partial data across read
/// timeouts so it can be used with sockets that have a read timeout.
pub struct FrameReader<R> {
    inner: R,
    buf: Vec<u8>,
    discarding: bool,
    ready: VecDeque<Frame>,
}

impl<R: Read> FrameReader<R> {
    /// Wraps a reader.
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            buf: Vec::new(),
            discarding: false,
            ready: VecDeque::new(),
        }
    }

    /// The wrapped reader.
    pub fn get_ref(&self) -> &R {
        &self.inner
    }

    /// Next frame. `Ok(None)` is end of stream (a trailing partial line is
    /// dropped). A read timeout surfaces as an error for which
    /// [`is_timeout`] is true; calling again resumes without losing data.
    pub fn next_frame(&mut self) -> io::Result<Option<Frame>> {
        loop {
            if let Some(frame) = self.ready.pop_front() {
                return Ok(Some(frame));
            }
            self.extract();
            if let Some(frame) = self.ready.pop_front() {
                return Ok(Some(frame));
            }
            let mut chunk = [0u8; 4096];
            match self.inner.read(&mut chunk) {
                Ok(0) => return Ok(None),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn extract(&mut self) {
        let mut start = 0;
        while let Some(rel) = self.buf[start..].iter().position(|&b| b == b'\n') {
            let end = start + rel;
            if self.discarding {
                self.discarding = false;
            } else if end - start + 1 > MAX_LINE_BYTES {
                self.ready.push_back(Frame::Oversize);
            } else {
                let mut line = self.buf[start..end].to_vec();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                self.ready.push_back(Frame::Line(line));
            }
            start = end + 1;
        }
        self.buf.drain(..start);
        if self.buf.len() >= MAX_LINE_BYTES && !self.discarding {
            self.buf.clear();
            self.discarding = true;
            self.ready.push_back(Frame::Oversize);
        } else if self.discarding {
            self.buf.clear();
        }
    }
}

/// True when an I/O error is a socket read timeout (platform dependent kind).
pub fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// Content of the link file the app writes next to the mod DLL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkFile {
    /// Address; defaults to and must be `127.0.0.1`.
    #[serde(default = "default_host")]
    pub host: String,
    /// TCP port the app listens on.
    pub port: u16,
    /// Random per-run token (guard against other local processes only).
    pub token: String,
}

fn default_host() -> String {
    Ipv4Addr::LOCALHOST.to_string()
}

impl LinkFile {
    /// Parses a link file, rejecting malformed content and port 0.
    pub fn parse(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() as u64 > MAX_LINK_FILE_BYTES {
            return Err(ProtoError::BadLinkFile("file too large".into()));
        }
        let file: Self =
            serde_json::from_slice(bytes).map_err(|e| ProtoError::BadLinkFile(e.to_string()))?;
        if file.port == 0 {
            return Err(ProtoError::BadLinkFile("port 0".into()));
        }
        if file.token.is_empty() {
            return Err(ProtoError::BadLinkFile("empty token".into()));
        }
        Ok(file)
    }

    /// The socket address to connect to; only `127.0.0.1` is accepted.
    pub fn socket_addr(&self) -> Result<SocketAddr, ProtoError> {
        match self.host.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) if ip == Ipv4Addr::LOCALHOST => {
                Ok(SocketAddr::new(ip.into(), self.port))
            }
            _ => Err(ProtoError::NonLoopback(self.host.clone())),
        }
    }
}

/// Compares two tokens without early exit on the first differing byte.
pub fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relic(handle: u32) -> RelicEntry {
        RelicEntry {
            handle,
            item_id: 0x8000_0010,
            effects: [1, 2, u32::MAX],
            curses: [u32::MAX; 3],
            aux: [0; 4],
        }
    }

    fn snapshot(n: u32) -> RelicsSnapshot {
        RelicsSnapshot {
            relics: (0..n).map(|i| relic(0xC000_0000 + i)).collect(),
            slots_scanned: 5120,
            other_objects: 7,
            notes: vec!["note".into()],
        }
    }

    #[test]
    fn apply_messages_are_additive_and_old_peers_still_decode() {
        // Fields added later default when absent.
        let m = decode_mod(br#"{"type":"apply_result","request_id":1,"ok":true}"#).unwrap();
        assert_eq!(
            m,
            ModMessage::ApplyResult {
                request_id: 1,
                ok: true,
                error: None,
                dry_run: false,
                plan: None,
                undo_available: false
            }
        );
        let a = decode_app(
            br#"{"type":"apply","request_id":1,"hero_type":3,"vessel_id":3000,"relics":[0,0,0,0,0,0],"dry_run":true}"#,
        )
        .unwrap();
        assert!(matches!(
            a,
            AppMessage::Apply {
                replace: false,
                confirmed: false,
                ..
            }
        ));
        // An app that predates the confirmation sends neither field: both
        // decode as "not confirmed", so the mod refuses a real write.
        let u = decode_app(br#"{"type":"undo","request_id":2}"#).unwrap();
        assert_eq!(
            u,
            AppMessage::Undo {
                request_id: 2,
                confirmed: false
            }
        );
        let a = decode_app(
            br#"{"type":"apply","request_id":1,"hero_type":3,"vessel_id":3000,"relics":[0,0,0,0,0,0],"dry_run":false,"confirmed":true}"#,
        )
        .unwrap();
        assert!(matches!(
            a,
            AppMessage::Apply {
                dry_run: false,
                confirmed: true,
                ..
            }
        ));
        // The plan fits one line even with long descriptions.
        let mut plan = sample_plan();
        plan.steps = (0..40)
            .map(|i| PlanStep {
                kind: "write".into(),
                description: "x".repeat(200),
                address: u64::MAX - i,
                size: 4,
                old: Some(u64::MAX),
                new: u64::MAX,
            })
            .collect();
        assert!(
            encode(&ModMessage::ApplyResult {
                request_id: 1,
                ok: true,
                error: None,
                dry_run: true,
                plan: Some(plan),
                undo_available: true
            })
            .is_ok()
        );
    }

    fn sample_plan() -> ApplyPlan {
        ApplyPlan {
            hero_type: 4,
            vessel_id: 4000,
            old_relics: [1, 2, 3, 0, 0, 0],
            new_relics: [4, 5, 6, 0, 0, 0],
            old_current_vessel: Some(4001),
            new_current_vessel: 4000,
            mechanism: "direct field writes".into(),
            steps: vec![PlanStep {
                kind: "write".into(),
                description: "vessel 4000 slot 0".into(),
                address: 0x1000,
                size: 4,
                old: Some(1),
                new: 4,
            }],
        }
    }

    #[test]
    fn objects_capture_round_trips_in_fragments_that_fit_a_line() {
        let snap = ObjectsSnapshot {
            hero_byte: Some(4),
            objects: vec![
                CapturedObject {
                    class: "AntiqueEquipDialog".into(),
                    address: 0x6283288,
                    expected: 0x13fe8,
                    bytes: (0..0x13fe8u32).map(|i| (i % 251) as u8).collect(),
                    key: None,
                },
                CapturedObject {
                    class: "AntiqueStandPresetDialog".into(),
                    address: 0x3a4c6b8,
                    expected: 0x3580,
                    bytes: vec![],
                    key: Some("stack:AntiqueStandPresetDialog:t7:+0x1060#obj".into()),
                },
                CapturedObject {
                    class: "AntiqueDialogBase".into(),
                    address: 0x6283a28,
                    expected: 0x4000,
                    bytes: vec![0xab; 10],
                    key: None,
                },
            ],
            notes: vec!["tail unreadable".into()],
        };
        let msgs = snap.to_messages(5);
        assert_eq!(msgs.len(), 0x13fe8usize.div_ceil(FRAGMENT_BYTES) + 2);
        let mut asm = ObjectsAssembler::default();
        let mut done = None;
        for m in &msgs {
            let line = encode(m).expect("fragment fits one line");
            let back = decode_mod(&line).unwrap();
            assert_eq!(&back, m);
            done = asm.push(&back);
        }
        assert_eq!(done, Some((5, snap)));
        // Empty capture: one message.
        let empty = ObjectsSnapshot::default();
        let msgs = empty.to_messages(1);
        assert_eq!(msgs.len(), 1);
        assert_eq!(ObjectsAssembler::default().push(&msgs[0]), Some((1, empty)));
        assert_eq!(
            decode_app(&encode(&AppMessage::StackRequest { request_id: 4 }).unwrap()).unwrap(),
            AppMessage::StackRequest { request_id: 4 }
        );
        assert_eq!(
            decode_app(br#"{"type":"objects_request","request_id":3}"#).unwrap(),
            AppMessage::ObjectsRequest {
                request_id: 3,
                max_per_object: 0
            }
        );
    }

    #[test]
    fn objects_assembler_rejects_gaps_and_bad_hex() {
        let snap = ObjectsSnapshot {
            hero_byte: None,
            objects: vec![CapturedObject {
                class: "X".into(),
                address: 1,
                expected: 3 * FRAGMENT_BYTES as u32,
                bytes: vec![1; 3 * FRAGMENT_BYTES],
                key: None,
            }],
            notes: vec![],
        };
        let msgs = snap.to_messages(9);
        assert_eq!(msgs.len(), 3);
        let mut asm = ObjectsAssembler::default();
        assert_eq!(asm.push(&msgs[0]), None);
        assert_eq!(asm.push(&msgs[2]), None, "fragment 1 missing");
        assert_eq!(asm.push(&msgs[1]), None, "state was dropped");
        let mut bad = msgs[0].clone();
        if let ModMessage::ObjectsCapture {
            fragment: Some(f), ..
        } = &mut bad
        {
            f.hex = "zz".into();
        }
        assert_eq!(asm.push(&bad), None);
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("0aFf"), Some(vec![10, 255]));
        assert_eq!(to_hex(&[0, 255, 16]), "00ff10");
    }

    #[test]
    fn screen_messages_round_trip() {
        let snap = ScreenSnapshot {
            classes: vec![ScreenClass {
                class: "AntiqueEquipDialog".into(),
                count: 1,
                addresses: vec!["0x1000".into()],
                stack_hits: 1,
                stack_addresses: vec!["0x7ffe00001060".into()],
                stack_keys: vec!["stack:AntiqueEquipDialog:t7:+0x1060".into()],
                dump: Some("00".repeat(0x40)),
                words: vec![ScreenWord {
                    offset: 0x295C,
                    value: 3,
                }],
            }],
            scan: ScreenScanInfo {
                method: "heap_scan".into(),
                bytes_scanned: 1 << 30,
                regions_scanned: 12,
                chunks_unreadable: 1,
                duration_ms: 900,
                complete: true,
                stopped_by: None,
            },
            hero_byte: Some(3),
            relic_list_open: Some(true),
            hero_type: None,
            notes: vec!["n".into()],
        };
        let msg = ModMessage::ScreenScan {
            request_id: 7,
            snapshot: snap,
        };
        assert_eq!(decode_mod(&encode(&msg).unwrap()).unwrap(), msg);
        let req = AppMessage::ScreenRequest {
            request_id: 7,
            dump: true,
        };
        assert_eq!(decode_app(&encode(&req).unwrap()).unwrap(), req);
        assert_eq!(
            decode_app(br#"{"type":"screen_request","request_id":1}"#).unwrap(),
            AppMessage::ScreenRequest {
                request_id: 1,
                dump: false
            }
        );
        assert!(matches!(
            decode_app(br#"{"type":"screen_scan","request_id":1,"snapshot":{}}"#),
            Err(ProtoError::UnknownType(_))
        ));
    }

    #[test]
    fn relics_round_trip_in_chunks_that_fit_a_line() {
        for n in [0u32, 1, 200, 201, 650] {
            let snap = snapshot(n);
            let chunks = snap.to_chunks(9);
            assert_eq!(chunks.len(), (n as usize).div_ceil(200).max(1));
            let mut asm = RelicsAssembler::default();
            let mut done = None;
            for c in &chunks {
                let line = encode(c).expect("chunk fits one line");
                let back = decode_mod(&line).unwrap();
                assert_eq!(&back, c);
                done = asm.push(&back);
            }
            assert_eq!(done, Some(snap), "n={n}");
        }
        // Worst case chunk: all numbers at their widest.
        let mut big = snapshot(200);
        for r in &mut big.relics {
            *r = RelicEntry {
                handle: u32::MAX,
                item_id: u32::MAX,
                effects: [u32::MAX; 3],
                curses: [u32::MAX; 3],
                aux: [u32::MAX; 4],
            };
        }
        assert!(encode(&big.to_chunks(u32::MAX)[0]).is_ok());
        let line = encode(&AppMessage::RelicsRequest).unwrap();
        assert_eq!(line, b"{\"type\":\"relics_request\"}\n");
        assert!(matches!(
            decode_mod(br#"{"type":"relics_request"}"#),
            Err(ProtoError::UnknownType(_))
        ));
    }

    #[test]
    fn assembler_drops_out_of_order_and_restarts_on_part_zero() {
        let chunks = snapshot(450).to_chunks(1);
        assert_eq!(chunks.len(), 3);
        let mut asm = RelicsAssembler::default();
        assert_eq!(asm.push(&chunks[0]), None);
        assert_eq!(asm.push(&chunks[2]), None, "part 1 missing");
        assert_eq!(asm.push(&chunks[1]), None, "state was dropped");
        // A new generation starting at part 0 works.
        let again = snapshot(450).to_chunks(2);
        let mut last = None;
        for c in &again {
            last = asm.push(c);
        }
        assert_eq!(last.map(|s| s.relics.len()), Some(450));
        // Chunk from another generation in the middle of a scan.
        assert_eq!(asm.push(&chunks[0]), None);
        assert_eq!(asm.push(&again[1]), None);
        // Non-relic messages and bogus part counts are ignored.
        assert_eq!(asm.push(&ModMessage::Ping), None);
        let bogus = ModMessage::Relics {
            generation: 1,
            part: 0,
            parts: 0,
            relics: vec![],
            slots_scanned: 0,
            other_objects: 0,
            notes: vec![],
        };
        assert_eq!(asm.push(&bogus), None);
    }

    fn sample_snapshot() -> ProbeSnapshot {
        ProbeSnapshot {
            game_data_man_ok: true,
            hero_type: Some(3),
            per_hero: vec![ProbeHero {
                hero_type: 3,
                cur_vessel_id: Some(1000),
                cur_preset_idx: Some(2),
                universal_vessels: vec![ProbeVessel {
                    vessel_id: 1000,
                    relics: [1, 2, 3, 0, 0, 0],
                }],
            }],
            hero_vessels: vec![ProbeVessel {
                vessel_id: 9000,
                relics: [0; 6],
            }],
            preset_count: Some(100),
            presets: vec![ProbePreset {
                index: 5,
                hero_id: 3,
                name: "Ironeye \u{e9}".into(),
                vessel_id: 1000,
                relics: [1, 2, 3, 0, 0, 0],
            }],
            character_loaded: Some(true),
            notes: vec!["pointer at 0x10 not readable".into()],
        }
    }

    #[test]
    fn probe_messages_round_trip() {
        let msg = ModMessage::Probe {
            snapshot: sample_snapshot(),
        };
        let line = encode(&msg).unwrap();
        assert_eq!(decode_mod(&line).unwrap(), msg);
        let line = encode(&AppMessage::ProbeRequest).unwrap();
        assert_eq!(line, b"{\"type\":\"probe_request\"}\n");
        assert_eq!(decode_app(&line).unwrap(), AppMessage::ProbeRequest);
        // Probe is mod -> app only, ProbeRequest app -> mod only.
        assert!(matches!(
            decode_app(br#"{"type":"probe","snapshot":{}}"#),
            Err(ProtoError::UnknownType(_))
        ));
        assert!(matches!(
            decode_mod(br#"{"type":"probe_request"}"#),
            Err(ProtoError::UnknownType(_))
        ));
    }

    #[test]
    fn probe_snapshot_tolerates_missing_optional_fields() {
        let m = decode_mod(br#"{"type":"probe","snapshot":{"game_data_man_ok":false}}"#).unwrap();
        let ModMessage::Probe { snapshot } = m else {
            panic!("not a probe")
        };
        assert_eq!(
            snapshot,
            ProbeSnapshot {
                game_data_man_ok: false,
                ..ProbeSnapshot::default()
            }
        );
    }

    #[test]
    fn full_size_probe_fits_in_a_line() {
        let mut s = sample_snapshot();
        s.presets = (0..MAX_PROBE_PRESETS as u32)
            .map(|index| ProbePreset {
                index,
                hero_id: 10,
                name: "\u{4e2d}".repeat(18),
                vessel_id: u32::MAX,
                relics: [u32::MAX; 6],
            })
            .collect();
        s.per_hero = (1..=10)
            .map(|h| ProbeHero {
                hero_type: h,
                cur_vessel_id: Some(u32::MAX),
                cur_preset_idx: Some(99),
                universal_vessels: (0..MAX_PROBE_UNIVERSAL as u32)
                    .map(|v| ProbeVessel {
                        vessel_id: v,
                        relics: [u32::MAX; 6],
                    })
                    .collect(),
            })
            .collect();
        s.hero_vessels = (0..MAX_PROBE_VESSELS as u32)
            .map(|v| ProbeVessel {
                vessel_id: u32::MAX - v,
                relics: [u32::MAX; 6],
            })
            .collect();
        assert!(
            encode(&ModMessage::Probe { snapshot: s }).is_ok(),
            "worst case probe must fit one line"
        );
    }

    fn hello() -> ModMessage {
        ModMessage::Hello {
            protocol: PROTOCOL_VERSION,
            mod_version: "0.1.0".into(),
            game_version: "1.0".into(),
            build_hash: "ab".into(),
            token: "t".into(),
        }
    }

    #[test]
    fn mod_messages_round_trip() {
        let all = [
            hello(),
            ModMessage::Ping,
            ModMessage::Hero { hero_type: Some(3) },
            ModMessage::Hero { hero_type: None },
            ModMessage::Screen {
                relic_list_open: true,
                hero_type: Some(10),
            },
            ModMessage::ApplyResult {
                request_id: u64::MAX,
                ok: false,
                error: Some("x\ny".into()),
                dry_run: true,
                plan: Some(sample_plan()),
                undo_available: true,
            },
            ModMessage::UndoResult {
                request_id: 3,
                ok: true,
                error: None,
                plan: Some(sample_plan()),
                undo_available: false,
            },
        ];
        for m in all {
            let line = encode(&m).unwrap();
            assert_eq!(line.iter().filter(|&&b| b == b'\n').count(), 1);
            assert_eq!(decode_mod(&line).unwrap(), m);
        }
    }

    #[test]
    fn app_messages_round_trip() {
        let all = [
            AppMessage::Welcome {
                protocol: 1,
                app_version: "9".into(),
            },
            AppMessage::Pong,
            AppMessage::Apply {
                request_id: 7,
                hero_type: 2,
                vessel_id: 1000,
                relics: [1, 2, 3, 4, 5, 6],
                dry_run: true,
                replace: true,
                confirmed: true,
            },
            AppMessage::Undo {
                request_id: 8,
                confirmed: true,
            },
            AppMessage::Refuse {
                reason: "no".into(),
            },
        ];
        for m in all {
            assert_eq!(decode_app(&encode(&m).unwrap()).unwrap(), m);
        }
    }

    #[test]
    fn unknown_fields_ignored_unknown_types_reported() {
        let m = decode_mod(br#"{"type":"hero","hero_type":4,"extra":[1,2]}"#).unwrap();
        assert_eq!(m, ModMessage::Hero { hero_type: Some(4) });
        let m = decode_mod(br#"{"type":"apply_result","request_id":1,"ok":true}"#).unwrap();
        assert!(matches!(m, ModMessage::ApplyResult { error: None, .. }));
        assert_eq!(
            decode_mod(br#"{"type":"teleport"}"#),
            Err(ProtoError::UnknownType("teleport".into()))
        );
        // A message of the other direction is unknown here.
        assert!(matches!(
            decode_mod(br#"{"type":"pong"}"#),
            Err(ProtoError::UnknownType(_))
        ));
        assert!(matches!(
            decode_app(br#"{"type":"ping"}"#),
            Err(ProtoError::UnknownType(_))
        ));
    }

    #[test]
    fn malformed_input_is_rejected_not_panicking() {
        for bad in [
            &b""[..],
            b"not json",
            b"[]",
            b"{}",
            b"{\"type\":5}",
            b"{\"type\":\"hero\",\"hero_type\":\"x\"}",
            b"{\"type\":\"hero\",\"hero_type\":300}",
            b"\xff\xfe",
        ] {
            assert!(
                matches!(decode_mod(bad), Err(ProtoError::Invalid(_))),
                "{bad:?}"
            );
        }
        let deep = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
        assert!(decode_mod(deep.as_bytes()).is_err());
        let big = vec![b' '; MAX_LINE_BYTES + 1];
        assert_eq!(decode_mod(&big), Err(ProtoError::Oversize));
    }

    #[test]
    fn framer_splits_lines_and_survives_chunking() {
        struct OneByte<'a>(&'a [u8]);
        impl Read for OneByte<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0.is_empty() {
                    return Ok(0);
                }
                buf[0] = self.0[0];
                self.0 = &self.0[1..];
                Ok(1)
            }
        }
        let mut r = FrameReader::new(OneByte(b"a\r\nbc\n\nlast"));
        assert_eq!(r.next_frame().unwrap(), Some(Frame::Line(b"a".to_vec())));
        assert_eq!(r.next_frame().unwrap(), Some(Frame::Line(b"bc".to_vec())));
        assert_eq!(r.next_frame().unwrap(), Some(Frame::Line(Vec::new())));
        assert_eq!(r.next_frame().unwrap(), None);
    }

    #[test]
    fn framer_drops_oversize_and_recovers() {
        let mut data = vec![b'x'; MAX_LINE_BYTES * 3];
        data.push(b'\n');
        data.extend_from_slice(b"ok\n");
        let mut exact = vec![b'y'; MAX_LINE_BYTES]; // terminator makes it too long
        exact.push(b'\n');
        data.extend_from_slice(&exact);
        data.extend_from_slice(b"fine\n");
        let mut r = FrameReader::new(&data[..]);
        assert_eq!(r.next_frame().unwrap(), Some(Frame::Oversize));
        assert_eq!(r.next_frame().unwrap(), Some(Frame::Line(b"ok".to_vec())));
        assert_eq!(r.next_frame().unwrap(), Some(Frame::Oversize));
        assert_eq!(r.next_frame().unwrap(), Some(Frame::Line(b"fine".to_vec())));
        assert_eq!(r.next_frame().unwrap(), None);
    }

    #[test]
    fn framer_oversize_without_newline_keeps_memory_bounded() {
        struct Endless(usize);
        impl Read for Endless {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0 == 0 {
                    return Ok(0);
                }
                let n = buf.len().min(self.0);
                buf[..n].fill(b'z');
                self.0 -= n;
                Ok(n)
            }
        }
        let mut r = FrameReader::new(Endless(MAX_LINE_BYTES * 10));
        assert_eq!(r.next_frame().unwrap(), Some(Frame::Oversize));
        assert!(r.buf.len() < MAX_LINE_BYTES + 4096);
        assert_eq!(r.next_frame().unwrap(), None);
    }

    #[test]
    fn link_file_accepts_only_ipv4_loopback() {
        let ok = LinkFile::parse(br#"{"port":4000,"token":"abc"}"#).unwrap();
        assert_eq!(ok.socket_addr().unwrap(), "127.0.0.1:4000".parse().unwrap());
        for host in [
            "192.168.1.2",
            "0.0.0.0",
            "::1",
            "localhost",
            "127.0.0.2",
            "example.com",
            "",
        ] {
            let f = LinkFile {
                host: host.into(),
                port: 1,
                token: "t".into(),
            };
            assert!(
                matches!(f.socket_addr(), Err(ProtoError::NonLoopback(_))),
                "{host}"
            );
        }
        assert!(LinkFile::parse(br#"{"port":0,"token":"abc"}"#).is_err());
        assert!(LinkFile::parse(br#"{"port":1,"token":""}"#).is_err());
        assert!(LinkFile::parse(b"junk").is_err());
        assert!(LinkFile::parse(&vec![b' '; 5000]).is_err());
    }

    #[test]
    fn token_comparison() {
        assert!(token_eq("abc", "abc"));
        assert!(!token_eq("abc", "abd"));
        assert!(!token_eq("abc", "abcd"));
        assert!(!token_eq("", "a"));
    }
}
