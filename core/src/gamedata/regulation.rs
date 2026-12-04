//! Reader for the game's `regulation.bin` (ADR 0003): relics, vessels, effects.
//!
//! `regulation.bin` is a 16-byte IV followed by AES-256-CBC ciphertext (zero
//! padded). The plaintext is a DCX (zstd) wrapping a BND4 archive that holds one
//! PARAM file per param table. Rows are decoded by ID using the field layouts
//! below, which follow the Smithbox Nightreign paramdefs (GPL-3.0):
//! <https://github.com/vawser/Smithbox/tree/main/src/Smithbox.Data/Assets/PARAM/NR/Defs>.
//! Field offsets are derived from those field lists, never hard-coded.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use aes::Aes256;
use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::NoPadding};
use thiserror::Error;

use super::speffect::{SpEffectParam, decode_sp_effects};

/// AES-256 key of Nightreign's `regulation.bin` (public, from modding tools).
const REGULATION_KEY: [u8; 32] = [
    0x9A, 0x8E, 0xE9, 0x0C, 0x4C, 0x01, 0xA4, 0x31, 0x68, 0xA1, 0x7D, 0x9D, 0x75, 0xE4, 0xA7, 0xD0,
    0x21, 0x07, 0xEB, 0xCF, 0x43, 0xD5, 0xAC, 0xB0, 0x55, 0x4F, 0x94, 0x16, 0x01, 0xB5, 0x79, 0x18,
];

/// Errors raised while reading `regulation.bin`.
#[derive(Debug, Error)]
pub enum RegulationError {
    /// The file could not be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// File that failed.
        path: PathBuf,
        /// Underlying error.
        source: std::io::Error,
    },
    /// The data does not have the expected structure.
    #[error("malformed regulation data: {0}")]
    Format(String),
    /// A required param table is absent from the archive.
    #[error("param table {0} not found in regulation.bin")]
    MissingParam(&'static str),
}

fn fmt_err<T>(msg: impl Into<String>) -> Result<T, RegulationError> {
    Err(RegulationError::Format(msg.into()))
}

// ---------------------------------------------------------------------------
// Paramdef layouts
// ---------------------------------------------------------------------------

/// Storage kind of a paramdef field.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    S8,
    U8,
    S16,
    U16,
    S32,
    /// IEEE-754 single, stored like an `S32` (read it with [`Slot::read_f32`]).
    F32,
    /// Bitfield of the given width packed (LSB first) into a `u8` container;
    /// also used for `dummy8 name:n` bit padding.
    Bits(u8),
    /// `dummy8 name[n]` byte padding.
    Pad(usize),
}

/// One paramdef field. `optional` marks fields added in later param versions
/// (`FirstVersion`), which older, shorter rows do not carry.
pub(crate) struct Field {
    pub(crate) name: &'static str,
    pub(crate) kind: Kind,
    pub(crate) optional: bool,
}

pub(crate) const fn f(name: &'static str, kind: Kind) -> Field {
    Field {
        name,
        kind,
        optional: false,
    }
}

pub(crate) const fn opt(name: &'static str, kind: Kind) -> Field {
    Field {
        name,
        kind,
        optional: true,
    }
}

/// Location of one field inside a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Slot {
    pub(crate) offset: usize,
    pub(crate) bit: u8,
    pub(crate) width: u8,
    pub(crate) signed: bool,
    /// Byte size of the container.
    pub(crate) size: u8,
}

impl Slot {
    /// Reads a 4-byte float field; `0.0` if the row is too short to carry it.
    pub(crate) fn read_f32(&self, row: &[u8]) -> f32 {
        f32::from_bits(self.read(row) as u32)
    }

    /// Reads the field from a row; `0` if the row is too short to carry it.
    pub(crate) fn read(&self, row: &[u8]) -> i32 {
        let size = usize::from(self.size);
        let Some(b) = row.get(self.offset..self.offset + size) else {
            return 0;
        };
        match (self.size, self.signed) {
            (1, false) if self.width < 8 => {
                i32::from((b[0] >> self.bit) & ((1u16 << self.width) - 1) as u8)
            }
            (1, false) => i32::from(b[0]),
            (1, true) => i32::from(b[0] as i8),
            (2, false) => i32::from(u16::from_le_bytes([b[0], b[1]])),
            (2, true) => i32::from(i16::from_le_bytes([b[0], b[1]])),
            _ => i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        }
    }
}

/// Offsets derived from an ordered paramdef field list.
pub(crate) struct Layout {
    pub(crate) fields: &'static [Field],
}

impl Layout {
    /// Total row size of the mandatory fields.
    pub(crate) fn mandatory_size(&self) -> usize {
        self.walk(|_, _, _| {}, true)
    }

    /// Full row size including `FirstVersion` fields.
    pub(crate) fn size(&self) -> usize {
        self.walk(|_, _, _| {}, false)
    }

    /// Resolves a named field. Panics if the layout has no such field, which is
    /// a programming error in this module's static tables.
    pub(crate) fn slot(&self, name: &str) -> Slot {
        let mut found = None;
        self.walk(
            |n, slot, _| {
                if n == name {
                    found = Some(slot);
                }
            },
            false,
        );
        found.unwrap_or_else(|| panic!("paramdef field {name} missing"))
    }

