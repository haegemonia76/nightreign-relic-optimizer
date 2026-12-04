//! Profile entry (0-9 of a save file): relics, hero loadouts and presets.
//!
//! Works on one *decrypted* Profile entry (see ADR 0002). Item states have a
//! variable size, so the tail of the entry (player name, item entries, loadout
//! chunk) is located by walking them. Parsing never panics; every read is
//! bounds checked.

use std::collections::HashMap;
use thiserror::Error;

/// Magic of a Profile entry (`u32` at offset 0).
pub const PROFILE_MAGIC: u32 = 0x0010_0010;
/// Offset of the first item state.
const STATES_START: usize = 0x14;
/// Number of item state slots.
const STATE_SLOTS: usize = 5120;
/// Offset of the player name from the end of the item states.
const NAME_FROM_STATES_END: usize = 0x94;
/// Player name length in UTF-16 units.
const NAME_UNITS: usize = 16;
/// Offset of the murk counter from the player name.
const MURK_FROM_NAME: usize = 52;
/// Offset of the item entry count from the player name.
const ENTRIES_FROM_NAME: usize = 0x5B8;
/// Number of item entries and their size in bytes.
const ENTRY_COUNT: usize = 3065;
const ENTRY_SIZE: usize = 14;
/// Offset of the loadout chunk from the end of the item entries.
const LOADOUT_FROM_ENTRIES_END: usize = 0x21A;
/// Loadout chunk identifier and supported version.
const LOADOUT_ID: u16 = 0x00C2;
const LOADOUT_VERSION: u16 = 3;
/// Chunk header: id, version, payload size (before the payload).
const CHUNK_HEADER: usize = 8;
/// Fixed counts header at the start of the payload.
const COUNTS_HEADER: usize = 12;
const VESSEL_SIZE: usize = 28;
const HERO_HEADER: usize = 8;
/// Size of one preset.
pub const PRESET_SIZE: usize = 80;
const PRESET_NAME_UNITS: usize = 18;
const NONE_ID: u32 = 0xFFFF_FFFF;
/// Relic slots in a vessel or preset: 0-2 normal, 3-5 deep.
pub const RELIC_SLOTS: usize = 6;
/// Real item ids from this value on are deep relics.
pub const DEEP_RELIC_MIN_ID: u32 = 2_000_000;
/// Item entry handle type of goods (`0xB000_0000`); the low 24 bits are the
/// `EquipParamGoods` id.
const GOODS_HANDLE_TYPE: u32 = 0xB000_0000;
/// Offset of the event flag block `60000..=60999` from the end of the loadout
/// chunk payload. Found empirically, see [`Profile::event_flag`].
const FLAG_BLOCK_FROM_LOADOUT_END: usize = 128_522;
/// First event flag of the decoded block and the number of flags in it.
pub const FLAG_BLOCK_BASE: u32 = 60_000;
const FLAG_BLOCK_FLAGS: u32 = 1000;
/// Bytes of the flag block (one bit per flag).
const FLAG_BLOCK_BYTES: usize = 125;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProfileError {
    /// Unpopulated Profile entry (valid header, no content).
    #[error("profile entry is empty")]
    Empty,
    #[error("bad profile magic {0:#010x}")]
    BadMagic(u32),
    #[error("profile truncated while reading {0}")]
    Truncated(&'static str),
    #[error("unknown item type {0:#x} at offset {1:#x}")]
    UnknownItemType(u32, usize),
    #[error("invalid loadout chunk: {0}")]
    BadLoadout(&'static str),
}

/// A relic owned by the player.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relic {
    pub ga_handle: u32,
    /// `EquipParamAntique` row id (`item_id & 0x00FFFFFF`).
    pub real_item_id: u32,
    pub is_deep: bool,
    /// `AttachEffectParam` ids, `None` when the slot is empty.
    pub effects: [Option<u32>; 3],
    /// Curse ids (deep relics), `None` when the slot is empty.
    pub curses: [Option<u32>; 3],
    /// Offset of the 80-byte item state in the entry.
    pub state_offset: usize,
}

/// A vessel with its six relic handles (0 = empty slot).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vessel {
    pub vessel_id: u32,
    pub relics: [u32; RELIC_SLOTS],
}

/// A saved preset (a free slot has `valid == false`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub index: usize,
    pub valid: bool,
    pub hero_id: u8,
    /// Recency counter, 0 = newest.
    pub counter: u8,
    pub name: String,
    pub vessel_id: u32,
    pub relics: [u32; RELIC_SLOTS],
    pub filetime: u64,
    /// Offset of the 80-byte preset in the entry.
    pub offset: usize,
}

/// One hero block of the loadout chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeroLoadout {
    /// 1-10: Wylder, Guardian, Ironeye, Duchess, Raider, Revenant, Recluse,
    /// Executor, Scholar, Undertaker.
    pub hero_type: u8,
    /// Index of the current preset, `None` when unset.
    pub cur_preset_idx: Option<u8>,
    pub cur_vessel_id: u32,
    /// Vessels shared by all heroes.
    pub universal_vessels: Vec<Vessel>,
    /// The hero's own vessels.
    pub hero_vessels: Vec<Vessel>,
}

