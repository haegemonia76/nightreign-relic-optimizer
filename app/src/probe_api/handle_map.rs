//! Maps the relic handles of a parsed save to the game's own handles by
//! content (issue #34, for the in-memory apply of #29).
//!
//! A relic is identified by what it is, not by its handle: the item id (low
//! 24 bits) plus the three effect ids and the three curse ids. The game
//! assigns its handles itself when it loads a save, so they differ from the
//! save's (the first real run showed a uniform `-2`); nothing here assumes
//! that, the delta is measured and reported.
//!
//! * A content group with one relic on each side maps uniquely.
//! * A group whose relics are identical on one side (or that has a different
//!   count on each side) is **ambiguous**: it is listed, never silently
//!   resolved. [`HandleMap::translate`] returns `None` for it;
//!   [`HandleMap::lookup`] returns every candidate handle of the group. Equal
//!   content makes the candidates interchangeable for the game, but which one
//!   a vessel slot holds is only known from memory.
//! * Relics found on one side only are reported as unmatched.
//!
//! An empty effect or curse (`0xFFFFFFFF` or `0`) compares as empty on both
//! sides, because the in-memory empty marker is not established; effect id 0
//! does not exist as a real effect.

use std::collections::{BTreeMap, HashMap, HashSet};

use nr_core::save::profile::{Profile, Relic};
use nr_proto::{ProbeSnapshot, ProbeVessel, RelicEntry};
use serde::Serialize;

const EMPTY: u32 = u32::MAX;
/// Most entries listed per category in a report (totals are always exact).
const LIST_CAP: usize = 50;

type Key = (u32, [u32; 3], [u32; 3]);

/// Checks one vessel or preset: place, save handles, memory handles.
type SlotCheck<'a> = dyn FnMut(&mut Verification, String, &[u32; 6], &[u32; 6]) + 'a;

fn norm(v: u32) -> u32 {
    if v == 0 { EMPTY } else { v }
}

fn save_key(r: &Relic) -> Key {
    (
        r.real_item_id,
        r.effects.map(|e| norm(e.unwrap_or(EMPTY))),
        r.curses.map(|e| norm(e.unwrap_or(EMPTY))),
    )
}

fn game_key(r: &RelicEntry) -> Key {
    (
        r.item_id & 0x00FF_FFFF,
        r.effects.map(norm),
        r.curses.map(norm),
    )
}

/// Human readable content of a key.
fn describe(k: &Key) -> String {
    let id = |v: &u32| {
        if *v == EMPTY {
            "-".to_owned()
        } else {
            v.to_string()
        }
    };
    format!(
        "item {} effects [{}] curses [{}]",
        k.0,
        k.1.iter().map(id).collect::<Vec<_>>().join(", "),
        k.2.iter().map(id).collect::<Vec<_>>().join(", ")
    )
}

/// How a save handle translates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Translation<'a> {
    /// Exactly one relic with this content on each side.
    Unique(u32),
    /// Identical-content relics (or unequal counts): any of these handles has
    /// the same content, which one the game uses is not decided by content.
    Ambiguous(&'a [u32]),
    /// No relic with this content in the game's inventory.
    Unmatched,
}

/// An identified-by-content relic of either side, for reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RelicRef {
    /// The handle on its own side.
    pub handle: u32,
    /// Content description.
    pub content: String,
}

/// A content group that cannot be mapped by content alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AmbiguousGroup {
    /// Content description.
    pub content: String,
    /// Save handles with this content, ascending.
    pub save_handles: Vec<u32>,
    /// Game handles with this content, ascending.
    pub game_handles: Vec<u32>,
    /// The pairing by handle order that a naive mapping would use. **Unsafe**:
    /// nothing says it is the right pairing.
    pub by_order: Vec<[u32; 2]>,
    /// Always `true`: this pairing is a guess.
    pub unsafe_mapping: bool,
}