    /// Lays the fields out in order, calling `visit` for each, and returns the
    /// end offset. With `mandatory_only`, stops at the first optional field.
    pub(crate) fn walk(
        &self,
        mut visit: impl FnMut(&str, Slot, bool),
        mandatory_only: bool,
    ) -> usize {
        let mut off = 0usize;
        // Bit position inside the current u8 container, if one is open.
        let mut open_bits: Option<(usize, u8)> = None;
        for fld in self.fields {
            if mandatory_only && fld.optional {
                break;
            }
            let (bits, size, signed, byte_width) = match fld.kind {
                Kind::Bits(n) => (Some(n), 1u8, false, 1usize),
                Kind::S8 => (None, 1, true, 1),
                Kind::U8 => (None, 1, false, 1),
                Kind::S16 => (None, 2, true, 2),
                Kind::U16 => (None, 2, false, 2),
                Kind::S32 | Kind::F32 => (None, 4, true, 4),
                Kind::Pad(n) => (None, 0, false, n),
            };
            match bits {
                Some(n) => {
                    let (base, used) = match open_bits {
                        Some((base, used)) if used + n <= 8 => (base, used),
                        _ => {
                            let base = off;
                            off += 1;
                            (base, 0)
                        }
                    };
                    visit(
                        fld.name,
                        Slot {
                            offset: base,
                            bit: used,
                            width: n,
                            signed: false,
                            size: 1,
                        },
                        fld.optional,
                    );
                    open_bits = if used + n >= 8 {
                        None
                    } else {
                        Some((base, used + n))
                    };
                }
                None => {
                    open_bits = None;
                    visit(
                        fld.name,
                        Slot {
                            offset: off,
                            bit: 0,
                            width: size * 8,
                            signed,
                            size,
                        },
                        fld.optional,
                    );
                    off += byte_width;
                }
            }
        }
        off
    }
}

use Kind::{Bits, Pad, S8, S16, S32, U8, U16};

const ATTACH_EFFECT: Layout = Layout {
    fields: &[
        f("onHitSpEffect", S32),
        f("onHitSpEffect2", S32),
        f("onHitSpEffect3", S32),
        f("passiveSpEffectId_1", S32),
        f("passiveSpEffectId_2", S32),
        f("passiveSpEffectId_3", S32),
        f("compatibilityId", S32),
        f("attachTextId", S32),
        f("isPersistentEffect", Bits(1)),
        f("isNumericEffect", Bits(1)),
        f("isStrongestEffect", Bits(1)),
        f("unknown_8a4", Bits(5)),
        f("isDebuff", U8),
        f("isLowerValueStronger", U8),
        f("ignoreDisplayedModifierValue", U8),
        f("displayPercentageSymbol", U8),
        f("allowWylder", Bits(1)),
        f("allowGuardian", Bits(1)),
        f("allowIroneye", Bits(1)),
        f("allowDuchess", Bits(1)),
        f("allowRaider", Bits(1)),
        f("allowRevenant", Bits(1)),
        f("allowRecluse", Bits(1)),
        f("allowExecutor", Bits(1)),
        f("allowScholar", Bits(1)),
        f("allowUndertaker", Bits(1)),
        f("unknown_9c3", Bits(6)),
        f("permanentSpEffectCountType", U8),
        f("statusIconId", S32),
        f("overrideBaseEffectId", S32),
        f("displayedModifierValue", S32),
        f("effectSortId", S32),
        f("attachFilterParamId", S32),
        f("exclusivityId", S32),
        opt("permanentSpEffectId", S32),
    ],
};

const ANTIQUE_STAND: Layout = Layout {
    fields: &[
        f("disableParam_NT", Bits(1)),
        f("disableParamReserve1", Bits(7)),
        f("disableParamReserve2", Pad(3)),
        f("iconId", S32),
        f("heroType", S8),
        f("relicSlot1", S8),
        f("relicSlot2", S8),
        f("relicSlot3", S8),
        f("unlockFlag", S32),
        f("goodsId", S32),
        opt("deepRelicSlot1", S8),
        opt("deepRelicSlot2", S8),
        opt("deepRelicSlot3", S8),
        opt("endPadding", Pad(1)),
    ],
};

const EQUIP_ANTIQUE: Layout = Layout {
    fields: &[
        f("disableParam_NT", Bits(1)),
        f("disableParamReserve1", Bits(7)),
        f("disableParamReserve2", Pad(3)),
        f("relicColor", U8),
        f("sortGroupId", U8),
        f("isSalable", U8),
        f("isDeepRelic", Bits(1)),
        f("colorIcon", Bits(1)),
        f("unknown_2", Bits(6)),
        f("sortId", S32),
        f("sortId_unk", S32),
        f("attachEffectTableId_1", S32),
        f("attachEffectTableId_2", S32),
        f("attachEffectTableId_3", S32),
        f("iconId", S32),
        f("attachEffectTableId_curse1", S32),
        f("attachEffectTableId_curse2", S32),
        f("attachEffectTableId_curse3", S32),
        f("endPadding", Pad(4)),
    ],
};