impl HeroLoadout {
    /// All vessels of the hero: universal then own.
    pub fn vessels(&self) -> impl Iterator<Item = &Vessel> {
        self.universal_vessels.iter().chain(&self.hero_vessels)
    }
}

/// Location of the loadout chunk inside the entry, for writing presets later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadoutLayout {
    /// Offset of the chunk (its id field).
    pub chunk_offset: usize,
    /// Payload size declared in the chunk header (capacity of the chunk).
    pub payload_size: usize,
    /// Offset of the first preset.
    pub presets_offset: usize,
    pub preset_count: usize,
}

impl LoadoutLayout {
    /// Offset of the payload (just after the chunk header).
    pub fn payload_offset(&self) -> usize {
        self.chunk_offset + CHUNK_HEADER
    }
    /// Offset one past the last payload byte.
    pub fn payload_end(&self) -> usize {
        self.payload_offset() + self.payload_size
    }
    /// Bytes of the payload actually used (counts header, vessels, padding, presets).
    pub fn used_payload(&self) -> usize {
        self.presets_offset + self.preset_count * PRESET_SIZE - self.payload_offset()
    }
    /// Offset of preset `index`, `None` when out of range.
    pub fn preset_offset(&self, index: usize) -> Option<usize> {
        (index < self.preset_count).then(|| self.presets_offset + index * PRESET_SIZE)
    }
}

/// Whether the player owns something, as far as the save tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ownership {
    /// The save shows the player owns it.
    Owned,
    /// The save shows the player does not own it.
    NotOwned,
    /// The save does not say reliably; callers should not assume either way.
    Unknown,
}

/// What it takes to unlock one vessel, from the game's `AntiqueStandParam`
/// (kept as plain numbers so this module does not depend on the regulation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VesselUnlock {
    pub vessel_id: u32,
    /// Event flag that unlocks the vessel; `0` for vessels owned from the start.
    pub unlock_flag: u32,
    /// Goods id of the vessel item.
    pub goods_id: u32,
}

/// Raw ownership evidence read from a Profile entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnershipData {
    /// Event flags `60000..=60999`, one bit per flag, MSB first within a byte;
    /// `None` when the block lies outside the entry.
    pub flag_block: Option<[u8; FLAG_BLOCK_BYTES]>,
    /// `EquipParamGoods` ids present in the item entries, sorted.
    pub goods: Vec<u32>,
}

/// A parsed Profile entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub player_name: String,
    pub murk: u32,
    pub relics: Vec<Relic>,
    pub heroes: Vec<HeroLoadout>,
    /// All presets of the chunk, free slots included.
    pub presets: Vec<Preset>,
    pub layout: LoadoutLayout,
    /// Offset of the player name in the entry.
    pub name_offset: usize,
    /// Evidence for [`Profile::vessel_ownership`].
    pub ownership: OwnershipData,
}

struct Reader<'a> {
    b: &'a [u8],
}