/// The save-to-game relic handle mapping.
#[derive(Debug, Clone, Default)]
pub struct HandleMap {
    unique: HashMap<u32, u32>,
    candidates: HashMap<u32, Vec<u32>>,
    groups: Vec<AmbiguousGroup>,
    unmatched_save: Vec<RelicRef>,
    unmatched_game: Vec<RelicRef>,
    save_total: usize,
    game_total: usize,
}

impl HandleMap {
    /// Builds the mapping from the save's relics and the game's inventory.
    pub fn build(save: &[Relic], game: &[RelicEntry]) -> Self {
        let mut by_key: BTreeMap<Key, (Vec<u32>, Vec<u32>)> = BTreeMap::new();
        for r in save {
            by_key.entry(save_key(r)).or_default().0.push(r.ga_handle);
        }
        for r in game {
            by_key.entry(game_key(r)).or_default().1.push(r.handle);
        }
        let mut map = HandleMap {
            save_total: save.len(),
            game_total: game.len(),
            ..HandleMap::default()
        };
        for (key, (mut s, mut g)) in by_key {
            s.sort_unstable();
            g.sort_unstable();
            let content = describe(&key);
            match (s.as_slice(), g.as_slice()) {
                ([a], [b]) => {
                    map.unique.insert(*a, *b);
                }
                (_, []) => map.unmatched_save.extend(s.iter().map(|&handle| RelicRef {
                    handle,
                    content: content.clone(),
                })),
                ([], _) => map.unmatched_game.extend(g.iter().map(|&handle| RelicRef {
                    handle,
                    content: content.clone(),
                })),
                _ => {
                    let by_order: Vec<[u32; 2]> = s.iter().zip(&g).map(|(&a, &b)| [a, b]).collect();
                    for &a in &s {
                        map.candidates.insert(a, g.clone());
                    }
                    for &extra in s.iter().skip(g.len()) {
                        map.unmatched_save.push(RelicRef {
                            handle: extra,
                            content: content.clone(),
                        });
                    }
                    for &extra in g.iter().skip(s.len()) {
                        map.unmatched_game.push(RelicRef {
                            handle: extra,
                            content: content.clone(),
                        });
                    }
                    map.groups.push(AmbiguousGroup {
                        content,
                        save_handles: s,
                        game_handles: g,
                        by_order,
                        unsafe_mapping: true,
                    });
                }
            }
        }
        map
    }

    /// The game handle of a save relic, only when the content identifies it
    /// uniquely. `None` for ambiguous and unmatched relics and for `0`.
    pub fn translate(&self, save_handle: u32) -> Option<u32> {
        self.unique.get(&save_handle).copied()
    }