const EFFECT_TABLE: Layout = Layout {
    fields: &[
        f("disableParam_NT", Bits(1)),
        f("disableParamReserve1", Bits(7)),
        f("disableParamReserve2", Pad(3)),
        f("attachEffectId", S32),
        f("chanceWeight", U16),
        f("chanceWeight_dlc", S16),
    ],
};

// ---------------------------------------------------------------------------
// PARAM files
// ---------------------------------------------------------------------------

/// Offset of the row table in a PARAM file.
const ROW_TABLE: usize = 0x40;
/// Size of one row-table entry.
const ROW_ENTRY: usize = 24;

fn le_u16(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn le_i32(b: &[u8], o: usize) -> Option<i32> {
    Some(i32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn le_i64(b: &[u8], o: usize) -> Option<i64> {
    Some(i64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// Splits a PARAM file into `(row id, row bytes)` pairs, validating `layout`.
pub(crate) fn param_rows<'a>(
    name: &str,
    data: &'a [u8],
    layout: &Layout,
) -> Result<Vec<(i32, &'a [u8])>, RegulationError> {
    let count = le_u16(data, 0x0a).map(usize::from);
    let Some(count) = count else {
        return fmt_err(format!("{name}: truncated header"));
    };
    let entry = |i: usize| -> Option<(i32, usize)> {
        let o = ROW_TABLE + i * ROW_ENTRY;
        let id = le_i32(data, o)?;
        let off = usize::try_from(le_i64(data, o + 8)?).ok()?;
        Some((id, off))
    };
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        match entry(i) {
            Some(e) => entries.push(e),
            None => return fmt_err(format!("{name}: truncated row table")),
        }
    }
    // Rows are stored contiguously, so the stride is the gap between two rows.
    let row_size = if count > 1 {
        entries[1].1.checked_sub(entries[0].1)
    } else {
        Some(layout.size())
    };
    let Some(row_size) = row_size.filter(|s| *s >= layout.mandatory_size()) else {
        return fmt_err(format!("{name}: unsupported row size"));
    };
    entries
        .into_iter()
        .map(|(id, off)| match data.get(off..off + row_size) {
            Some(row) => Ok((id, row)),
            None => fmt_err(format!("{name}: row {id} out of bounds")),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Decoded rows
// ---------------------------------------------------------------------------

/// A relic type (`EquipParamAntique` row).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelicParam {
    /// Row ID (the relic type ID stored in saves).
    pub id: i32,
    /// Relic colour; must match the vessel slot colour (4 slots accept any).
    pub color: u8,
    /// Whether the relic fits deep slots and carries curses.
    pub is_deep: bool,
    /// `AttachEffectTableParam` IDs of the three effects.
    pub effect_tables: [i32; 3],
    /// `AttachEffectTableParam` IDs of the three curses.
    pub curse_tables: [i32; 3],
}

/// A vessel (`AntiqueStandParam` row).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VesselParam {
    /// Row ID.
    pub id: i32,
    /// Owning hero (`hero_type`, 1-10; other values for shared vessels).
    pub hero_type: i8,
    /// Colours of the 3 normal slots.
    pub normal_colors: [i8; 3],
    /// Colours of the 3 deep slots.
    pub deep_colors: [i8; 3],
    /// Event flag unlocking the vessel.
    pub unlock_flag: i32,
    /// Goods ID of the vessel item.
    pub goods_id: i32,
}

/// An effect (`AttachEffectParam` row).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectParam {
    /// Row ID (the effect ID stored on relics).
    pub id: i32,
    /// Passive SpEffect IDs applied by the effect.
    pub passive_sp_effect_ids: [i32; 3],
    /// Effects sharing a non-negative compatibility ID do not stack.
    pub compatibility_id: i32,
    /// Exclusivity group; at most one effect per group per build.
    pub exclusivity_id: i32,
    /// Row of the effect name in `AttachEffectName`.
    pub attach_text_id: i32,
    /// Only the strongest effect of a compatibility group applies.
    pub is_strongest_effect: bool,
    /// For stacking, a lower displayed value is the stronger one.
    pub is_lower_value_stronger: bool,
    /// The effect is a debuff (curse).
    pub is_debuff: bool,
    /// Displayed modifier value.
    pub displayed_modifier_value: i32,
    /// Permanent SpEffect ID (0 when the param version predates it).
    pub permanent_sp_effect_id: i32,
    /// Hero allow flags, indexed by `hero_type - 1` (Wylder .. Undertaker).
    pub allow_heroes: [bool; 10],
}

impl EffectParam {
    /// Whether the given hero (`hero_type` 1-10) may use this effect.
    pub fn allows_hero(&self, hero_type: u8) -> bool {
        (1..=10).contains(&hero_type) && self.allow_heroes[usize::from(hero_type) - 1]
    }
}

/// How the game displays an effect's modifier value (`AttachEffectParam`
/// display flags). Kept apart from [`EffectParam`] so that struct stays stable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EffectDisplay {
    /// The game does not show [`EffectParam::displayed_modifier_value`].
    pub ignore_displayed_modifier_value: bool,
    /// The displayed value is followed by a percent sign.
    pub display_percentage_symbol: bool,
}

/// One row of `AttachEffectTableParam`: a candidate effect of a table. Several
/// rows share one `id`; together they are that table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectTableRow {
    /// Row ID.
    pub id: i32,
    /// `AttachEffectParam` ID the row can roll.
    pub attach_effect_id: i32,
    /// Roll weight.
    pub chance_weight: u16,
    /// Roll weight with the DLC.
    pub chance_weight_dlc: i16,
}

// ---------------------------------------------------------------------------
// Regulation
// ---------------------------------------------------------------------------

/// Decoded game params needed by the optimiser.
#[derive(Clone, Debug, Default)]
pub struct Regulation {
    relics: BTreeMap<i32, RelicParam>,
    vessels: BTreeMap<i32, VesselParam>,
    effects: BTreeMap<i32, EffectParam>,
    effect_tables: BTreeMap<i32, Vec<EffectTableRow>>,
    sp_effects: BTreeMap<i32, SpEffectParam>,
    effect_displays: BTreeMap<i32, EffectDisplay>,
}

const HERO_FLAGS: [&str; 10] = [
    "allowWylder",
    "allowGuardian",
    "allowIroneye",
    "allowDuchess",
    "allowRaider",
    "allowRevenant",
    "allowRecluse",
    "allowExecutor",
    "allowScholar",
    "allowUndertaker",
];

impl Regulation {
    /// Reads and decodes `regulation.bin` from the game's `Game` folder file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, RegulationError> {
        let path = path.as_ref();
        let raw = std::fs::read(path).map_err(|source| RegulationError::Io {
            path: path.to_owned(),
            source,
        })?;
        Self::from_encrypted(&raw)
    }

    /// Decodes the raw (encrypted) bytes of `regulation.bin`.
    pub fn from_encrypted(raw: &[u8]) -> Result<Self, RegulationError> {
        Self::from_bnd4(&decrypt_to_bnd4(raw)?)
    }

    /// Decodes an already decrypted and decompressed BND4 archive.
    pub fn from_bnd4(bnd: &[u8]) -> Result<Self, RegulationError> {
        let files = bnd4_files(bnd)?;
        let find = |param: &'static str| -> Result<&[u8], RegulationError> {
            files
                .iter()
                .find(|(n, _)| n == param)
                .map(|(_, d)| *d)
                .ok_or(RegulationError::MissingParam(param))
        };
        let mut reg = Regulation::default();

        let l = &EQUIP_ANTIQUE;
        let (color, deep) = (l.slot("relicColor"), l.slot("isDeepRelic"));
        let tables = ["1", "2", "3"].map(|n| l.slot(&format!("attachEffectTableId_{n}")));
        let curses = ["1", "2", "3"].map(|n| l.slot(&format!("attachEffectTableId_curse{n}")));
        for (id, row) in param_rows("EquipParamAntique", find("EquipParamAntique")?, l)? {
            reg.relics.insert(
                id,
                RelicParam {
                    id,
                    color: color.read(row) as u8,
                    is_deep: deep.read(row) != 0,
                    effect_tables: tables.map(|s| s.read(row)),
                    curse_tables: curses.map(|s| s.read(row)),
                },
            );
        }

        let l = &ANTIQUE_STAND;
        let hero = l.slot("heroType");
        let normal = ["1", "2", "3"].map(|n| l.slot(&format!("relicSlot{n}")));
        let deep = ["1", "2", "3"].map(|n| l.slot(&format!("deepRelicSlot{n}")));
        let (unlock, goods) = (l.slot("unlockFlag"), l.slot("goodsId"));
        for (id, row) in param_rows("AntiqueStandParam", find("AntiqueStandParam")?, l)? {
            reg.vessels.insert(
                id,
                VesselParam {
                    id,
                    hero_type: hero.read(row) as i8,
                    normal_colors: normal.map(|s| s.read(row) as i8),
                    deep_colors: deep.map(|s| s.read(row) as i8),
                    unlock_flag: unlock.read(row),
                    goods_id: goods.read(row),
                },
            );
        }

        let l = &ATTACH_EFFECT;
        let passive = ["1", "2", "3"].map(|n| l.slot(&format!("passiveSpEffectId_{n}")));
        let heroes = HERO_FLAGS.map(|n| l.slot(n));
        let s = |n| l.slot(n);
        let (compat, excl, text) = (s("compatibilityId"), s("exclusivityId"), s("attachTextId"));
        let (strongest, lower, debuff) = (
            s("isStrongestEffect"),
            s("isLowerValueStronger"),
            s("isDebuff"),
        );
        let (shown, perm) = (s("displayedModifierValue"), s("permanentSpEffectId"));
        let (ignore_shown, percent) = (
            s("ignoreDisplayedModifierValue"),
            s("displayPercentageSymbol"),
        );
        for (id, row) in param_rows("AttachEffectParam", find("AttachEffectParam")?, l)? {
            reg.effect_displays.insert(
                id,
                EffectDisplay {
                    ignore_displayed_modifier_value: ignore_shown.read(row) != 0,
                    display_percentage_symbol: percent.read(row) != 0,
                },
            );
            reg.effects.insert(
                id,
                EffectParam {
                    id,
                    passive_sp_effect_ids: passive.map(|s| s.read(row)),
                    compatibility_id: compat.read(row),
                    exclusivity_id: excl.read(row),
                    attach_text_id: text.read(row),
                    is_strongest_effect: strongest.read(row) != 0,
                    is_lower_value_stronger: lower.read(row) != 0,
                    is_debuff: debuff.read(row) != 0,
                    displayed_modifier_value: shown.read(row),
                    permanent_sp_effect_id: perm.read(row),
                    allow_heroes: heroes.map(|s| s.read(row) != 0),
                },
            );
        }

        let l = &EFFECT_TABLE;
        let (effect, weight, weight_dlc) = (
            l.slot("attachEffectId"),
            l.slot("chanceWeight"),
            l.slot("chanceWeight_dlc"),
        );
        for (id, row) in param_rows("AttachEffectTableParam", find("AttachEffectTableParam")?, l)? {
            reg.effect_tables
                .entry(id)
                .or_default()
                .push(EffectTableRow {
                    id,
                    attach_effect_id: effect.read(row),
                    chance_weight: weight.read(row) as u16,
                    chance_weight_dlc: weight_dlc.read(row) as i16,
                });
        }

        // Absent in reduced archives; effect values then fall back to 1.0.
        if let Ok(data) = find("SpEffectParam") {
            reg.sp_effects = decode_sp_effects(data)?;
        }
        Ok(reg)
    }

    /// Passive SpEffect by `SpEffectParam` row ID (the IDs in
    /// [`EffectParam::passive_sp_effect_ids`]).
    pub fn sp_effect(&self, id: i32) -> Option<&SpEffectParam> {
        self.sp_effects.get(&id)
    }

    /// A regulation made of the given effects and SpEffect rows, for tests.
    #[cfg(test)]
    pub(crate) fn for_tests(
        effects: Vec<EffectParam>,
        sp_effects: BTreeMap<i32, SpEffectParam>,
    ) -> Self {
        Regulation {
            effects: effects.into_iter().map(|e| (e.id, e)).collect(),
            sp_effects,
            ..Regulation::default()
        }
    }

    /// A regulation made of the given relic, vessel and effect rows, for
    /// callers that need a small hand-made game database.
    pub fn from_rows(
        relics: Vec<RelicParam>,
        vessels: Vec<VesselParam>,
        effects: Vec<EffectParam>,
    ) -> Self {
        Regulation {
            relics: relics.into_iter().map(|r| (r.id, r)).collect(),
            vessels: vessels.into_iter().map(|v| (v.id, v)).collect(),
            effects: effects.into_iter().map(|e| (e.id, e)).collect(),
            ..Regulation::default()
        }
    }

    /// Sets the display flags of an effect, for tests.
    #[cfg(test)]
    pub(crate) fn set_effect_display_for_tests(&mut self, id: i32, ignore: bool, percent: bool) {
        self.effect_displays.insert(
            id,
            EffectDisplay {
                ignore_displayed_modifier_value: ignore,
                display_percentage_symbol: percent,
            },
        );
    }

    /// Display flags of an effect by `AttachEffectParam` row ID.
    pub fn effect_display(&self, id: i32) -> Option<EffectDisplay> {
        self.effect_displays.get(&id).copied()
    }

    /// Relic type by `EquipParamAntique` row ID.
    pub fn relic(&self, id: i32) -> Option<&RelicParam> {
        self.relics.get(&id)
    }

    /// All relic types, by ascending ID.
    pub fn relics(&self) -> impl Iterator<Item = &RelicParam> {
        self.relics.values()
    }

    /// Vessel by `AntiqueStandParam` row ID.
    pub fn vessel(&self, id: i32) -> Option<&VesselParam> {
        self.vessels.get(&id)
    }

    /// All vessels, by ascending ID.
    pub fn vessels(&self) -> impl Iterator<Item = &VesselParam> {
        self.vessels.values()
    }

    /// Effect by `AttachEffectParam` row ID.
    pub fn effect(&self, id: i32) -> Option<&EffectParam> {
        self.effects.get(&id)
    }

    /// All effects, by ascending ID.
    pub fn effects(&self) -> impl Iterator<Item = &EffectParam> {
        self.effects.values()
    }

    /// Rows of the `AttachEffectTableParam` table `id`, in file order. A table
    /// is the set of rows sharing one row ID (the ID is not unique in the
    /// param); a relic's table ID (from [`RelicParam::effect_tables`] /
    /// [`RelicParam::curse_tables`]) names it. Empty when no row has that ID
    /// and for negative IDs ("no effect").
    pub fn effect_table(&self, id: i32) -> &[EffectTableRow] {
        self.effect_tables.get(&id).map_or(&[], Vec::as_slice)
    }

    /// All `AttachEffectTableParam` rows, by ascending table ID, file order
    /// within a table.
    pub fn effect_table_rows(&self) -> impl Iterator<Item = &EffectTableRow> {
        self.effect_tables.values().flatten()
    }
}