impl Reader<'_> {
    fn u8(&self, off: usize, what: &'static str) -> Result<u8, ProfileError> {
        self.b
            .get(off)
            .copied()
            .ok_or(ProfileError::Truncated(what))
    }
    fn u16(&self, off: usize, what: &'static str) -> Result<u16, ProfileError> {
        self.slice(off, 2, what)
            .map(|s| u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&self, off: usize, what: &'static str) -> Result<u32, ProfileError> {
        self.slice(off, 4, what)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn slice(&self, off: usize, len: usize, what: &'static str) -> Result<&[u8], ProfileError> {
        off.checked_add(len)
            .and_then(|end| self.b.get(off..end))
            .ok_or(ProfileError::Truncated(what))
    }
    fn utf16(&self, off: usize, units: usize, what: &'static str) -> Result<String, ProfileError> {
        let raw = self.slice(off, units * 2, what)?;
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        Ok(String::from_utf16_lossy(&units))
    }
    fn vessel(&self, off: usize) -> Result<Vessel, ProfileError> {
        let vessel_id = self.u32(off, "vessel")?;
        let mut relics = [0; RELIC_SLOTS];
        for (i, r) in relics.iter_mut().enumerate() {
            *r = self.u32(off + 4 + i * 4, "vessel relics")?;
        }
        Ok(Vessel { vessel_id, relics })
    }
    fn handles(&self, off: usize) -> Result<[u32; RELIC_SLOTS], ProfileError> {
        let mut relics = [0; RELIC_SLOTS];
        for (i, r) in relics.iter_mut().enumerate() {
            *r = self.u32(off + i * 4, "preset relics")?;
        }
        Ok(relics)
    }
    fn opt(&self, off: usize, what: &'static str) -> Result<Option<u32>, ProfileError> {
        Ok(Some(self.u32(off, what)?).filter(|&v| v != NONE_ID))
    }
}

fn state_size(handle: u32, off: usize) -> Result<usize, ProfileError> {
    if handle == 0 {
        return Ok(8);
    }
    match handle & 0xF000_0000 {
        0x8000_0000 => Ok(88),
        0x9000_0000 => Ok(16),
        0xB000_0000 => Ok(8),
        0xC000_0000 => Ok(80),
        t => Err(ProfileError::UnknownItemType(t, off)),
    }
}

impl Profile {
    /// Parse a decrypted Profile entry. Unpopulated entries give
    /// [`ProfileError::Empty`].
    pub fn parse(data: &[u8]) -> Result<Profile, ProfileError> {
        let r = Reader { b: data };
        let magic = r.u32(0, "magic")?;
        if magic != PROFILE_MAGIC {
            return Err(ProfileError::BadMagic(magic));
        }
        if r.u32(4, "size")? == 0 {
            return Err(ProfileError::Empty);
        }

        // Item states.
        let mut relics = Vec::new();
        let mut cur = STATES_START;
        for _ in 0..STATE_SLOTS {
            let handle = r.u32(cur, "item state")?;
            let size = state_size(handle, cur)?;
            if handle != 0 && handle & 0xF000_0000 == 0xC000_0000 {
                r.slice(cur, size, "relic state")?;
                let item_id = r.u32(cur + 4, "relic item id")?;
                let real = item_id & 0x00FF_FFFF;
                relics.push(Relic {
                    ga_handle: handle,
                    real_item_id: real,
                    is_deep: real >= DEEP_RELIC_MIN_ID,
                    effects: [
                        r.opt(cur + 0x10, "relic effects")?,
                        r.opt(cur + 0x14, "relic effects")?,
                        r.opt(cur + 0x18, "relic effects")?,
                    ],
                    curses: [
                        r.opt(cur + 0x38, "relic curses")?,
                        r.opt(cur + 0x3C, "relic curses")?,
                        r.opt(cur + 0x40, "relic curses")?,
                    ],
                    state_offset: cur,
                });
            } else {
                r.slice(cur, size, "item state")?;
            }
            cur += size;
        }

        // Player block and item entries.
        let name_offset = cur + NAME_FROM_STATES_END;
        let player_name = r.utf16(name_offset, NAME_UNITS, "player name")?;
        let murk = r.u32(name_offset + MURK_FROM_NAME, "murk")?;
        let entries_start = name_offset + ENTRIES_FROM_NAME + 4;
        let entries_end = entries_start + ENTRY_COUNT * ENTRY_SIZE;
        r.slice(entries_start, ENTRY_COUNT * ENTRY_SIZE, "item entries")?;
        let mut goods = Vec::new();
        for i in 0..ENTRY_COUNT {
            let handle = r.u32(entries_start + i * ENTRY_SIZE, "item entry")?;
            if handle & 0xF000_0000 == GOODS_HANDLE_TYPE {
                goods.push(handle & 0x00FF_FFFF);
            }
        }
        goods.sort_unstable();
        goods.dedup();

        // Loadout chunk.
        let chunk_offset = entries_end + LOADOUT_FROM_ENTRIES_END;
        if r.u16(chunk_offset, "loadout id")? != LOADOUT_ID {
            return Err(ProfileError::BadLoadout("unexpected chunk id"));
        }
        if r.u16(chunk_offset + 2, "loadout version")? != LOADOUT_VERSION {
            return Err(ProfileError::BadLoadout("unsupported chunk version"));
        }
        let payload_size = r.u32(chunk_offset + 4, "loadout size")? as usize;
        let payload = chunk_offset + CHUNK_HEADER;
        r.slice(payload, payload_size, "loadout payload")?;
        let hero_count = r.u16(payload + 2, "hero count")? as usize;
        let universal = r.u16(payload + 4, "universal count")? as usize;
        let hero_vessel_count = r.u16(payload + 6, "hero vessel count")? as usize;
        let preset_count = r.u16(payload + 8, "preset count")? as usize;

        let hero_block = HERO_HEADER + universal * VESSEL_SIZE;
        let heroes_at = payload + COUNTS_HEADER;
        let hero_vessels_at = heroes_at + hero_count * hero_block;
        let hero_vessels_end = hero_vessels_at + hero_vessel_count * VESSEL_SIZE;
        let presets_offset = payload + (hero_vessels_end - payload).next_multiple_of(8);
        let layout = LoadoutLayout {
            chunk_offset,
            payload_size,
            presets_offset,
            preset_count,
        };
        if layout.presets_offset + preset_count * PRESET_SIZE > layout.payload_end() {
            return Err(ProfileError::BadLoadout("payload smaller than contents"));
        }
        let per_hero = hero_vessel_count.checked_div(hero_count).unwrap_or(0);

        let flags_at = layout.payload_end() + FLAG_BLOCK_FROM_LOADOUT_END;
        let flag_block = data
            .get(flags_at..flags_at + FLAG_BLOCK_BYTES)
            .map(|b| <[u8; FLAG_BLOCK_BYTES]>::try_from(b).expect("slice has the block length"));

        let mut heroes = Vec::with_capacity(hero_count);
        for h in 0..hero_count {
            let base = heroes_at + h * hero_block;
            let mut universal_vessels = Vec::with_capacity(universal);
            for v in 0..universal {
                universal_vessels.push(r.vessel(base + HERO_HEADER + v * VESSEL_SIZE)?);
            }
            let mut hero_vessels = Vec::with_capacity(per_hero);
            for v in 0..per_hero {
                hero_vessels.push(r.vessel(hero_vessels_at + (h * per_hero + v) * VESSEL_SIZE)?);
            }
            heroes.push(HeroLoadout {
                hero_type: r.u8(base, "hero type")?,
                cur_preset_idx: Some(r.u8(base + 1, "preset idx")?).filter(|&i| i != 0xFF),
                cur_vessel_id: r.u32(base + 4, "current vessel")?,
                universal_vessels,
                hero_vessels,
            });
        }

        let mut presets = Vec::with_capacity(preset_count);
        for index in 0..preset_count {
            let offset = presets_offset + index * PRESET_SIZE;
            let lo = r.u32(offset + 0x48, "preset time")? as u64;
            let hi = r.u32(offset + 0x4C, "preset time")? as u64;
            presets.push(Preset {
                index,
                valid: r.u8(offset, "preset")? == 1,
                hero_id: r.u8(offset + 1, "preset")?,
                counter: r.u8(offset + 3, "preset")?,
                name: r.utf16(offset + 4, PRESET_NAME_UNITS, "preset name")?,
                vessel_id: r.u32(offset + 0x2C, "preset vessel")?,
                relics: r.handles(offset + 0x30)?,
                filetime: lo | hi << 32,
                offset,
            });
        }

        Ok(Profile {
            player_name,
            murk,
            relics,
            heroes,
            presets,
            layout,
            name_offset,
            ownership: OwnershipData { flag_block, goods },
        })
    }

    /// State of event flag `flag`, `None` when it is outside the decoded block
    /// `60000..=60999` or the block is absent.
    ///
    /// Layout (derived from two real saves, see [`Profile::vessel_ownership`]):
    /// the block starts 128522 bytes after the end of
    /// the loadout chunk payload, holds 1000 flags in 125 bytes, and flag
    /// `base + n` is bit `7 - n % 8` (MSB first) of byte `n / 8`. Other flag
    /// ranges are stored elsewhere in the game's flag array and are not decoded.
    pub fn event_flag(&self, flag: u32) -> Option<bool> {
        let n = flag
            .checked_sub(FLAG_BLOCK_BASE)
            .filter(|&n| n < FLAG_BLOCK_FLAGS)?;
        let block = self.ownership.flag_block.as_ref()?;
        Some(block[(n >> 3) as usize] & (0x80 >> (n & 7)) != 0)
    }

    /// Ownership of each vessel in `vessels`, keyed by vessel id.
    ///
    /// Rules, in order, per vessel:
    ///
    /// 1. `unlock_flag == 0`: the vessel is a hero's starting vessel (x000):
    ///    [`Ownership::Owned`]. These have no item in the save.
    /// 2. The unlock flag is in the decoded block and the block is *trusted*
    ///    (see below): flag set is `Owned`, flag clear is `NotOwned`.
    /// 3. Otherwise the vessel's goods item present in the item entries is
    ///    `Owned`; absent goods cannot show non-ownership, so `Unknown`.
    ///
    /// The flag block sits at a fixed distance after the loadout chunk, which
    /// held on both reference saves. To avoid trusting a misplaced block, it is
    /// trusted only if it agrees with the goods: at least one vessel with
    /// goods has its flag set and none has its flag clear. A vessel whose flag
    /// is clear while its goods are present never reports `NotOwned`.
    ///
    /// Evidence (reference saves, 74 `AntiqueStandParam` rows, 10 starting
    /// vessels): for the 64 other vessels, flag state equals goods presence
    /// exactly in both saves. In the older `.sl2` 16 vessels have neither
    /// flag nor goods (hero 5-8 vessels x005/x006, hero 9/10 x003-x006), in
    /// the current `.co2` all 64 have both; no vessel in any loadout is
    /// `NotOwned`.
    pub fn vessel_ownership(&self, vessels: &[VesselUnlock]) -> HashMap<u32, Ownership> {
        let has_goods = |g: u32| self.ownership.goods.binary_search(&g).is_ok();
        let (mut agree, mut conflict) = (0, 0);
        for v in vessels.iter().filter(|v| v.unlock_flag != 0) {
            match (self.event_flag(v.unlock_flag), has_goods(v.goods_id)) {
                (Some(true), true) => agree += 1,
                (Some(false), true) => conflict += 1,
                _ => {}
            }
        }
        let flags_trusted = agree > 0 && conflict == 0;
        vessels
            .iter()
            .map(|v| {
                let state = if v.unlock_flag == 0 {
                    Ownership::Owned
                } else {
                    match self.event_flag(v.unlock_flag).filter(|_| flags_trusted) {
                        Some(true) => Ownership::Owned,
                        Some(false) if !has_goods(v.goods_id) => Ownership::NotOwned,
                        None if has_goods(v.goods_id) => Ownership::Owned,
                        _ => Ownership::Unknown,
                    }
                };
                (v.vessel_id, state)
            })
            .collect()
    }

    /// Look up an owned relic by handle.
    pub fn relic(&self, ga_handle: u32) -> Option<&Relic> {
        self.relics.iter().find(|r| r.ga_handle == ga_handle)
    }

    /// Hero block for a `hero_type` (1-10).
    pub fn hero(&self, hero_type: u8) -> Option<&HeroLoadout> {
        self.heroes.iter().find(|h| h.hero_type == hero_type)
    }

    /// Valid presets of a hero.
    pub fn presets_for(&self, hero_type: u8) -> impl Iterator<Item = &Preset> {
        self.presets
            .iter()
            .filter(move |p| p.valid && p.hero_id == hero_type)
    }

    /// Indices of free (invalid) preset slots, in order.
    pub fn free_preset_slots(&self) -> impl Iterator<Item = usize> + '_ {
        self.presets.iter().filter(|p| !p.valid).map(|p| p.index)
    }

    /// Offset of preset `index` in the entry.
    pub fn preset_offset(&self, index: usize) -> Option<usize> {
        self.layout.preset_offset(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::Aes128;
    use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::NoPadding};

    fn put32(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put16(b: &mut [u8], off: usize, v: u16) {
        b[off..off + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn put_name(b: &mut [u8], off: usize, s: &str) {
        for (i, u) in s.encode_utf16().enumerate() {
            put16(b, off + i * 2, u);
        }
    }

    struct Synth {
        data: Vec<u8>,
        relic_offsets: Vec<usize>,
    }

    /// Builds a profile with a weapon, armor, goods, two relics (one deep),
    /// two heroes (7 owns a preset) and 100 preset slots.
    fn synth() -> Synth {
        let mut states: Vec<u8> = Vec::new();
        let mut relic_offsets = Vec::new();
        let push = |v: &mut Vec<u8>, handle: u32, size: usize, id: u32| {
            let at = v.len();
            v.resize(at + size, 0);
            put32(v, at, handle);
            if size >= 8 {
                put32(v, at + 4, id);
            }
            at
        };
        states.resize(STATES_START, 0);
        push(&mut states, 0x8000_0001, 88, 0x8000_0010);
        push(&mut states, 0x9000_0002, 16, 0x9000_0011);
        push(&mut states, 0xB000_0003, 8, 0xB000_0012);
        let mut count = 3;
        for (handle, id, eff, cur) in [
            (
                0xC000_0004u32,
                0x8000_0000 | 1_000_123,
                [10u32, 20, 30],
                [NONE_ID; 3],
            ),
            (
                0xC000_0005,
                0x8000_0000 | 2_000_456,
                [11, NONE_ID, 31],
                [7, 8, NONE_ID],
            ),
        ] {
            let at = push(&mut states, handle, 80, id);
            put32(&mut states, at + 8, 100);
            put32(&mut states, at + 0xC, NONE_ID);
            put32(&mut states, at + 0x44, NONE_ID);
            for i in 0..3 {
                put32(&mut states, at + 0x10 + i * 4, eff[i]);
                put32(&mut states, at + 0x38 + i * 4, cur[i]);
            }
            relic_offsets.push(at);
            count += 1;
        }
        for _ in count..STATE_SLOTS {
            states.extend_from_slice(&[0; 8]);
        }
        let mut data = states;
        let name_off = data.len() + NAME_FROM_STATES_END;
        data.resize(
            name_off + ENTRIES_FROM_NAME + 4 + ENTRY_COUNT * ENTRY_SIZE,
            0,
        );
        put_name(&mut data, name_off, "Tester");
        put32(&mut data, name_off + MURK_FROM_NAME, 1234);
        let entries_end = data.len();
        let chunk = entries_end + LOADOUT_FROM_ENTRIES_END;
        data.resize(
            chunk + CHUNK_HEADER + 0x2C00 + FLAG_BLOCK_FROM_LOADOUT_END + FLAG_BLOCK_BYTES,
            0,
        );
        put16(&mut data, chunk, LOADOUT_ID);
        put16(&mut data, chunk + 2, LOADOUT_VERSION);
        put32(&mut data, chunk + 4, 0x2C00);
        let p = chunk + CHUNK_HEADER;
        for (i, v) in [3u16, 10, 4, 70, 100].into_iter().enumerate() {
            put16(&mut data, p + i * 2, v);
        }
        let block = HERO_HEADER + 4 * VESSEL_SIZE;
        let heroes = p + COUNTS_HEADER;
        let put_vessel = |d: &mut Vec<u8>, off: usize, id: u32, rel: [u32; 6]| {
            put32(d, off, id);
            for (i, r) in rel.iter().enumerate() {
                put32(d, off + 4 + i * 4, *r);
            }
        };
        for h in 0..10usize {
            let base = heroes + h * block;
            data[base] = (h + 1) as u8;
            data[base + 1] = if h == 6 { 0 } else { 0xFF };
            put32(&mut data, base + 4, (h as u32 + 1) * 1000 + 1);
            for u in 0..4u32 {
                let rel = if h == 0 {
                    [0xC000_0004, 0, 0, 0xC000_0005, 0, 0]
                } else {
                    [0xC000_0004; 6]
                };
                put_vessel(
                    &mut data,
                    base + HERO_HEADER + u as usize * VESSEL_SIZE,
                    9000 + u,
                    rel,
                );
            }
        }
        let hv = heroes + 10 * block;
        for i in 0..70usize {
            put_vessel(
                &mut data,
                hv + i * VESSEL_SIZE,
                (i / 7 + 1) as u32 * 1000 + (i % 7) as u32,
                [0; 6],
            );
        }
        let presets = p + (12 + 10 * block + 70 * VESSEL_SIZE).next_multiple_of(8);
        for i in 0..100 {
            let o = presets + i * PRESET_SIZE;
            if i == 0 {
                data[o] = 1;
                data[o + 1] = 7;
                data[o + 3] = 0;
                put_name(&mut data, o + 4, "Best build");
                put32(&mut data, o + 0x2C, 7001);
                put32(&mut data, o + 0x30, 0xC000_0004);
                put32(&mut data, o + 0x3C, 0xC000_0005);
                data[o + 0x48..o + 0x50].copy_from_slice(&0x01DB_D27B_40D4_A650u64.to_le_bytes());
            } else {
                put32(&mut data, o + 0x2C, NONE_ID);
            }
        }
        // Header.
        put32(&mut data, 0, PROFILE_MAGIC);
        put32(&mut data, 4, 308);
        Synth {
            data,
            relic_offsets,
        }
    }

    #[test]
    fn synthetic_profile_parses_back() {
        let s = synth();
        let p = Profile::parse(&s.data).unwrap();
        assert_eq!(p.player_name, "Tester");
        assert_eq!(p.murk, 1234);
        assert_eq!(p.relics.len(), 2);
        assert_eq!(
            p.relics[0],
            Relic {
                ga_handle: 0xC000_0004,
                real_item_id: 1_000_123,
                is_deep: false,
                effects: [Some(10), Some(20), Some(30)],
                curses: [None; 3],
                state_offset: s.relic_offsets[0],
            }
        );
        assert!(p.relics[1].is_deep);
        assert_eq!(p.relics[1].effects, [Some(11), None, Some(31)]);
        assert_eq!(p.relics[1].curses, [Some(7), Some(8), None]);
        assert_eq!(p.heroes.len(), 10);
        let h1 = p.hero(1).unwrap();
        assert_eq!(h1.vessels().count(), 11);
        assert_eq!(h1.cur_vessel_id, 1001);
        assert_eq!(h1.cur_preset_idx, None);
        assert_eq!(
            h1.universal_vessels[0].relics,
            [0xC000_0004, 0, 0, 0xC000_0005, 0, 0]
        );
        assert_eq!(h1.hero_vessels[3].vessel_id, 1003);
        assert_eq!(p.hero(7).unwrap().cur_preset_idx, Some(0));
        assert_eq!(p.hero(7).unwrap().hero_vessels[6].vessel_id, 7006);
        let presets: Vec<_> = p.presets_for(7).collect();
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].name, "Best build");
        assert_eq!(presets[0].vessel_id, 7001);
        assert_eq!(presets[0].relics, [0xC000_0004, 0, 0, 0xC000_0005, 0, 0]);
        assert_eq!(presets[0].filetime, 0x01DB_D27B_40D4_A650);
        assert_eq!(p.presets_for(1).count(), 0);
        assert_eq!(p.free_preset_slots().count(), 99);
        assert_eq!(p.free_preset_slots().next(), Some(1));
        assert_eq!(p.preset_offset(1), Some(p.presets[0].offset + PRESET_SIZE));
        assert_eq!(p.preset_offset(100), None);
        assert!(p.layout.used_payload() <= p.layout.payload_size);
        assert_eq!(p.layout.payload_size, 0x2C00);
    }

    /// Offset of the flag block of a synthetic entry.
    fn flags_at(p: &Profile) -> usize {
        p.layout.payload_end() + FLAG_BLOCK_FROM_LOADOUT_END
    }

    fn set_flag(data: &mut [u8], at: usize, flag: u32) {
        let n = flag - FLAG_BLOCK_BASE;
        data[at + (n >> 3) as usize] |= 0x80 >> (n & 7);
    }

    fn set_goods(data: &mut [u8], p: &Profile, slot: usize, goods: u32) {
        let entries = p.name_offset + ENTRIES_FROM_NAME + 4;
        put32(data, entries + slot * ENTRY_SIZE, GOODS_HANDLE_TYPE | goods);
    }

    fn unlock(vessel_id: u32, unlock_flag: u32, goods_id: u32) -> VesselUnlock {
        VesselUnlock {
            vessel_id,
            unlock_flag,
            goods_id,
        }
    }

    #[test]
    fn event_flags_are_msb_first_bits_of_the_block() {
        let mut data = synth().data;
        let at = flags_at(&Profile::parse(&data).unwrap());
        for f in [60_000, 60_007, 60_008, 60_010, 60_999] {
            set_flag(&mut data, at, f);
        }
        assert_eq!(data[at], 0x81);
        assert_eq!(data[at + 1], 0xA0);
        assert_eq!(data[at + 124], 0x01);
        let p = Profile::parse(&data).unwrap();
        for f in [60_000, 60_007, 60_008, 60_010, 60_999] {
            assert_eq!(p.event_flag(f), Some(true), "{f}");
        }
        for f in [60_001, 60_009, 60_011, 60_998] {
            assert_eq!(p.event_flag(f), Some(false), "{f}");
        }
        assert_eq!(p.event_flag(59_999), None);
        assert_eq!(p.event_flag(61_000), None);
        // A block cut off by the end of the entry is absent, not an error.
        let cut = Profile::parse(&data[..at + 100]).unwrap();
        assert_eq!(cut.event_flag(60_000), None);
    }

    #[test]
    fn goods_are_read_from_item_entries() {
        let mut data = synth().data;
        let p = Profile::parse(&data).unwrap();
        set_goods(&mut data, &p, 5, 9601);
        set_goods(&mut data, &p, 9, 9600);
        set_goods(&mut data, &p, 10, 9601);
        // Another item type with a colliding low id is not goods.
        let entries = p.name_offset + ENTRIES_FROM_NAME + 4;
        put32(&mut data, entries + 11 * ENTRY_SIZE, 0x8000_0000 | 9700);
        let p = Profile::parse(&data).unwrap();
        assert_eq!(p.ownership.goods, vec![9600, 9601]);
    }

    #[test]
    fn vessel_ownership_follows_flags_confirmed_by_goods() {
        let mut data = synth().data;
        let p = Profile::parse(&data).unwrap();
        let at = flags_at(&p);
        set_flag(&mut data, at, 60_010);
        set_flag(&mut data, at, 60_020);
        set_goods(&mut data, &p, 0, 9601);
        set_goods(&mut data, &p, 1, 9602);
        let p = Profile::parse(&data).unwrap();
        let vessels = [
            unlock(1000, 0, 9600),
            unlock(1001, 60_010, 9601),
            unlock(1002, 60_020, 9602),
            unlock(1003, 60_030, 9700),
            unlock(1004, 12_345, 9800),
        ];
        let own = p.vessel_ownership(&vessels);
        assert_eq!(own[&1000], Ownership::Owned);
        assert_eq!(own[&1001], Ownership::Owned);
        assert_eq!(own[&1002], Ownership::Owned);
        assert_eq!(own[&1003], Ownership::NotOwned);
        // Flag outside the decoded block and no goods: not decidable.
        assert_eq!(own[&1004], Ownership::Unknown);
    }

    #[test]
    fn untrusted_flag_block_falls_back_to_goods_and_unknown() {
        // Goods present but no flag set: the block disagrees (misplaced), so
        // it must not produce `NotOwned` for anything.
        let mut data = synth().data;
        let p = Profile::parse(&data).unwrap();
        set_goods(&mut data, &p, 0, 9601);
        let p = Profile::parse(&data).unwrap();
        let own = p.vessel_ownership(&[
            unlock(1000, 0, 9600),
            unlock(1001, 60_010, 9601),
            unlock(1002, 60_020, 9602),
        ]);
        assert_eq!(own[&1000], Ownership::Owned);
        assert_eq!(own[&1001], Ownership::Owned);
        assert_eq!(own[&1002], Ownership::Unknown);
        // A flag set for a vessel without goods while another vessel has goods
        // but a clear flag is a conflict as well.
        let mut data = synth().data;
        let p = Profile::parse(&data).unwrap();
        set_flag(&mut data, flags_at(&p), 60_020);
        set_goods(&mut data, &p, 0, 9601);
        let p = Profile::parse(&data).unwrap();
        let own = p.vessel_ownership(&[unlock(1001, 60_010, 9601), unlock(1002, 60_020, 9602)]);
        assert_eq!(own[&1001], Ownership::Owned);
        assert_eq!(own[&1002], Ownership::Unknown);
    }

    #[test]
    fn empty_and_invalid_entries() {
        let mut e = vec![0u8; 0x1000];
        put32(&mut e, 0, PROFILE_MAGIC);
        assert_eq!(Profile::parse(&e), Err(ProfileError::Empty));
        assert_eq!(Profile::parse(&[]), Err(ProfileError::Truncated("magic")));
        assert_eq!(Profile::parse(&[0; 64]), Err(ProfileError::BadMagic(0)));
        let mut bad = synth().data;
        put32(&mut bad, STATES_START, 0xA000_0001);
        assert!(matches!(
            Profile::parse(&bad),
            Err(ProfileError::UnknownItemType(0xA000_0000, STATES_START))
        ));
    }

    #[test]
    fn truncated_input_errors() {
        let data = synth().data;
        let payload_end = Profile::parse(&data).unwrap().layout.payload_end();
        for cut in [10, STATES_START + 4, 5000, payload_end / 2, payload_end - 1] {
            assert!(
                matches!(
                    Profile::parse(&data[..cut]),
                    Err(ProfileError::Truncated(_))
                ),
                "cut {cut}"
            );
        }
        let mut bad = data.clone();
        let chunk = Profile::parse(&data).unwrap().layout.chunk_offset;
        put16(&mut bad, chunk, 0x1234);
        assert!(matches!(
            Profile::parse(&bad),
            Err(ProfileError::BadLoadout(_))
        ));
    }

    /// Decrypt BND4 entry `n` of a raw save file.
    fn decrypt_entry(save: &[u8], n: usize) -> Vec<u8> {
        let key = hex(b"18F6326605BD178A5524523AC0A0C609");
        let h = 0x40 + 32 * n;
        let i32_at = |o: usize| i32::from_le_bytes(save[o..o + 4].try_into().unwrap()) as usize;
        let (size, off) = (i32_at(h + 8), i32_at(h + 0x10));
        let (iv, ct) = save[off..off + size].split_at(16);
        let mut buf = ct.to_vec();
        cbc::Decryptor::<Aes128>::new(key.as_slice().into(), iv.into())
            .decrypt_padded_mut::<NoPadding>(&mut buf)
            .unwrap();
        buf
    }

    fn hex(s: &[u8]) -> Vec<u8> {
        s.chunks(2)
            .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
            .collect()
    }

    #[test]
    fn real_save() {
        let Some(path) = std::env::var_os("NR_SAVE") else {
            eprintln!("NR_SAVE not set, skipping");
            return;
        };
        let save = std::fs::read(path).unwrap();
        let p = Profile::parse(&decrypt_entry(&save, 0)).unwrap();
        eprintln!(
            "{}: {} relics, {} deep",
            p.player_name,
            p.relics.len(),
            p.relics.iter().filter(|r| r.is_deep).count()
        );
        // Reference counts (the live .co2 keeps changing with play).
        let deep = p.relics.iter().filter(|r| r.is_deep).count();
        match p.relics.len() {
            531 => assert_eq!(deep, 37),
            546 => assert_eq!(deep, 36),
            _ => {}
        }
        assert_eq!(p.heroes.len(), 10);
        for h in &p.heroes {
            assert_eq!(h.vessels().count(), 11, "hero {}", h.hero_type);
            for v in h.vessels() {
                for &g in v.relics.iter().filter(|&&g| g != 0) {
                    assert!(p.relic(g).is_some(), "unresolved handle {g:#x}");
                }
            }
        }
        for pr in p.presets.iter().filter(|x| x.valid) {
            for &g in pr.relics.iter().filter(|&&g| g != 0) {
                assert!(p.relic(g).is_some(), "unresolved preset handle {g:#x}");
            }
        }
        // The player may add presets over time: only a lower bound is stable.
        assert!(p.presets_for(7).count() >= 3);
        assert!(p.presets.iter().filter(|x| x.valid).count() >= 3);
        assert_eq!(p.hero(7).unwrap().hero_type, 7);
        // Hero vessels carry the hero's own id range.
        for h in &p.heroes {
            for v in &h.hero_vessels {
                assert_eq!(v.vessel_id / 1000, h.hero_type as u32);
            }
        }
        // Entries 1-9 are empty, never a panic.
        for n in 1..10 {
            match Profile::parse(&decrypt_entry(&save, n)) {
                Ok(_) | Err(ProfileError::Empty) => {}
                Err(e) => panic!("entry {n}: {e}"),
            }
        }
    }

    /// Real-data report (skipped unless `NR_SAVE` and `NR_GAME_DIR` are set):
    /// vessel ownership per hero; equipped vessels are never `NotOwned`.
    #[test]
    fn real_save_vessel_ownership() {
        let (Some(path), Some(game)) =
            (std::env::var_os("NR_SAVE"), std::env::var_os("NR_GAME_DIR"))
        else {
            eprintln!("NR_SAVE / NR_GAME_DIR not set, skipping");
            return;
        };
        let reg = crate::gamedata::regulation::Regulation::open(
            std::path::Path::new(&game).join("regulation.bin"),
        )
        .unwrap();
        let p = Profile::parse(&decrypt_entry(&std::fs::read(path).unwrap(), 0)).unwrap();
        let unlocks: Vec<VesselUnlock> = reg
            .vessels()
            .map(|v| VesselUnlock {
                vessel_id: v.id as u32,
                unlock_flag: v.unlock_flag as u32,
                goods_id: v.goods_id as u32,
            })
            .collect();
        let own = p.vessel_ownership(&unlocks);
        assert!(p.ownership.flag_block.is_some());
        for h in &p.heroes {
            let count = |s| {
                h.vessels()
                    .filter(|v| own.get(&v.vessel_id) == Some(&s))
                    .count()
            };
            eprintln!(
                "hero {}: {} owned, {} not owned, {} unknown of {}",
                h.hero_type,
                count(Ownership::Owned),
                count(Ownership::NotOwned),
                count(Ownership::Unknown),
                h.vessels().count()
            );
            for v in h.vessels() {
                if let Some(u) = unlocks.iter().find(|u| u.vessel_id == v.vessel_id)
                    && u.unlock_flag == 0
                {
                    assert_eq!(own[&v.vessel_id], Ownership::Owned);
                }
                if v.relics.iter().any(|&r| r != 0) || v.vessel_id == h.cur_vessel_id {
                    assert_ne!(
                        own.get(&v.vessel_id),
                        Some(&Ownership::NotOwned),
                        "equipped vessel {} of hero {}",
                        v.vessel_id,
                        h.hero_type
                    );
                }
            }
        }
        for pr in p.presets.iter().filter(|x| x.valid) {
            assert_ne!(own.get(&pr.vessel_id), Some(&Ownership::NotOwned));
        }
        // Flags and goods agree on every vessel that has an unlock flag.
        for u in unlocks.iter().filter(|u| u.unlock_flag != 0) {
            let goods = p.ownership.goods.binary_search(&u.goods_id).is_ok();
            assert_eq!(
                p.event_flag(u.unlock_flag),
                Some(goods),
                "vessel {}",
                u.vessel_id
            );
        }
    }
}