    /// Like [`HandleMap::translate`] but tells ambiguous from unmatched.
    pub fn lookup(&self, save_handle: u32) -> Translation<'_> {
        if let Some(&g) = self.unique.get(&save_handle) {
            Translation::Unique(g)
        } else if let Some(c) = self.candidates.get(&save_handle) {
            Translation::Ambiguous(c)
        } else {
            Translation::Unmatched
        }
    }

    /// Number of uniquely mapped relics.
    pub fn unique_count(&self) -> usize {
        self.unique.len()
    }

    /// Ambiguous content groups.
    pub fn ambiguous(&self) -> &[AmbiguousGroup] {
        &self.groups
    }

    /// Save relics without a counterpart in the game.
    pub fn unmatched_save(&self) -> &[RelicRef] {
        &self.unmatched_save
    }

    /// Game relics without a counterpart in the save.
    pub fn unmatched_game(&self) -> &[RelicRef] {
        &self.unmatched_game
    }

    /// Distribution of `game - save` over the unique mappings.
    pub fn deltas(&self) -> Delta {
        let mut counts: BTreeMap<i64, usize> = BTreeMap::new();
        for (&s, &g) in &self.unique {
            *counts.entry(i64::from(g) - i64::from(s)).or_default() += 1;
        }
        let mut distribution: Vec<DeltaCount> = counts
            .into_iter()
            .map(|(delta, count)| DeltaCount { delta, count })
            .collect();
        distribution.sort_by(|a, b| b.count.cmp(&a.count).then(a.delta.cmp(&b.delta)));
        let value = match distribution.as_slice() {
            [one] => Some(one.delta),
            _ => None,
        };
        let summary = match (distribution.as_slice(), value) {
            ([], _) => "no relic matched uniquely".to_owned(),
            (_, Some(v)) => format!("all {} matched relics differ by {v:+}", self.unique.len()),
            (d, None) => format!(
                "deltas are not uniform: {} distinct values over {} matched relics",
                d.len(),
                self.unique.len()
            ),
        };
        distribution.truncate(10);
        Delta {
            uniform: value.is_some(),
            value,
            distribution,
            summary,
        }
    }

    /// Checks the map against the in-memory vessels and presets.
    ///
    /// For every vessel (hero, universal) and preset the game holds, each slot
    /// the save or the game fills is translated from the save side and
    /// compared with what memory holds; handles in memory that are missing
    /// from the inventory are reported too.
    pub fn verify(
        &self,
        snapshot: &ProbeSnapshot,
        profile: &Profile,
        game_relics: &[RelicEntry],
    ) -> Verification {
        let inventory: HashSet<u32> = game_relics.iter().map(|r| r.handle).collect();
        let mut v = Verification::default();
        let mut check = |v: &mut Verification, place: String, save: &[u32; 6], game: &[u32; 6]| {
            for slot in 0..6 {
                let (s, g) = (save[slot], game[slot]);
                if s == 0 && g == 0 {
                    continue;
                }
                v.checked += 1;
                if g != 0 && !inventory.contains(&g) {
                    v.missing_from_inventory.push(HandleRef {
                        place: format!("{place} slot {slot}"),
                        handle: g,
                    });
                }
                let (ok, ambiguous, expected) = if s == 0 {
                    (false, false, None)
                } else {
                    match self.lookup(s) {
                        Translation::Unique(t) => (t == g, false, Some(t)),
                        Translation::Ambiguous(c) => (c.contains(&g), true, None),
                        Translation::Unmatched => (false, false, None),
                    }
                };
                if ok && ambiguous {
                    v.ambiguous_ok += 1;
                } else if ok {
                    v.ok += 1;
                } else {
                    v.mismatches_total += 1;
                    if v.mismatches.len() < LIST_CAP {
                        v.mismatches.push(Mismatch {
                            place: format!("{place} slot {slot}"),
                            save_handle: s,
                            expected_game: expected,
                            in_memory: g,
                        });
                    }
                }
            }
        };
        let save_hero_vessel = |id: u32| -> Option<[u32; 6]> {
            profile
                .heroes
                .iter()
                .flat_map(|h| &h.hero_vessels)
                .find(|x| x.vessel_id == id)
                .map(|x| x.relics)
        };
        let vessel_rows = |v: &mut Verification,
                           check: &mut SlotCheck<'_>,
                           label: String,
                           game: &ProbeVessel,
                           save: Option<[u32; 6]>| {
            check(
                v,
                format!("{label} vessel {}", game.vessel_id),
                &save.unwrap_or([0; 6]),
                &game.relics,
            );
        };
        for gv in &snapshot.hero_vessels {
            vessel_rows(
                &mut v,
                &mut check,
                "hero".into(),
                gv,
                save_hero_vessel(gv.vessel_id),
            );
        }
        for h in &snapshot.per_hero {
            let save_hero = profile.heroes.iter().find(|s| s.hero_type == h.hero_type);
            for gv in &h.universal_vessels {
                let save = save_hero.and_then(|s| {
                    s.universal_vessels
                        .iter()
                        .find(|x| x.vessel_id == gv.vessel_id)
                        .map(|x| x.relics)
                });
                vessel_rows(
                    &mut v,
                    &mut check,
                    format!("hero {} universal", h.hero_type),
                    gv,
                    save,
                );
            }
        }
        for p in &snapshot.presets {
            let save = profile
                .presets
                .get(p.index as usize)
                .filter(|s| s.valid)
                .map_or([0; 6], |s| s.relics);
            check(&mut v, format!("preset {}", p.index), &save, &p.relics);
        }
        v.missing_total = v.missing_from_inventory.len();
        v.missing_from_inventory.truncate(LIST_CAP);
        v
    }

    /// The report served by the API; `verification` comes from
    /// [`HandleMap::verify`] (`None` when it was not run).
    pub fn report(&self, verification: Option<Verification>, note: Option<String>) -> Report {
        let delta = self.deltas();
        let unmatched = self.unmatched_save.len() + self.unmatched_game.len();
        let verdict = if self.game_total == 0 {
            "no_inventory"
        } else if unmatched == 0
            && verification
                .as_ref()
                .is_some_and(|v| v.mismatches_total == 0 && v.missing_total == 0)
        {
            "ok"
        } else {
            "incomplete"
        };
        Report {
            verdict,
            save_relics: self.save_total,
            game_relics: self.game_total,
            matched_unique: self.unique.len(),
            delta,
            ambiguous_groups: self.groups.iter().take(LIST_CAP).cloned().collect(),
            ambiguous_group_count: self.groups.len(),
            unmatched_save_count: self.unmatched_save.len(),
            unmatched_save: self.unmatched_save.iter().take(LIST_CAP).cloned().collect(),
            unmatched_game_count: self.unmatched_game.len(),
            unmatched_game: self.unmatched_game.iter().take(LIST_CAP).cloned().collect(),
            verification,
            note,
        }
    }
}