// ---------------------------------------------------------------------------
// Container decoding
// ---------------------------------------------------------------------------

fn decrypt_to_bnd4(raw: &[u8]) -> Result<Vec<u8>, RegulationError> {
    if raw.len() < 32 || !(raw.len() - 16).is_multiple_of(16) {
        return fmt_err("regulation.bin has an invalid encrypted size");
    }
    let (iv, body) = raw.split_at(16);
    let mut plain = body.to_vec();
    cbc::Decryptor::<Aes256>::new(&REGULATION_KEY.into(), iv.into())
        .decrypt_padded_mut::<NoPadding>(&mut plain)
        .map_err(|e| RegulationError::Format(format!("decryption failed: {e}")))?;
    dcx_zstd(&plain)
}

fn be_u32(b: &[u8], o: usize) -> Option<usize> {
    Some(u32::from_be_bytes(b.get(o..o + 4)?.try_into().ok()?) as usize)
}

/// Unwraps a DCX container compressed with zstd.
fn dcx_zstd(data: &[u8]) -> Result<Vec<u8>, RegulationError> {
    if data.get(..4) != Some(b"DCX\0") {
        return fmt_err("not a DCX container (wrong key?)");
    }
    // Header (big endian): 0x08 DCS offset (sizes), 0x0c DCP offset (codec),
    // 0x14 start of the compressed stream.
    let (Some(dcs), Some(dcp), Some(start)) =
        (be_u32(data, 0x08), be_u32(data, 0x0c), be_u32(data, 0x14))
    else {
        return fmt_err("truncated DCX header");
    };
    if data.get(dcp + 4..dcp + 8) != Some(b"ZSTD") {
        return fmt_err("DCX is not zstd compressed");
    }
    let (Some(unc), Some(comp)) = (be_u32(data, dcs + 4), be_u32(data, dcs + 8)) else {
        return fmt_err("truncated DCX sizes");
    };
    let Some(stream) = data.get(start..start + comp) else {
        return fmt_err("DCX stream out of bounds");
    };
    let out = zstd::stream::decode_all(stream)
        .map_err(|e| RegulationError::Format(format!("zstd: {e}")))?;
    if out.len() != unc {
        return fmt_err("DCX size mismatch");
    }
    Ok(out)
}