/// How many unique mappings have one `game - save` difference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeltaCount {
    /// `game_handle - save_handle`.
    pub delta: i64,
    /// Relics with this difference.
    pub count: usize,
}

/// The measured handle difference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Delta {
    /// Every uniquely matched relic has the same difference.
    pub uniform: bool,
    /// That difference, when uniform.
    pub value: Option<i64>,
    /// The most common differences, most frequent first.
    pub distribution: Vec<DeltaCount>,
    /// One sentence, for example "all 80 matched relics differ by -2".
    pub summary: String,
}

/// A handle in memory with where it was found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HandleRef {
    /// Where (`hero vessel 1002 slot 0`).
    pub place: String,
    /// The handle.
    pub handle: u32,
}

/// A slot whose translated save handle differs from memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Mismatch {
    /// Where (`preset 2 slot 1`).
    pub place: String,
    /// The save's handle (0 when the save slot is empty).
    pub save_handle: u32,
    /// What the map translates it to, when it translates uniquely.
    pub expected_game: Option<u32>,
    /// What memory holds.
    pub in_memory: u32,
}

/// Result of checking the map against in-memory vessels and presets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Verification {
    /// Non-empty slots examined.
    pub checked: usize,
    /// Slots whose unique translation equals memory.
    pub ok: usize,
    /// Slots of ambiguous relics whose memory handle is one of the candidates.
    pub ambiguous_ok: usize,
    /// Slots that differ (see `mismatches` for the first ones).
    pub mismatches_total: usize,
    /// The first mismatching slots.
    pub mismatches: Vec<Mismatch>,
    /// Handles held by vessels/presets that are not in the inventory (total).
    pub missing_total: usize,
    /// The first of them.
    pub missing_from_inventory: Vec<HandleRef>,
}