/// Lists `(base file name without extension, bytes)` of a BND4 archive.
fn bnd4_files(b: &[u8]) -> Result<Vec<(String, &[u8])>, RegulationError> {
    const IDS: u8 = 0x02;
    const NAMES: u8 = 0x04 | 0x08;
    const LONG_OFFSETS: u8 = 0x10;
    const COMPRESSED: u8 = 0x20;
    if b.get(..4) != Some(b"BND4") {
        return fmt_err("not a BND4 archive");
    }
    let trunc = || RegulationError::Format("truncated BND4".into());
    let count = le_i32(b, 0x0c).ok_or_else(trunc)? as usize;
    let header_size = le_i64(b, 0x10).ok_or_else(trunc)? as usize;
    let entry_size = le_i64(b, 0x20).ok_or_else(trunc)? as usize;
    let unicode = *b.get(0x30).ok_or_else(trunc)? != 0;
    // With the bit-big-endian flag (byte 0x0a) the format bits are stored reversed.
    let format = *b.get(0x31).ok_or_else(trunc)?;
    let format = if *b.get(0x0a).ok_or_else(trunc)? != 0 {
        format.reverse_bits()
    } else {
        format
    };
    if format & NAMES == 0 {
        return fmt_err("BND4 without file names");
    }
    let mut files = Vec::with_capacity(count);
    for i in 0..count {
        let e = header_size + i * entry_size;
        let mut o = e + 8;
        let size = le_i64(b, o).ok_or_else(trunc)? as usize;
        o += 8;
        if format & COMPRESSED != 0 {
            o += 8; // uncompressed size; compressed entries are not used here
        }
        let data_off = if format & LONG_OFFSETS != 0 {
            let v = le_i64(b, o).ok_or_else(trunc)? as usize;
            o += 8;
            v
        } else {
            let v = le_i32(b, o).ok_or_else(trunc)? as usize;
            o += 4;
            v
        };
        if format & IDS != 0 {
            o += 4;
        }
        let name_off = le_i32(b, o).ok_or_else(trunc)? as usize;
        let name = read_name(b, name_off, unicode).ok_or_else(trunc)?;
        let data = b.get(data_off..data_off + size).ok_or_else(trunc)?;
        files.push((name, data));
    }
    Ok(files)
}