/// The `handle_map` section of `GET /api/mod/probe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// `ok`, `incomplete` or `no_inventory`.
    pub verdict: &'static str,
    /// Relics in the save.
    pub save_relics: usize,
    /// Relics in the game's inventory.
    pub game_relics: usize,
    /// Relics mapped uniquely.
    pub matched_unique: usize,
    /// The measured difference between the handles.
    pub delta: Delta,
    /// Ambiguous content groups (first ones).
    pub ambiguous_groups: Vec<AmbiguousGroup>,
    /// Number of ambiguous groups.
    pub ambiguous_group_count: usize,
    /// Save relics with no game counterpart.
    pub unmatched_save_count: usize,
    /// The first of them.
    pub unmatched_save: Vec<RelicRef>,
    /// Game relics with no save counterpart.
    pub unmatched_game_count: usize,
    /// The first of them.
    pub unmatched_game: Vec<RelicRef>,
    /// Translation check against memory, when it could run.
    pub verification: Option<Verification>,
    /// Why something was skipped, or a reminder.
    pub note: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use nr_core::save::profile::{HeroLoadout, LoadoutLayout, Preset, Vessel};
    use nr_proto::ProbeHero;

    fn srelic(handle: u32, item: u32, eff: [u32; 3], cur: [u32; 3]) -> Relic {
        let o = |v: u32| (v != EMPTY).then_some(v);
        Relic {
            ga_handle: handle,
            real_item_id: item,
            is_deep: false,
            effects: eff.map(o),
            curses: cur.map(o),
            state_offset: 0,
        }
    }

    fn grelic(handle: u32, item: u32, eff: [u32; 3], cur: [u32; 3]) -> RelicEntry {
        RelicEntry {
            handle,
            item_id: item | 0x8000_0000,
            effects: eff,
            curses: cur,
            aux: [0; 4],
        }
    }

    const N: [u32; 3] = [EMPTY; 3];

    /// Save handles 0xC0800010.. and game handles shifted by -2.
    fn pair() -> (Vec<Relic>, Vec<RelicEntry>) {
        let mut s = Vec::new();
        let mut g = Vec::new();
        for i in 0..5u32 {
            let h = 0xC080_0010 + i;
            s.push(srelic(h, 100 + i, [i + 1, 7, EMPTY], N));
            g.push(grelic(h - 2, 100 + i, [i + 1, 7, EMPTY], N));
        }
        (s, g)
    }

    #[test]
    fn unique_relics_map_with_a_uniform_delta() {
        let (s, g) = pair();
        let m = HandleMap::build(&s, &g);
        assert_eq!(m.unique_count(), 5);
        assert_eq!(m.translate(0xC080_0012), Some(0xC080_0010));
        assert_eq!(m.translate(0), None);
        assert_eq!(m.translate(0xDEAD), None);
        let d = m.deltas();
        assert!(d.uniform);
        assert_eq!(d.value, Some(-2));
        assert_eq!(d.summary, "all 5 matched relics differ by -2");
        assert!(m.ambiguous().is_empty());
        assert!(m.unmatched_save().is_empty() && m.unmatched_game().is_empty());
    }

    #[test]
    fn empty_markers_zero_and_ffffffff_compare_equal_and_item_flags_are_masked() {
        let s = [srelic(0xC000_0001, 5, [3, EMPTY, EMPTY], N)];
        let g = [grelic(0xC000_0009, 5, [3, 0, 0], [0, 0, 0])];
        assert_eq!(
            HandleMap::build(&s, &g).translate(0xC000_0001),
            Some(0xC000_0009)
        );
    }

    #[test]
    fn non_uniform_deltas_are_reported_as_such() {
        let (s, mut g) = pair();
        g[3].handle += 5;
        let d = HandleMap::build(&s, &g).deltas();
        assert!(!d.uniform);
        assert_eq!(d.value, None);
        assert_eq!(
            d.distribution[0],
            DeltaCount {
                delta: -2,
                count: 4
            }
        );
        assert_eq!(d.distribution[1], DeltaCount { delta: 3, count: 1 });
        assert!(d.summary.contains("not uniform"));
    }

    #[test]
    fn identical_content_is_ambiguous_and_never_translated() {
        let eff = [9, 9, 9];
        let s = vec![
            srelic(0xC000_0001, 50, eff, N),
            srelic(0xC000_0002, 50, eff, N),
            srelic(0xC000_0003, 60, eff, N),
        ];
        let g = vec![
            grelic(0xC000_0101, 50, eff, N),
            grelic(0xC000_0100, 50, eff, N),
            grelic(0xC000_0103, 60, eff, N),
        ];
        let m = HandleMap::build(&s, &g);
        assert_eq!(m.translate(0xC000_0001), None);
        assert_eq!(m.translate(0xC000_0003), Some(0xC000_0103));
        assert_eq!(
            m.lookup(0xC000_0002),
            Translation::Ambiguous(&[0xC000_0100, 0xC000_0101])
        );
        let groups = m.ambiguous();
        assert_eq!(groups.len(), 1);
        assert!(groups[0].unsafe_mapping);
        assert_eq!(
            groups[0].by_order,
            [[0xC000_0001, 0xC000_0100], [0xC000_0002, 0xC000_0101]]
        );
        // Ambiguous relics are not part of the delta statistics.
        assert_eq!(m.deltas().value, Some(0x100));
    }

    #[test]
    fn unmatched_and_count_mismatches_are_listed() {
        let eff = [1, 2, 3];
        let s = vec![
            srelic(0xC000_0001, 1, eff, N), // only in the save
            srelic(0xC000_0002, 2, eff, N),
            srelic(0xC000_0003, 2, eff, N), // two in the save, one in the game
        ];
        let g = vec![
            grelic(0xC000_0010, 2, eff, N),
            grelic(0xC000_0011, 3, eff, N), // only in the game
        ];
        let m = HandleMap::build(&s, &g);
        let us: Vec<_> = m.unmatched_save().iter().map(|r| r.handle).collect();
        assert_eq!(us, [0xC000_0001, 0xC000_0003]);
        assert_eq!(m.unmatched_game().len(), 1);
        assert_eq!(m.unmatched_game()[0].handle, 0xC000_0011);
        assert!(m.unmatched_game()[0].content.contains("item 3"));
        assert_eq!(m.ambiguous().len(), 1, "count mismatch is ambiguous");
        assert_eq!(m.translate(0xC000_0002), None);
        assert_eq!(m.lookup(0xC000_0001), Translation::Unmatched);
    }

    fn profile(relics: Vec<Relic>) -> Profile {
        let v = |id, h: [u32; 6]| Vessel {
            vessel_id: id,
            relics: h,
        };
        Profile {
            player_name: "T".into(),
            murk: 0,
            relics,
            heroes: vec![HeroLoadout {
                hero_type: 4,
                cur_preset_idx: None,
                cur_vessel_id: 4000,
                universal_vessels: vec![v(19000, [0xC080_0013, 0, 0, 0, 0, 0])],
                hero_vessels: vec![v(4000, [0xC080_0010, 0xC080_0011, 0, 0, 0, 0])],
            }],
            presets: vec![Preset {
                index: 0,
                valid: true,
                hero_id: 4,
                counter: 0,
                name: "P".into(),
                vessel_id: 4000,
                relics: [0xC080_0012, 0, 0, 0, 0, 0],
                filetime: 0,
                offset: 0,
            }],
            layout: LoadoutLayout {
                chunk_offset: 0,
                payload_size: 0,
                presets_offset: 0,
                preset_count: 1,
            },
            name_offset: 0,
            ownership: Default::default(),
        }
    }

    fn snapshot() -> ProbeSnapshot {
        let pv = |id, h: [u32; 6]| ProbeVessel {
            vessel_id: id,
            relics: h,
        };
        ProbeSnapshot {
            game_data_man_ok: true,
            hero_type: Some(4),
            per_hero: vec![ProbeHero {
                hero_type: 4,
                cur_vessel_id: Some(4000),
                cur_preset_idx: None,
                universal_vessels: vec![pv(19000, [0xC080_0011, 0, 0, 0, 0, 0])],
            }],
            hero_vessels: vec![pv(4000, [0xC080_000E, 0xC080_000F, 0, 0, 0, 0])],
            preset_count: Some(1),
            presets: vec![nr_proto::ProbePreset {
                index: 0,
                hero_id: 4,
                name: "P".into(),
                vessel_id: 4000,
                relics: [0xC080_0010, 0, 0, 0, 0, 0],
            }],
            character_loaded: Some(true),
            notes: vec![],
        }
    }

    #[test]
    fn translated_save_slots_reproduce_memory() {
        let (s, g) = pair();
        let p = profile(s.clone());
        let m = HandleMap::build(&s, &g);
        let v = m.verify(&snapshot(), &p, &g);
        assert_eq!(v.checked, 4);
        assert_eq!(
            (v.ok, v.ambiguous_ok, v.mismatches_total),
            (4, 0, 0),
            "{v:?}"
        );
        assert_eq!(v.missing_total, 0);
        let r = m.report(Some(v), None);
        assert_eq!(r.verdict, "ok");
        assert_eq!(r.delta.value, Some(-2));
        assert_eq!(serde_json::to_value(&r).unwrap()["delta"]["uniform"], true);
    }

    #[test]
    fn verification_reports_every_kind_of_failure() {
        let (s, g) = pair();
        let p = profile(s.clone());
        let m = HandleMap::build(&s, &g);
        let mut snap = snapshot();
        snap.hero_vessels[0].relics[0] = 0xC080_000F; // wrong relic
        snap.hero_vessels[0].relics[2] = 0xC080_0001; // save slot empty, memory not
        snap.presets[0].relics[0] = 0xC0DE_0000; // handle not in the inventory
        let v = m.verify(&snap, &p, &g);
        assert_eq!(v.mismatches_total, 3, "{v:?}");
        assert_eq!(v.missing_total, 2);
        let first = &v.mismatches[0];
        assert_eq!(first.place, "hero vessel 4000 slot 0");
        assert_eq!(first.save_handle, 0xC080_0010);
        assert_eq!(first.expected_game, Some(0xC080_000E));
        assert_eq!(first.in_memory, 0xC080_000F);
        assert_eq!(m.report(Some(v), None).verdict, "incomplete");
    }

    #[test]
    fn ambiguous_slots_accept_any_candidate_but_not_strangers() {
        let eff = [4, 4, 4];
        let s = vec![
            srelic(0xC080_0010, 9, eff, N),
            srelic(0xC080_0011, 9, eff, N),
        ];
        let g = vec![
            grelic(0xC080_000E, 9, eff, N),
            grelic(0xC080_000F, 9, eff, N),
            grelic(0xC080_0099, 8, eff, N),
        ];
        let p = profile(s.clone());
        let m = HandleMap::build(&s, &g);
        let mut snap = snapshot();
        snap.hero_vessels[0].relics = [0xC080_000F, 0xC080_000E, 0, 0, 0, 0]; // swapped: fine
        snap.per_hero[0].universal_vessels.clear();
        snap.presets.clear();
        let v = m.verify(&snap, &p, &g);
        assert_eq!((v.ambiguous_ok, v.mismatches_total), (2, 0), "{v:?}");
        snap.hero_vessels[0].relics[1] = 0xC080_0099; // a different relic
        let v = m.verify(&snap, &p, &g);
        assert_eq!((v.ambiguous_ok, v.mismatches_total), (1, 1));
    }

    #[test]
    fn empty_inventory_is_reported_as_such() {
        let (s, _) = pair();
        let m = HandleMap::build(&s, &[]);
        let r = m.report(None, Some("n".into()));
        assert_eq!(r.verdict, "no_inventory");
        assert_eq!(r.unmatched_save_count, 5);
        assert_eq!(r.delta.summary, "no relic matched uniquely");
    }

    #[test]
    fn report_lists_are_capped_but_totals_are_exact() {
        let s: Vec<Relic> = (0..80)
            .map(|i| srelic(0xC000_0000 + i, 1000 + i, N, N))
            .collect();
        let r = HandleMap::build(&s, &[]).report(None, None);
        assert_eq!(r.unmatched_save_count, 80);
        assert_eq!(r.unmatched_save.len(), LIST_CAP);
    }
}