/// Reads a zero-terminated path and returns its file stem.
fn read_name(b: &[u8], off: usize, unicode: bool) -> Option<String> {
    let path = if unicode {
        let units: Vec<u16> = b
            .get(off..)?
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|u| *u != 0)
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        let tail = b.get(off..)?;
        let end = tail.iter().position(|c| *c == 0)?;
        String::from_utf8_lossy(&tail[..end]).into_owned()
    };
    let file = path.rsplit(['\\', '/']).next()?;
    Some(file.split('.').next()?.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_sizes_match_game_row_sizes() {
        assert_eq!(ATTACH_EFFECT.size(), 68);
        assert_eq!(ANTIQUE_STAND.size(), 24);
        assert_eq!(EQUIP_ANTIQUE.size(), 48);
        assert_eq!(EFFECT_TABLE.size(), 12);
        assert_eq!(ANTIQUE_STAND.mandatory_size(), 20);
        assert_eq!(ATTACH_EFFECT.mandatory_size(), 64);
    }

    #[test]
    fn bitfields_pack_lsb_first_across_bytes() {
        let l = &ATTACH_EFFECT;
        assert_eq!(l.slot("compatibilityId").offset, 24);
        let strongest = l.slot("isStrongestEffect");
        assert_eq!((strongest.offset, strongest.bit), (32, 2));
        assert_eq!(l.slot("isLowerValueStronger").offset, 34);
        let wylder = l.slot("allowWylder");
        let executor = l.slot("allowExecutor");
        let scholar = l.slot("allowScholar");
        let undertaker = l.slot("allowUndertaker");
        assert_eq!((wylder.offset, wylder.bit), (37, 0));
        assert_eq!((executor.offset, executor.bit), (37, 7));
        assert_eq!((scholar.offset, scholar.bit), (38, 0));
        assert_eq!((undertaker.offset, undertaker.bit), (38, 1));
        assert_eq!(l.slot("exclusivityId").offset, 60);
        assert_eq!(EQUIP_ANTIQUE.slot("isDeepRelic").offset, 7);
        assert_eq!(ANTIQUE_STAND.slot("deepRelicSlot1").offset, 20);
    }

    /// Builds a PARAM file with 24-byte row-table entries at 0x40.
    fn param(rows: &[(i32, Vec<u8>)]) -> Vec<u8> {
        let size = rows[0].1.len();
        let data_start = ROW_TABLE + rows.len() * ROW_ENTRY;
        let mut out = vec![0u8; data_start];
        out[0x0a..0x0c].copy_from_slice(&(rows.len() as u16).to_le_bytes());
        for (i, (id, _)) in rows.iter().enumerate() {
            let o = ROW_TABLE + i * ROW_ENTRY;
            out[o..o + 4].copy_from_slice(&id.to_le_bytes());
            let off = (data_start + i * size) as i64;
            out[o + 8..o + 16].copy_from_slice(&off.to_le_bytes());
        }
        for (_, row) in rows {
            out.extend_from_slice(row);
        }
        out
    }

    /// Builds a minimal unicode BND4 with names, ids, 32-bit offsets.
    fn bnd4(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let entry_size = 0x24usize;
        let table_end = 0x40 + files.len() * entry_size;
        let mut names = Vec::new();
        let mut name_offs = Vec::new();
        for (n, _) in files {
            name_offs.push(table_end + names.len());
            for u in format!("N:\\regulation\\{n}.param").encode_utf16() {
                names.extend_from_slice(&u.to_le_bytes());
            }
            names.extend_from_slice(&[0, 0]);
        }
        let mut data_off = (table_end + names.len()).next_multiple_of(16);
        let mut out = vec![0u8; 0x40];
        out[..4].copy_from_slice(b"BND4");
        out[0x0c..0x10].copy_from_slice(&(files.len() as i32).to_le_bytes());
        out[0x10..0x18].copy_from_slice(&0x40i64.to_le_bytes());
        out[0x20..0x28].copy_from_slice(&(entry_size as i64).to_le_bytes());
        out[0x30] = 1;
        out[0x0a] = 1;
        out[0x31] = 0x2Eu8.reverse_bits();
        let mut datas = Vec::new();
        for (i, (_, d)) in files.iter().enumerate() {
            let mut e = vec![0u8; entry_size];
            e[0] = 0x40;
            e[4..8].copy_from_slice(&(-1i32).to_le_bytes());
            e[8..16].copy_from_slice(&(d.len() as i64).to_le_bytes());
            e[16..24].copy_from_slice(&(d.len() as i64).to_le_bytes());
            e[24..28].copy_from_slice(&(data_off as i32).to_le_bytes());
            e[28..32].copy_from_slice(&(i as i32).to_le_bytes());
            e[32..36].copy_from_slice(&(name_offs[i] as i32).to_le_bytes());
            out.extend_from_slice(&e);
            datas.extend_from_slice(d);
            data_off += d.len();
        }
        out.extend_from_slice(&names);
        out.resize(out.len().next_multiple_of(16), 0);
        out.extend_from_slice(&datas);
        out
    }

    fn put(row: &mut [u8], off: usize, v: i32) {
        row[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn synthetic() -> Vec<u8> {
        let mut effect = vec![0u8; 68];
        put(&mut effect, 12, 111);
        put(&mut effect, 24, 7);
        put(&mut effect, 28, 4242);
        effect[32] = 0b0000_0100; // isStrongestEffect
        effect[34] = 1;
        effect[37] = 0b1000_0001; // Wylder + Executor
        effect[38] = 0b0000_0010; // Undertaker
        put(&mut effect, 60, 99);
        put(&mut effect, 64, 555);
        let mut effect2 = vec![0u8; 68];
        effect2[37] = 0b0000_0010;

        let mut stand = vec![0u8; 24];
        stand[8..12].copy_from_slice(&[1, 0, 2, 4]);
        put(&mut stand, 12, 1234);
        put(&mut stand, 16, 5678);
        stand[20..23].copy_from_slice(&[0, 1, 3]);

        let mut relic = vec![0u8; 48];
        relic[4] = 3;
        relic[7] = 0b0000_0001;
        for (i, v) in [10, 20, 30].into_iter().enumerate() {
            put(&mut relic, 16 + 4 * i, v);
        }
        for (i, v) in [-1, 41, 42].into_iter().enumerate() {
            put(&mut relic, 32 + 4 * i, v);
        }

        let mut t1 = vec![0u8; 12];
        put(&mut t1, 4, 111);
        t1[8..10].copy_from_slice(&300u16.to_le_bytes());
        t1[10..12].copy_from_slice(&(-1i16).to_le_bytes());
        let mut t2 = vec![0u8; 12];
        put(&mut t2, 4, 222);
        let mut t3 = vec![0u8; 12];
        put(&mut t3, 4, 333);
        t3[8..10].copy_from_slice(&5u16.to_le_bytes());

        bnd4(&[
            ("AttachEffectParam", param(&[(111, effect), (222, effect2)])),
            ("AntiqueStandParam", param(&[(1000, stand)])),
            ("EquipParamAntique", param(&[(2000, relic)])),
            (
                "AttachEffectTableParam",
                param(&[(10, t1), (10, t3), (11, t2)]),
            ),
        ])
    }

    #[test]
    fn decodes_synthetic_params() {
        let reg = Regulation::from_bnd4(&synthetic()).unwrap();

        let e = reg.effect(111).unwrap();
        assert_eq!(e.passive_sp_effect_ids, [111, 0, 0]);
        assert_eq!(e.compatibility_id, 7);
        assert_eq!(e.attach_text_id, 4242);
        assert_eq!(e.exclusivity_id, 99);
        assert_eq!(e.permanent_sp_effect_id, 555);
        assert!(e.is_strongest_effect && e.is_lower_value_stronger && !e.is_debuff);
        assert!(e.allows_hero(1) && e.allows_hero(8) && e.allows_hero(10));
        assert!(!e.allows_hero(2) && !e.allows_hero(9) && !e.allows_hero(0) && !e.allows_hero(11));
        let e2 = reg.effect(222).unwrap();
        assert!(e2.allows_hero(2) && !e2.allows_hero(1) && !e2.is_strongest_effect);

        let v = reg.vessel(1000).unwrap();
        assert_eq!(v.hero_type, 1);
        assert_eq!(v.normal_colors, [0, 2, 4]);
        assert_eq!(v.deep_colors, [0, 1, 3]);
        assert_eq!((v.unlock_flag, v.goods_id), (1234, 5678));

        let r = reg.relic(2000).unwrap();
        assert_eq!((r.color, r.is_deep), (3, true));
        assert_eq!(r.effect_tables, [10, 20, 30]);
        assert_eq!(r.curse_tables, [-1, 41, 42]);

        let table = reg.effect_table(10);
        assert_eq!(table.len(), 2);
        assert_eq!(table[0].attach_effect_id, 111);
        assert_eq!(table[0].chance_weight, 300);
        assert_eq!(table[0].chance_weight_dlc, -1);
        assert_eq!(table[1].attach_effect_id, 333);
        assert_eq!(reg.effect_table(11)[0].attach_effect_id, 222);
        assert!(reg.effect_table(5).is_empty());
        assert_eq!(reg.effect_table_rows().count(), 3);
    }

    #[test]
    fn short_rows_default_optional_fields() {
        let mut stand = vec![0u8; 20];
        stand[8..12].copy_from_slice(&[2, 1, 1, 1]);
        let mut files = bnd4(&[("AntiqueStandParam", param(&[(1, stand)]))]);
        // Only the vessel table is present; other params must be reported missing.
        assert!(matches!(
            Regulation::from_bnd4(&files),
            Err(RegulationError::MissingParam("EquipParamAntique"))
        ));
        files.truncate(10);
        assert!(Regulation::from_bnd4(&files).is_err());
    }

    #[test]
    fn rejects_garbage_container() {
        assert!(Regulation::from_encrypted(&[0u8; 64]).is_err());
        assert!(Regulation::from_encrypted(&[0u8; 7]).is_err());
    }

    #[test]
    fn real_install_vessel_colours() {
        let Some(dir) = std::env::var_os("NR_GAME_DIR") else {
            return;
        };
        let reg = Regulation::open(Path::new(&dir).join("regulation.bin")).unwrap();
        assert!(reg.relics().count() > 100);
        assert!(reg.effects().count() > 300);
        // Wylder's Chalice: normal [0,2,4], deep [0,1,3].
        assert!(
            reg.vessels().any(|v| v.hero_type == 1
                && v.normal_colors == [0, 2, 4]
                && v.deep_colors == [0, 1, 3]),
            "Wylder's Chalice not found"
        );
        // Tables of relic types have rows (a few IDs are dangling, see ADR 0010)
        // and nearly all rows name an existing effect.
        let (mut total, mut found) = (0, 0);
        for t in reg
            .relics()
            .flat_map(|r| r.effect_tables)
            .filter(|t| *t >= 0)
        {
            total += 1;
            found += usize::from(!reg.effect_table(t).is_empty());
        }
        assert!(found * 100 >= total * 90, "{found}/{total} tables resolved");
        let rows = reg.effect_table_rows().count();
        let resolved = reg
            .effect_table_rows()
            .filter(|r| reg.effect(r.attach_effect_id).is_some())
            .count();
        assert!(
            rows > 10_000 && resolved * 100 >= rows * 95,
            "{resolved}/{rows} rows resolve"
        );
        assert!(reg.relics().any(|r| r.is_deep && r.curse_tables[0] >= 0));
    }
}
