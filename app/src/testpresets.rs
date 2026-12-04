//! `nr-app test-presets`: prepares the in-game stacking tests of ADR 0006.
//!
//! The maintainer runs the tests (T2, T3, T6, T9 of the research addendum)
//! himself; this command builds the loadouts for him from the relics he owns
//! and adds them to his `.co2` as named presets (equip them from Relic Rites >
//! All Presets and read the values on the stats screen).
//!
//! Selection is pure: [`build_plan`] works on a [`Ctx`] (Profile, Regulation,
//! [`Lexicon`] = the game texts and `SpEffectParam` numbers of every effect,
//! owned vessels, hero preference and the optimiser's repeated effects). The
//! command line ([`run_cli`]) is the only part that touches files:
//!
//! * default: dry run, prints the plan and writes `test-sheet.md`;
//! * `--write`: also adds the presets through [`nr_core::save::apply`]
//!   (backup, game-running refusal, `.co2` only, duplicate names refused);
//! * `--remove-tests --write`: deletes the presets whose names start with a
//!   test prefix ([`TEST_PREFIXES`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use nr_core::gamedata::regulation::{EffectParam, Regulation};
use nr_core::gamedata::texts::Texts;
use nr_core::locate::{Env, Overrides, SaveCandidate, locate};
use nr_core::optimise::{OBJECTIVES, Optimiser, StackGroup, VesselSlots};
use nr_core::save::apply::{
    BuildRequest, PRESET_NAME_MAX_UNITS, RemoveOutcome, apply_builds, remove_presets,
};
use nr_core::save::profile::{Ownership, Profile, RELIC_SLOTS, Relic};
use nr_core::stacking::StackTable;
use nr_core::weights::{Hero, WeightProfile};

use crate::api::{GameData, LoadedProfile, parse_save, vessel_states};

/// Names of presets written by this tool start with one of these.
pub const TEST_PREFIXES: [&str; 4] = ["T9 ", "T3 ", "T6 ", "T2 "];

/// Heroes tried in this order unless `--hero` is given: Wylder, Ironeye, then
/// the others.
pub const DEFAULT_HERO_ORDER: [u8; 10] = [1, 3, 2, 4, 5, 6, 7, 8, 9, 10];

const HERO_NAMES: [&str; 10] = [
    "Wylder",
    "Guardian",
    "Ironeye",
    "Duchess",
    "Raider",
    "Revenant",
    "Recluse",
    "Executor",
    "Scholar",
    "Undertaker",
];

const COLOUR_NAMES: [&str; 5] = ["red", "blue", "yellow", "green", "any"];

/// How many triggered effects T2 prepares.
const T2_EFFECTS: usize = 3;
/// How many relics of one kind are considered when looking for a loadout.
const MAX_CANDIDATES: usize = 12;

/// Whether `name` is the name of a test preset.
pub fn is_test_name(name: &str) -> bool {
    TEST_PREFIXES.iter().any(|p| name.starts_with(p))
}

fn hero_name(hero: u8) -> &'static str {
    HERO_NAMES
        .get(usize::from(hero).wrapping_sub(1))
        .copied()
        .unwrap_or("?")
}

fn colour_name(c: i64) -> &'static str {
    usize::try_from(c)
        .ok()
        .and_then(|c| COLOUR_NAMES.get(c))
        .copied()
        .unwrap_or("?")
}

fn fmt_num(v: f64) -> String {
    let s = format!("{v:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn tidy(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------
// Lexicon: names and numbers of effects, relics and vessels
// ---------------------------------------------------------------------------

/// Display names and the numbers behind every effect (from `Texts` and
/// `SpEffectParam`), digested once so the selection stays a pure function.
#[derive(Debug, Clone, Default)]
pub struct Lexicon {
    /// Effect id -> name (whitespace normalised).
    pub effects: HashMap<u32, String>,
    /// Relic type id -> name.
    pub relics: HashMap<u32, String>,
    /// Vessel id -> name.
    pub vessels: HashMap<u32, String>,
    /// Effect id -> non-neutral `SpEffectParam` fields of its passive
    /// SpEffects and the SpEffects they trigger (three hops).
    pub modifiers: HashMap<u32, Vec<(String, f32)>>,
}

fn collect_modifiers(
    reg: &Regulation,
    sp: i32,
    depth: usize,
    seen: &mut HashSet<i32>,
    out: &mut Vec<(String, f32)>,
) {
    let Some(row) = reg.sp_effect(sp) else { return };
    if !seen.insert(sp) {
        return;
    }
    out.extend(row.modifiers.iter().map(|m| (m.field.to_owned(), m.value)));
    if depth < 3 {
        for &t in &row.triggers {
            collect_modifiers(reg, t, depth + 1, seen, out);
        }
    }
}

impl Lexicon {
    /// Reads the names of `texts` and the effect numbers of `reg`.
    pub fn from_game(reg: &Regulation, texts: &Texts) -> Lexicon {
        let mut lex = Lexicon::default();
        for e in reg.effects() {
            let Ok(id) = u32::try_from(e.id) else {
                continue;
            };
            if let Some(n) = texts.effect_name(e.attach_text_id) {
                lex.effects.insert(id, tidy(n));
            }
            let mut mods = Vec::new();
            let mut seen = HashSet::new();
            for sp in e.passive_sp_effect_ids.into_iter().filter(|&s| s > 0) {
                collect_modifiers(reg, sp, 0, &mut seen, &mut mods);
            }
            if !mods.is_empty() {
                lex.modifiers.insert(id, mods);
            }
        }
        for r in reg.relics() {
            if let (Ok(id), Some(n)) = (u32::try_from(r.id), texts.relic_name(r.id)) {
                lex.relics.insert(id, tidy(n));
            }
        }
        for v in reg.vessels() {
            if let (Ok(id), Some(n)) = (u32::try_from(v.id), texts.vessel_name(v.goods_id)) {
                lex.vessels.insert(id, tidy(n));
            }
        }
        lex
    }

    fn effect_name(&self, id: u32) -> String {
        self.effects
            .get(&id)
            .cloned()
            .unwrap_or_else(|| format!("effect {id}"))
    }

    fn relic_name(&self, type_id: u32) -> String {
        self.relics
            .get(&type_id)
            .cloned()
            .unwrap_or_else(|| format!("relic type {type_id}"))
    }

    fn vessel_name(&self, id: u32) -> String {
        self.vessels
            .get(&id)
            .cloned()
            .unwrap_or_else(|| format!("vessel {id}"))
    }

    fn mods(&self, id: u32) -> &[(String, f32)] {
        self.modifiers.get(&id).map_or(&[], Vec::as_slice)
    }

    /// Whether the effect plausibly changes weapon attack rating or damage,
    /// by its SpEffect fields or its name. Attribute bonuses count: they move
    /// the attack rating of any weapon that scales with them.
    fn touches_attack(&self, id: u32) -> bool {
        const SCALING_STATS: [&str; 5] = [
            "addStrengthStatus",
            "addDexterityStatus",
            "addMagicStatus",
            "addFaithStatus",
            "addLuckStatus",
        ];
        if self.mods(id).iter().any(|(f, _)| {
            f.to_ascii_lowercase().contains("attack") || SCALING_STATS.contains(&f.as_str())
        }) {
            return true;
        }
        let n = self.effect_name(id).to_ascii_lowercase();
        !n.contains("negation")
            && [
                "attack",
                "critical",
                "damage",
                "stance",
                "strength",
                "dexterity",
                "intelligence",
                "faith",
                "arcane",
            ]
            .iter()
            .any(|k| n.contains(k))
    }
}

// ---------------------------------------------------------------------------
// Plan
// ---------------------------------------------------------------------------

/// One preset to add.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedPreset {
    pub name: String,
    pub hero: u8,
    pub vessel_id: u32,
    /// Handles per slot, 0-2 normal, 3-5 deep, 0 = empty.
    pub relics: [u32; RELIC_SLOTS],
    /// What to read in game for this loadout.
    pub read: String,
    /// What the reading should be, per hypothesis.
    pub expected: String,
}

/// Whether a test could be prepared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Prepared,
    /// Prepared, but not exactly as asked (see the notes).
    Partial,
    NotPrepared,
}

/// One test (T2 .. T9) with its loadouts.
#[derive(Debug, Clone, PartialEq)]
pub struct TestGroup {
    pub id: &'static str,
    pub title: String,
    pub status: Status,
    /// Why these relics were chosen, and what could not be done.
    pub notes: Vec<String>,
    /// How to measure.
    pub procedure: Vec<String>,
    pub presets: Vec<PlannedPreset>,
}

impl TestGroup {
    fn new(id: &'static str, title: &str) -> Self {
        TestGroup {
            id,
            title: title.to_owned(),
            status: Status::NotPrepared,
            notes: Vec::new(),
            procedure: Vec::new(),
            presets: Vec::new(),
        }
    }
}

/// All tests.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub groups: Vec<TestGroup>,
}

impl Plan {
    /// Every preset, in test order.
    pub fn presets(&self) -> impl Iterator<Item = &PlannedPreset> {
        self.groups.iter().flat_map(|g| &g.presets)
    }
}

/// An effect the optimiser repeats across its top builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepeatedEffect {
    pub effect_id: u32,
    /// Copies beyond the first, summed over all builds.
    pub repeats: usize,
    /// Builds that carry the effect on two relics or more.
    pub builds: usize,
}

/// Counts, over the top builds of every hero and objective, the effects that
/// sit on two or more relics of one build (inert and curse entries excluded),
/// most repeated first.
pub fn repeated_effects(
    profile: &Profile,
    reg: &Regulation,
    weights: &WeightProfile,
    values: &dyn Fn(u32) -> f64,
    owned: &HashSet<u32>,
) -> Vec<RepeatedEffect> {
    let opt = Optimiser::new(profile, reg, weights)
        .with_owned_vessels(owned.clone())
        .with_values(values);
    let mut tally: BTreeMap<u32, (usize, usize)> = BTreeMap::new();
    for hero_type in 1..=10u8 {
        let Some(hero) = Hero::from_hero_type(hero_type) else {
            continue;
        };
        for objective in OBJECTIVES {
            for build in opt.optimise(hero, objective) {
                let mut count: HashMap<u32, usize> = HashMap::new();
                for relic in build.slots.iter().flatten() {
                    for e in relic.effects.iter().filter(|e| !e.curse && !e.inert) {
                        *count.entry(e.effect_id).or_default() += 1;
                    }
                }
                for (id, n) in count.into_iter().filter(|&(_, n)| n >= 2) {
                    let t = tally.entry(id).or_default();
                    t.0 += n - 1;
                    t.1 += 1;
                }
            }
        }
    }
    let mut out: Vec<RepeatedEffect> = tally
        .into_iter()
        .map(|(effect_id, (repeats, builds))| RepeatedEffect {
            effect_id,
            repeats,
            builds,
        })
        .collect();
    out.sort_by(|a, b| (b.repeats, b.builds, a.effect_id).cmp(&(a.repeats, a.builds, b.effect_id)));
    out
}

/// Everything selection needs.
pub struct Ctx<'a> {
    pub profile: &'a Profile,
    pub reg: &'a Regulation,
    pub lex: &'a Lexicon,
    /// Vessels the save shows as owned.
    pub owned: &'a HashSet<u32>,
    /// Heroes in order of preference; a test uses the first hero that works.
    pub heroes: Vec<u8>,
    /// [`repeated_effects`] of the same save.
    pub repeats: &'a [RepeatedEffect],
}

/// A relic with what slot matching needs.
#[derive(Debug, Clone, Copy)]
struct Fit {
    handle: u32,
    colour: u8,
    deep: bool,
}

fn slot_colour(v: &VesselSlots, slot: usize) -> i8 {
    if slot < 3 {
        v.normal[slot]
    } else {
        v.deep[slot - 3]
    }
}

/// Puts the relics, in the given order, into the lowest free slots they fit
/// (normal relics 0-2, deep relics 3-5; colour equal or slot colour 4).
fn assign(v: &VesselSlots, relics: &[Fit]) -> Option<[u32; RELIC_SLOTS]> {
    fn go(v: &VesselSlots, relics: &[Fit], slots: &mut [u32; RELIC_SLOTS]) -> bool {
        let Some((r, rest)) = relics.split_first() else {
            return true;
        };
        let range = if r.deep { 3..6 } else { 0..3 };
        for s in range {
            let c = slot_colour(v, s);
            if slots[s] == 0 && (c == 4 || c == r.colour as i8) {
                slots[s] = r.handle;
                if go(v, rest, slots) {
                    return true;
                }
                slots[s] = 0;
            }
        }
        false
    }
    let mut slots = [0; RELIC_SLOTS];
    go(v, relics, &mut slots).then_some(slots)
}

/// `a` then `b` unless equal: ids of one test in one list.
fn pairs<T: Copy>(items: &[T]) -> Vec<(T, T)> {
    let mut out = Vec::new();
    for i in 0..items.len() {
        for j in i + 1..items.len() {
            out.push((items[i], items[j]));
        }
    }
    out
}

/// Names that mark an effect as triggered / conditional (ADR 0006 addendum,
/// T2): HP/FP restoration, art gauge, weapon-count conditions, damage taken,
/// low HP and the like.
const TRIGGERED_WORDS: [&str; 14] = [
    "restoration",
    "restore",
    "recovery",
    "art gauge",
    "3+",
    "taking attacks",
    "after taking",
    "defeating enemies",
    "successive",
    "at low hp",
    "when facing",
    "earn runes",
    "guarding",
    "post-damage",
];

/// What the compilations say about a triggered effect (addendum T2).
const COMPILATION_FLAGS: [(&str, &str); 6] = [
    (
        "successive",
        "compilations: stacks (Sheet S Yes, Sheet C YES, relics.pro Yes)",
    ),
    (
        "low hp",
        "compilations: stacks (Sheet S Yes, Sheet C YES, relics.pro Yes)",
    ),
    (
        "art gauge",
        "compilations: does not stack (Sheet S/C No; tester jusafuto: does not stack)",
    ),
    (
        "3+",
        "compilations: does not stack (Sheet S/C No; tester Historical_Rock_9973: does not stack)",
    ),
    (
        "restoration upon",
        "compilations: does not stack for weapon-type HP/FP restoration (Sheet S/C No)",
    ),
    (
        "taking attacks",
        "compilations: does not stack (Sheet S/C No)",
    ),
];

/// Starting-armament clash classes (addendum T3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clash {
    Affinity,
    Skill,
}

fn clash_kind(name: &str) -> Option<Clash> {
    let n = name.to_ascii_lowercase();
    if n.contains("starting armament") && (n.contains("deals") || n.contains("inflicts")) {
        Some(Clash::Affinity)
    } else if n.contains("armament's skill") {
        Some(Clash::Skill)
    } else {
        None
    }
}

/// Short recognisable tag of an effect name for preset names: the first three
/// significant words, three letters each (`HP`/`FP` kept), at most 12 chars.
fn abbr(name: &str) -> String {
    const SKIP: [&str; 12] = [
        "upon", "for", "of", "the", "a", "and", "to", "with", "when", "while", "at", "is",
    ];
    let tag: String = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !SKIP.contains(&w.to_ascii_lowercase().as_str()))
        .take(3)
        .map(|w| {
            if w.chars().count() <= 3 {
                w.to_ascii_uppercase()
            } else {
                let mut c = w.chars();
                let head: String = c.by_ref().take(1).collect::<String>().to_uppercase();
                head + &c.take(2).collect::<String>().to_ascii_lowercase()
            }
        })
        .collect();
    let tag: String = tag.chars().take(12).collect();
    if tag.is_empty() { "X".to_owned() } else { tag }
}

impl<'a> Ctx<'a> {
    fn fit(&self, r: &Relic) -> Option<Fit> {
        let colour = self.reg.relic(r.real_item_id as i32)?.color;
        Some(Fit {
            handle: r.ga_handle,
            colour,
            deep: r.is_deep,
        })
    }

    fn effect(&self, id: u32) -> Option<&EffectParam> {
        self.reg.effect(id as i32)
    }

    /// Whether every effect and curse of the relic is known to the regulation
    /// (an unknown id would show up as nothing in game).
    fn known(&self, r: &Relic) -> bool {
        r.effects
            .iter()
            .chain(&r.curses)
            .flatten()
            .all(|&e| self.effect(e).is_some())
            && self.reg.relic(r.real_item_id as i32).is_some()
    }

    fn allows(&self, hero: u8, effect: u32) -> bool {
        self.effect(effect).is_some_and(|e| e.allows_hero(hero))
    }

    /// Owned vessels of the hero, own ones first.
    fn vessels_for(&self, hero: u8) -> Vec<VesselSlots> {
        let Some(h) = Hero::from_hero_type(hero) else {
            return Vec::new();
        };
        let weights = WeightProfile::default();
        let mut v = Optimiser::new(self.profile, self.reg, &weights)
            .with_owned_vessels(self.owned.clone())
            .vessels(h);
        let own = |s: &VesselSlots| {
            self.reg
                .vessel(s.vessel_id as i32)
                .is_some_and(|p| i16::from(p.hero_type) == i16::from(hero))
        };
        v.sort_by_key(|s| (!own(s), s.vessel_id));
        v
    }

    /// First vessel of `hero` that holds every loadout, with the slot
    /// assignment of each.
    fn vessel_for(
        &self,
        hero: u8,
        loadouts: &[Vec<&Relic>],
    ) -> Option<(VesselSlots, Vec<[u32; RELIC_SLOTS]>)> {
        let fits: Vec<Vec<Fit>> = loadouts
            .iter()
            .map(|l| l.iter().map(|r| self.fit(r)).collect::<Option<Vec<_>>>())
            .collect::<Option<_>>()?;
        self.vessels_for(hero).into_iter().find_map(|v| {
            let all: Option<Vec<_>> = fits.iter().map(|f| assign(&v, f)).collect();
            all.map(|a| (v, a))
        })
    }

    /// Distracting effects of a relic besides the one under test: attack
    /// effects weigh most, then other effects and curses. With a hero, effects
    /// the hero cannot use (greyed out in game) cost nothing.
    fn noise(&self, r: &Relic, hero: Option<u8>, keep: &[u32], extra: &dyn Fn(u32) -> u32) -> u32 {
        let fx: u32 = r
            .effects
            .iter()
            .flatten()
            .filter(|e| !keep.contains(e) && hero.is_none_or(|h| self.allows(h, **e)))
            .map(|&e| 1 + if self.lex.touches_attack(e) { 4 } else { 0 } + extra(e))
            .sum();
        let cu: u32 = r
            .curses
            .iter()
            .flatten()
            .filter(|e| !keep.contains(e))
            .count() as u32;
        fx + 3 * cu
    }

    fn relic_line(&self, r: &Relic, hero: u8) -> String {
        let colour = self
            .reg
            .relic(r.real_item_id as i32)
            .map_or("?", |p| colour_name(p.color.into()));
        let list = |ids: &[Option<u32>; 3]| -> String {
            ids.iter()
                .flatten()
                .map(|&e| {
                    let grey = if self.allows(hero, e) {
                        ""
                    } else {
                        " [greyed for this hero]"
                    };
                    format!("{} ({e}){grey}", self.lex.effect_name(e))
                })
                .collect::<Vec<_>>()
                .join("; ")
        };
        let mut s = format!(
            "`{:#010x}` {} [{colour}{}]: {}",
            r.ga_handle,
            self.lex.relic_name(r.real_item_id),
            if r.is_deep { ", deep" } else { "" },
            list(&r.effects),
        );
        if r.curses.iter().any(Option::is_some) {
            let _ = write!(s, " | curses: {}", list(&r.curses));
        }
        s
    }

    fn preset(
        &self,
        name: &str,
        hero: u8,
        vessel: &VesselSlots,
        relics: [u32; RELIC_SLOTS],
        read: &str,
        expected: &str,
    ) -> PlannedPreset {
        PlannedPreset {
            name: name.to_owned(),
            hero,
            vessel_id: vessel.vessel_id,
            relics,
            read: read.to_owned(),
            expected: expected.to_owned(),
        }
    }

    /// First hero of the preference list present in the profile for which `f`
    /// finds something.
    fn first_hero<T>(&self, mut f: impl FnMut(u8) -> Option<T>) -> Option<(u8, T)> {
        self.heroes
            .iter()
            .copied()
            .filter(|&h| self.profile.hero(h).is_some())
            .find_map(|h| f(h).map(|t| (h, t)))
    }

    // -----------------------------------------------------------------------
    // T9 curses
    // -----------------------------------------------------------------------

    /// What to read for a curse and the 1x / 2x values, from its SpEffect.
    fn curse_reading(&self, curse: u32) -> (String, String, String) {
        let name = self.lex.effect_name(curse);
        let mods = self.lex.mods(curse);
        let stats: Vec<(&str, f32)> = mods
            .iter()
            .filter_map(|(f, v)| {
                let stat = match f.as_str() {
                    "addLifeForceStatus" => "Vigor",
                    "addWillpowerStatus" => "Mind",
                    "addEndureStatus" => "Endurance",
                    "addVitalityStatus" => "Vitality",
                    "addStrengthStatus" => "Strength",
                    "addDexterityStatus" => "Dexterity",
                    "addMagicStatus" => "Intelligence",
                    "addFaithStatus" => "Faith",
                    "addLuckStatus" => "Arcane",
                    _ => return None,
                };
                Some((stat, *v))
            })
            .collect();
        if !stats.is_empty() {
            let names: Vec<&str> = stats.iter().map(|s| s.0).collect();
            let one: Vec<String> = stats.iter().map(|s| fmt_num(s.1.into())).collect();
            let two: Vec<String> = stats
                .iter()
                .map(|s| fmt_num(f64::from(s.1) * 2.0))
                .collect();
            return (
                format!("{} on the stats screen", names.join(" and ")),
                format!("{} each", one.join(" / ")),
                format!(
                    "{} each if penalties add; {} if a copy counts once",
                    two.join(" / "),
                    one.join(" / ")
                ),
            );
        }
        if let Some((_, v)) = mods
            .iter()
            .find(|(f, _)| f == "changeHpEstusFlaskCorrectRate")
        {
            let v = f64::from(*v);
            return (
                "HP restored by one flask of Crimson Tears (same flask, same HP missing)".into(),
                format!("x{}", fmt_num(v)),
                format!(
                    "x{} if the two penalties multiply, x{} if they add, x{} if a copy counts once",
                    fmt_num(v * v),
                    fmt_num(1.0 - 2.0 * (1.0 - v)),
                    fmt_num(v)
                ),
            );
        }
        let l = name.to_ascii_lowercase();
        let status = [
            "poison",
            "frost",
            "rot",
            "blood loss",
            "death",
            "sleep",
            "madness",
        ]
        .into_iter()
        .find(|s| l.contains(s))
        .unwrap_or("status");
        if l.contains("below max hp") {
            (
                format!(
                    "time from the first loss of HP until the {status} bar fills (stand still, HP below max, same enemy-free spot)"
                ),
                "time t".into(),
                "about t/2 if the two copies add, t if a copy counts once".into(),
            )
        } else if l.contains("buildup") {
            (
                format!(
                    "the {status} bar fill right after one identical hit taken (same enemy attack, same position)"
                ),
                "fill f".into(),
                "about 2f if the two copies add, f if a copy counts once".into(),
            )
        } else {
            (
                format!(
                    "the effect of `{name}` as the game describes it (no number on the stats screen)"
                ),
                "effect e".into(),
                "twice e if the copies add, e if a copy counts once".into(),
            )
        }
    }

    fn t9_candidates(&self) -> Vec<(u32, Vec<&'a Relic>)> {
        let mut by: BTreeMap<u32, Vec<&Relic>> = BTreeMap::new();
        for r in self
            .profile
            .relics
            .iter()
            .filter(|r| r.is_deep && self.known(r))
        {
            let mut seen = HashSet::new();
            for &c in r.curses.iter().flatten().filter(|c| seen.insert(**c)) {
                by.entry(c).or_default().push(r);
            }
        }
        let rank = |c: u32| -> (u8, u8) {
            let n = self.lex.effect_name(c).to_ascii_lowercase();
            let named = if n.contains("reduced strength and intelligence") {
                0
            } else if n.contains("reduced flask hp restoration") {
                1
            } else {
                2
            };
            let readable = self.lex.mods(c).iter().any(|(f, _)| {
                f.starts_with("add") && f.ends_with("Status")
                    || f == "changeHpEstusFlaskCorrectRate"
            });
            (named, u8::from(!readable))
        };
        let mut out: Vec<_> = by.into_iter().filter(|(_, v)| v.len() >= 2).collect();
        let cost = |rs: &[&Relic], c: u32| -> u32 {
            pairs(rs)
                .into_iter()
                .map(|(a, b)| self.noise(a, None, &[c], &|_| 0) + self.noise(b, None, &[c], &|_| 0))
                .min()
                .unwrap_or(u32::MAX)
        };
        out.sort_by_key(|(c, rs)| {
            (
                rank(*c),
                std::cmp::Reverse(rs.len().min(2)),
                cost(rs, *c),
                *c,
            )
        });
        out
    }

    /// Pairs of relics carrying `curse`, the cleanest first. Within a pair the
    /// first relic is the heavier one (it is the shared one-copy baseline).
    fn t9_pairs(&self, curse: u32, rs: &[&'a Relic]) -> Vec<(&'a Relic, &'a Relic)> {
        let mut rs: Vec<&Relic> = rs.to_vec();
        rs.sort_by_key(|r| (self.noise(r, None, &[curse], &|_| 0), r.ga_handle));
        rs.truncate(MAX_CANDIDATES);
        let mut ps: Vec<(u32, &Relic, &Relic)> = pairs(&rs)
            .into_iter()
            .map(|(a, b)| {
                let (na, nb) = (
                    self.noise(a, None, &[curse], &|_| 0),
                    self.noise(b, None, &[curse], &|_| 0),
                );
                if na >= nb {
                    (na + nb, a, b)
                } else {
                    (na + nb, b, a)
                }
            })
            .collect();
        ps.sort_by_key(|(c, a, b)| (*c, a.ga_handle, b.ga_handle));
        ps.into_iter().map(|(_, a, b)| (a, b)).collect()
    }

    fn plan_t9(&self) -> TestGroup {
        let mut g = TestGroup::new(
            "T9",
            "Curses: one deep relic against two deep relics with the same curse",
        );
        let cands = self.t9_candidates();
        if cands.is_empty() {
            g.notes.push(
                "No two deep relics in this save carry the same curse id, so a 1x / 2x pair of the same curse cannot be built."
                    .into(),
            );
            return g;
        }
        let found = self.first_hero(|hero| {
            for (curse, rs) in &cands {
                for (a, b) in self.t9_pairs(*curse, rs) {
                    if let Some(v) = self.vessel_for(hero, &[vec![a], vec![a, b]]) {
                        return Some((*curse, a, b, v));
                    }
                }
            }
            None
        });
        let Some((hero, (curse, a, b, (vessel, slots)))) = found else {
            g.notes.push(
                "Deep relics share curse ids, but no owned vessel of any preferred hero has deep slot colours that fit a pair."
                    .into(),
            );
            return g;
        };
        // A second curse shared with one of the two relics, for a bonus pair.
        let second = cands
            .iter()
            .filter(|(c, _)| *c != curse)
            .find_map(|(c2, rs)| {
                for base in [a, b] {
                    if !rs.iter().any(|r| r.ga_handle == base.ga_handle) {
                        continue;
                    }
                    let partners: Vec<&Relic> = rs
                        .iter()
                        .copied()
                        .filter(|r| r.ga_handle != base.ga_handle)
                        .collect();
                    for p in partners {
                        if let Some((v2, s2)) = self.vessel_for(hero, &[vec![base, p]]) {
                            return Some((*c2, base, p, v2, s2));
                        }
                    }
                }
                None
            });
        // The shared baseline is the relic that also carries the second curse.
        let (base, other) = match &second {
            Some((_, base, ..)) if base.ga_handle == b.ga_handle => (b, a),
            _ => (a, b),
        };
        let (vessel, slots) = if base.ga_handle == a.ga_handle {
            (vessel, slots)
        } else {
            self.vessel_for(hero, &[vec![base], vec![base, other]])
                .unwrap_or((vessel, slots))
        };

        let (read, one, two) = self.curse_reading(curse);
        let cname = self.lex.effect_name(curse);
        g.status = Status::Prepared;
        g.notes.push(format!(
            "Curse under test: {cname} ({curse}); the save owns it on {} deep relics. The addendum's preferred curses (Reduced Strength and Intelligence, Reduced Flask HP Restoration) are not owned twice, so this is the best duplicate: it is ranked by readable effect, then by the cleanest pair.",
            cands.iter().find(|c| c.0 == curse).map_or(0, |c| c.1.len())
        ));
        g.notes.push(format!(
            "1x = {}; 2x adds {}. Everything the second relic adds besides the curse is listed in the preset tables; only the curse is meant to change what you read.",
            self.lex.relic_name(base.real_item_id),
            self.lex.relic_name(other.real_item_id)
        ));
        g.procedure.push(format!("Read: {read}."));
        g.procedure.push(
            "Equip `T9 curse 1x`, read; equip `T9 curse 2x`, read again. Nothing else changes between the two readings (same hero, same vessel, same weapons)."
                .into(),
        );
        g.presets.push(self.preset(
            "T9 curse 1x",
            hero,
            &vessel,
            slots[0],
            &read,
            &format!("1x: {one}"),
        ));
        g.presets.push(self.preset(
            "T9 curse 2x",
            hero,
            &vessel,
            slots[1],
            &read,
            &format!("2x: {two}"),
        ));
        if let Some((c2, base2, p2, v2, s2)) = second {
            let (read2, one2, two2) = self.curse_reading(c2);
            g.notes.push(format!(
                "Bonus pair for the second duplicate curse {} ({c2}), sharing the one-copy baseline: `T9 curse 2xB` = {} + {}. Read: {read2}; 1x (the baseline preset): {one2}; 2xB: {two2}.",
                self.lex.effect_name(c2),
                self.lex.relic_name(base2.real_item_id),
                self.lex.relic_name(p2.real_item_id)
            ));
            g.presets.push(self.preset(
                "T9 curse 2xB",
                hero,
                &v2,
                s2[0],
                &format!("{read2} (curse {c2}); the baseline for it is `T9 curse 1x`"),
                &format!("2xB: {two2}"),
            ));
        }
        g
    }

    // -----------------------------------------------------------------------
    // T3 left-most rule
    // -----------------------------------------------------------------------

    /// Relics of one clash class: exactly one clash effect of `kind`, the
    /// effect exclusive and allowed for `hero`.
    fn clash_relics(&self, hero: u8, kind: Clash, deep: bool) -> Vec<(&'a Relic, u32, i32)> {
        let mut out = Vec::new();
        for r in self
            .profile
            .relics
            .iter()
            .filter(|r| r.is_deep == deep && self.known(r))
        {
            let clashing: Vec<u32> = r
                .effects
                .iter()
                .flatten()
                .copied()
                .filter(|&e| clash_kind(&self.lex.effect_name(e)) == Some(kind))
                .collect();
            let [e] = clashing[..] else { continue };
            let Some(p) = self.effect(e) else { continue };
            if p.exclusivity_id < 0 || !p.allows_hero(hero) {
                continue;
            }
            out.push((r, e, p.exclusivity_id));
        }
        out.sort_by_key(|(r, e, _)| (self.noise(r, Some(hero), &[*e], &|_| 0), r.ga_handle));
        out
    }

    fn plan_t3(&self) -> TestGroup {
        let mut g = TestGroup::new(
            "T3",
            "Left-most rule for clashing starting-armament affinity / skill relics",
        );
        g.procedure.push(
            "On the preset's stats / equipment screen look at the starting armament: which affinity (or which skill) does it show, and which of the two relics carries the red exclamation mark."
                .into(),
        );
        g.procedure.push(
            "The A and B presets of a pair hold the same two relics with their order swapped."
                .into(),
        );

        // Cross-slot: a normal and a deep relic clash, then the roles swapped.
        let cross = self.first_hero(|hero| {
            for kind in [Clash::Affinity, Clash::Skill] {
                let norm = self.clash_relics(hero, kind, false);
                let deep = self.clash_relics(hero, kind, true);
                for &(n1, e1, x1) in &norm {
                    for &(d1, e2, x2) in &deep {
                        if x1 != x2 || e1 == e2 {
                            continue;
                        }
                        // The swap: a normal relic with e2 and a deep one with e1.
                        let n2 = norm.iter().find(|t| t.1 == e2).map(|t| t.0);
                        let d2 = deep.iter().find(|t| t.1 == e1).map(|t| t.0);
                        let (Some(n2), Some(d2)) = (n2, d2) else {
                            continue;
                        };
                        let a = self.vessel_for(hero, &[vec![n1, d1]]);
                        let b = self.vessel_for(hero, &[vec![n2, d2]]);
                        if let (Some(a), Some(b)) = (a, b) {
                            return Some((kind, e1, e2, a, b));
                        }
                    }
                }
            }
            None
        });
        if let Some((hero, (kind, e1, e2, (va, sa), (vb, sb)))) = cross {
            g.status = Status::Prepared;
            let k = if kind == Clash::Affinity {
                "affinity"
            } else {
                "skill"
            };
            let (n1, n2) = (self.lex.effect_name(e1), self.lex.effect_name(e2));
            g.notes.push(format!(
                "Cross-slot {k} clash: {n1} on a normal relic against {n2} on a deep relic; in B the roles are swapped ({n2} on the normal relic, {n1} on the deep one)."
            ));
            let read = "the starting armament's affinity / skill, and which relic has the red mark";
            g.presets.push(self.preset(
                "T3 norm+deep A",
                hero,
                &va,
                sa[0],
                read,
                &format!("normal slot wins -> {n1}; deep slot wins -> {n2}"),
            ));
            g.presets.push(self.preset(
                "T3 norm+deep B",
                hero,
                &vb,
                sb[0],
                read,
                &format!("normal slot wins -> {n2}; deep slot wins -> {n1}"),
            ));
            return g;
        }

        g.notes.push(
            "Normal against deep slots cannot be prepared: no deep relic in this save carries a starting-armament affinity or skill effect (the game can roll them on deep relics, this save has none). Closest feasible variant below: two clashing relics in two normal slots, then their order swapped, which tests the left-most rule by slot position (the other half of the addendum's open question)."
                .into(),
        );
        let mut any = false;
        for (kind, tag, label) in [
            (Clash::Affinity, "imbue", "affinity"),
            (Clash::Skill, "skill", "skill"),
        ] {
            let found = self.first_hero(|hero| {
                let relics = self.clash_relics(hero, kind, false);
                let mut best: Option<(u32, &Relic, u32, &Relic, u32)> = None;
                for ((r1, e1, x1), (r2, e2, x2)) in pairs(&relics) {
                    let same_colour =
                        self.fit(r1).map(|f| f.colour) == self.fit(r2).map(|f| f.colour);
                    if x1 != x2 || e1 == e2 || !same_colour {
                        continue;
                    }
                    let cost = self.noise(r1, Some(hero), &[e1], &|_| 0)
                        + self.noise(r2, Some(hero), &[e2], &|_| 0);
                    if best.is_some_and(|b| b.0 <= cost) {
                        continue;
                    }
                    // Both orders must fit one vessel.
                    if self
                        .vessel_for(hero, &[vec![r1, r2], vec![r2, r1]])
                        .is_some()
                    {
                        best = Some((cost, r1, e1, r2, e2));
                    }
                }
                let (_, r1, e1, r2, e2) = best?;
                let (v, s) = self.vessel_for(hero, &[vec![r1, r2], vec![r2, r1]])?;
                Some((r1, e1, r2, e2, v, s))
            });
            let Some((hero, (r1, e1, r2, e2, v, s))) = found else {
                g.notes.push(format!(
                    "No pair of {label} relics with different effects, one colour and allowed for a preferred hero fits a vessel in both orders."
                ));
                continue;
            };
            any = true;
            let (n1, n2) = (self.lex.effect_name(e1), self.lex.effect_name(e2));
            let read = "the starting armament's affinity / skill, and which relic has the red mark";
            g.notes.push(format!(
                "{label}: {} (`{:#010x}`, {n1}) and {} (`{:#010x}`, {n2}).",
                self.lex.relic_name(r1.real_item_id),
                r1.ga_handle,
                self.lex.relic_name(r2.real_item_id),
                r2.ga_handle
            ));
            let name_a = format!("T3 {tag} A");
            let name_b = format!("T3 {tag} B");
            g.presets.push(self.preset(
                &name_a,
                hero,
                &v,
                s[0],
                read,
                &format!("left-most wins: {n1} shown, red mark on the right relic ({n2})"),
            ));
            g.presets.push(self.preset(
                &name_b,
                hero,
                &v,
                s[1],
                read,
                &format!("left-most wins: {n2} shown, red mark on the right relic ({n1})"),
            ));
        }
        g.status = if any {
            Status::Partial
        } else {
            Status::NotPrepared
        };
        g
    }

    // -----------------------------------------------------------------------
    // T6 multiplicative attack
    // -----------------------------------------------------------------------

    /// Physical attack rate of a pure physical attack-up effect.
    fn phys_rate(&self, id: u32) -> Option<f32> {
        match self.lex.mods(id) {
            [(f, v)] if f == "physicsAttackRate" => Some(*v),
            _ => None,
        }
    }

    fn plan_t6(&self) -> TestGroup {
        let mut g = TestGroup::new(
            "T6",
            "Multiplicative attack: 0, 1, 2 (and 3) copies of one physical attack-up effect",
        );
        // Effects carried by two relics or more, highest tier first.
        let mut by: BTreeMap<u32, Vec<&Relic>> = BTreeMap::new();
        for r in self.profile.relics.iter().filter(|r| self.known(r)) {
            let mut seen = HashSet::new();
            for &e in r.effects.iter().flatten().filter(|e| seen.insert(**e)) {
                let free = self
                    .effect(e)
                    .is_some_and(|p| StackGroup::of(p, StackTable::builtin()).is_none());
                if free && self.phys_rate(e).is_some() {
                    by.entry(e).or_default().push(r);
                }
            }
        }
        let mut effects: Vec<(u32, f32, Vec<&Relic>)> = by
            .into_iter()
            .filter(|(_, v)| v.len() >= 2)
            .map(|(e, v)| (e, self.phys_rate(e).unwrap_or(1.0), v))
            .collect();
        effects.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        if effects.is_empty() {
            g.notes
                .push("No physical attack-up effect is carried by two relics of this save.".into());
            return g;
        }
        let found = self.first_hero(|hero| {
            for (e, rate, rs) in &effects {
                let mut rs = rs.clone();
                rs.sort_by_key(|r| (self.noise(r, Some(hero), &[*e], &|_| 0), r.ga_handle));
                rs.truncate(MAX_CANDIDATES);
                // Per vessel, add the cleanest relics while they fit; keep the
                // vessel that holds the most relics, then the least noise.
                let mut best: Option<(usize, u32, Vec<&Relic>, VesselSlots)> = None;
                for v in self.vessels_for(hero) {
                    let mut chosen: Vec<&Relic> = Vec::new();
                    for r in &rs {
                        let mut next = chosen.clone();
                        next.push(r);
                        let fits: Option<Vec<Fit>> = next.iter().map(|r| self.fit(r)).collect();
                        if fits.is_some_and(|f| assign(&v, &f).is_some()) && chosen.len() < 3 {
                            chosen = next;
                        }
                    }
                    let noise: u32 = chosen
                        .iter()
                        .map(|r| self.noise(r, Some(hero), &[*e], &|_| 0))
                        .sum();
                    let better = best.as_ref().is_none_or(|b| {
                        (chosen.len(), std::cmp::Reverse(noise)) > (b.0, std::cmp::Reverse(b.1))
                    });
                    if chosen.len() >= 2 && better {
                        best = Some((chosen.len(), noise, chosen, v));
                    }
                }
                if let Some((_, _, chosen, v)) = best {
                    return Some((*e, *rate, chosen, v));
                }
            }
            None
        });
        let Some((hero, (effect, rate, chosen, vessel))) = found else {
            g.notes.push(
                "Relics share a physical attack-up effect, but no owned vessel of a preferred hero holds two of them."
                    .into(),
            );
            return g;
        };
        let ename = self.lex.effect_name(effect);
        let r = f64::from(rate);
        let copies = chosen.len();
        g.status = Status::Prepared;
        g.notes.push(format!(
            "Effect: {ename} ({effect}), SpEffect physicsAttackRate = {}; the save has it on {} relics. It is the highest tier owned twice (higher tiers are owned once or not at all). Relics chosen for the fewest other effects touching attack:",
            fmt_num(r),
            effects.iter().find(|e| e.0 == effect).map_or(0, |e| e.2.len())
        ));
        for c in &chosen {
            g.notes.push(format!(
                "- {} [other attack-related effects: {}]",
                self.relic_line(c, hero),
                c.effects
                    .iter()
                    .flatten()
                    .filter(|&&e| {
                        e != effect && self.allows(hero, e) && self.lex.touches_attack(e)
                    })
                    .count()
            ));
        }
        if chosen.iter().any(|c| {
            c.effects
                .iter()
                .flatten()
                .any(|&e| e != effect && self.allows(hero, e) && self.lex.touches_attack(e))
        }) {
            g.status = Status::Partial;
            g.notes.push(
                "At least one chosen relic also carries an effect that may touch attack; no cleaner relic fits the vessel."
                    .into(),
            );
        }
        g.procedure.push(
            "Equip the same weapon in every loadout (do not change level, weapon upgrade or talismans between readings) and read the weapon's attack rating (physical) on the stats screen. Write the 0x value down first: everything else is its multiple."
                .into(),
        );
        g.procedure.push(format!(
            "Expected, with AR0 = the 0x reading: 1x = AR0 x {}; 2x = AR0 x {} if the copies multiply, AR0 x {} if they add, AR0 x {} if the second copy counts for nothing.",
            fmt_num(r),
            fmt_num(r * r),
            fmt_num(1.0 + 2.0 * (r - 1.0)),
            fmt_num(r)
        ));
        if copies == 3 {
            g.procedure.push(format!(
                "3x = AR0 x {} multiplicative, AR0 x {} additive.",
                fmt_num(r * r * r),
                fmt_num(1.0 + 3.0 * (r - 1.0))
            ));
        }
        g.procedure.push(
            "The displayed attack rating is an integer and the difference between hypotheses is about 0.4% for 2x, so use a weapon with a high rating (a level-1 weapon may not resolve it); the 3x loadout, when present, doubles the gap."
                .into(),
        );
        let loadouts: Vec<Vec<&Relic>> = (0..=copies).map(|n| chosen[..n].to_vec()).collect();
        let Some(fits) = loadouts
            .iter()
            .map(|l| l.iter().map(|r| self.fit(r)).collect::<Option<Vec<_>>>())
            .collect::<Option<Vec<_>>>()
        else {
            return g;
        };
        let read = "physical attack rating of the weapon on the stats screen";
        for (n, fit) in fits.iter().enumerate() {
            let Some(slots) = assign(&vessel, fit) else {
                continue;
            };
            let expected = match n {
                0 => "AR0".to_owned(),
                1 => format!("AR0 x {}", fmt_num(r)),
                k => format!(
                    "AR0 x {} (multiply) / x {} (add) / x {} (once)",
                    fmt_num(r.powi(k as i32)),
                    fmt_num(1.0 + k as f64 * (r - 1.0)),
                    fmt_num(r)
                ),
            };
            g.presets.push(self.preset(
                &format!("T6 atk {n}x"),
                hero,
                &vessel,
                slots,
                read,
                &expected,
            ));
        }
        g
    }

    // -----------------------------------------------------------------------
    // T2 triggered effects
    // -----------------------------------------------------------------------

    fn is_triggered(&self, id: u32) -> bool {
        let Some(p) = self.effect(id) else {
            return false;
        };
        if StackGroup::of(p, StackTable::builtin()).is_some() {
            return false;
        }
        let n = self.lex.effect_name(id).to_ascii_lowercase();
        // An effect that only helps allies cannot be read on the tester.
        !n.contains("not for self") && TRIGGERED_WORDS.iter().any(|w| n.contains(w))
    }

    fn t2_measure(&self, effect: u32) -> (String, String) {
        let name = self.lex.effect_name(effect);
        let n = name.to_ascii_lowercase();
        let flag = COMPILATION_FLAGS
            .iter()
            .find(|(k, _)| n.contains(k))
            .map_or("compilations: no flag for this effect", |f| f.1)
            .to_owned();
        let what = if n.contains("slowly") {
            "Stand still on a hit-free spot below the HP threshold the effect names and read the HP regained over 20 seconds (compare the 1x and 2x readings; the addendum expects 2 HP/s for one copy of a plain regeneration)."
        } else if n.contains("fp restoration") {
            "Empty most of your FP, then make the same N attacks (for example 10 light attacks with the matching weapon type, on the training dummy) and note the FP gained. Same weapon, same N for both loadouts."
        } else if n.contains("hp restoration") || n.contains("recovery") {
            "Lose the same amount of HP first, then make the same N attacks / actions the effect names on the training dummy and note the HP gained."
        } else if n.contains("art gauge") {
            "Note the Ultimate Art gauge fill after the same action the effect names (one defeat, or a fixed number of hits on the dummy), starting from an empty gauge."
        } else if n.contains("3+") {
            "Equip three weapons of the type the effect names; the stats screen shows the attack rating / stat that the effect changes. Compare 1x and 2x."
        } else if n.contains("low hp") {
            "Get HP below the threshold (below 40%) and take one fixed hit from the same enemy; compare the damage taken, or read the damage negation if the stats screen shows it."
        } else {
            "Trigger the effect the same way in both loadouts (the name says how) on the training dummy and compare the displayed value or one fixed hit."
        };
        (what.to_owned(), flag)
    }

    fn plan_t2(&self) -> TestGroup {
        let mut g = TestGroup::new(
            "T2",
            "Triggered effects: one relic against two with the same effect",
        );
        let ranked: Vec<&RepeatedEffect> = self
            .repeats
            .iter()
            .filter(|r| self.is_triggered(r.effect_id))
            .collect();
        if ranked.is_empty() {
            g.notes.push(
                "The optimiser's top builds repeat no triggered effect (or the repeat counts were not computed)."
                    .into(),
            );
            return g;
        }
        let mut used_abbr: HashSet<String> = HashSet::new();
        for rep in ranked {
            if g.presets.len() >= 2 * T2_EFFECTS {
                break;
            }
            let id = rep.effect_id;
            let mut rs: Vec<&Relic> = self
                .profile
                .relics
                .iter()
                .filter(|r| self.known(r) && r.effects.iter().flatten().any(|&e| e == id))
                .collect();
            if rs.len() < 2 {
                g.notes.push(format!(
                    "{} ({id}) is repeated in {} top builds but the save owns it on one relic only; skipped.",
                    self.lex.effect_name(id),
                    rep.builds
                ));
                continue;
            }
            let extra = |e: u32| 2 * u32::from(self.is_triggered(e));
            rs.sort_by_key(|r| (self.noise(r, None, &[id], &extra), r.ga_handle));
            rs.truncate(MAX_CANDIDATES);
            let found = self.first_hero(|hero| {
                if !self.allows(hero, id) {
                    return None;
                }
                pairs(&rs).into_iter().find_map(|(a, b)| {
                    self.vessel_for(hero, &[vec![a], vec![a, b]])
                        .map(|v| (a, b, v))
                })
            });
            let Some((hero, (a, b, (vessel, slots)))) = found else {
                g.notes.push(format!(
                    "{} ({id}): no pair of its relics fits one owned vessel of a preferred hero; skipped.",
                    self.lex.effect_name(id)
                ));
                continue;
            };
            let mut ab = abbr(&self.lex.effect_name(id));
            if !used_abbr.insert(ab.clone()) {
                ab = format!("{ab}{}", used_abbr.len());
                used_abbr.insert(ab.clone());
            }
            let ename = self.lex.effect_name(id);
            let (how, flag) = self.t2_measure(id);
            g.notes.push(format!(
                "`T2 {ab}`: {ename} ({id}); repeated {} times in {} of the optimiser's top builds (all heroes and objectives); {flag}. 1x = {} (`{:#010x}`), 2x adds {} (`{:#010x}`).",
                rep.repeats,
                rep.builds,
                self.lex.relic_name(a.real_item_id),
                a.ga_handle,
                self.lex.relic_name(b.real_item_id),
                b.ga_handle
            ));
            g.procedure.push(format!("`T2 {ab}` ({ename}): {how}"));
            let read = format!("the value of `{ename}` as described in the procedure");
            g.presets.push(self.preset(
                &format!("T2 {ab} 1x"),
                hero,
                &vessel,
                slots[0],
                &read,
                "reading v",
            ));
            g.presets.push(self.preset(
                &format!("T2 {ab} 2x"),
                hero,
                &vessel,
                slots[1],
                &read,
                "unchanged = counts once; v + v again (or doubled) = adds",
            ));
        }
        let others: Vec<String> = self
            .repeats
            .iter()
            .filter(|r| self.is_triggered(r.effect_id))
            .filter(|r| {
                !g.notes
                    .iter()
                    .any(|n| n.contains(&format!("({})", r.effect_id)))
            })
            .take(5)
            .map(|r| {
                format!(
                    "{} ({}, repeated {}x)",
                    self.lex.effect_name(r.effect_id),
                    r.effect_id,
                    r.repeats
                )
            })
            .collect();
        if !others.is_empty() {
            g.notes.push(format!(
                "Next most repeated triggered effects, not prepared: {}.",
                others.join("; ")
            ));
        }
        g.procedure.push(
            "In every pair, 'unchanged' means the second copy counts for nothing; the other effects of the relics are listed in the tables so you can tell them apart."
                .into(),
        );
        g.status = match g.presets.len() / 2 {
            0 => Status::NotPrepared,
            n if n >= T2_EFFECTS => Status::Prepared,
            _ => Status::Partial,
        };
        g
    }
}

/// The whole plan.
pub fn build_plan(ctx: &Ctx) -> Plan {
    let mut groups = vec![ctx.plan_t9(), ctx.plan_t3(), ctx.plan_t6(), ctx.plan_t2()];
    // Names must stay unique and in range whatever the data is.
    let mut seen = HashSet::new();
    for g in &mut groups {
        g.presets.retain(|p| {
            p.name.encode_utf16().count() <= PRESET_NAME_MAX_UNITS && seen.insert(p.name.clone())
        });
    }
    Plan { groups }
}

/// Checks a plan against the save before anything is written: names are
/// short, unique and prefixed, relics are owned, slots take their kind and
/// colour, the vessel belongs to the hero.
pub fn check_plan(ctx: &Ctx, plan: &Plan) -> Result<(), String> {
    let mut names = HashSet::new();
    for p in plan.presets() {
        if !is_test_name(&p.name) || p.name.encode_utf16().count() > PRESET_NAME_MAX_UNITS {
            return Err(format!("bad preset name {:?}", p.name));
        }
        if !names.insert(&p.name) {
            return Err(format!("duplicate preset name {:?}", p.name));
        }
        let hero = ctx
            .profile
            .hero(p.hero)
            .ok_or_else(|| format!("{}: hero {} missing", p.name, p.hero))?;
        let vessel = ctx
            .vessels_for(p.hero)
            .into_iter()
            .find(|v| v.vessel_id == p.vessel_id)
            .filter(|_| hero.vessels().any(|v| v.vessel_id == p.vessel_id))
            .ok_or_else(|| format!("{}: vessel {} not usable", p.name, p.vessel_id))?;
        for (slot, &h) in p.relics.iter().enumerate() {
            if h == 0 {
                continue;
            }
            let r = ctx
                .profile
                .relic(h)
                .ok_or_else(|| format!("{}: relic {h:#x} not owned", p.name))?;
            let fit = ctx
                .fit(r)
                .ok_or_else(|| format!("{}: relic {h:#x} unknown", p.name))?;
            let c = slot_colour(&vessel, slot);
            if (slot >= 3) != fit.deep || !(c == 4 || c == fit.colour as i8) {
                return Err(format!("{}: relic {h:#x} does not fit slot {slot}", p.name));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Markdown
// ---------------------------------------------------------------------------

fn status_label(s: Status) -> &'static str {
    match s {
        Status::Prepared => "prepared",
        Status::Partial => "prepared with a deviation",
        Status::NotPrepared => "NOT prepared",
    }
}

/// The plan and the results table to fill, as Markdown (printed by the dry
/// run and written to `test-sheet.md`).
pub fn render_sheet(ctx: &Ctx, plan: &Plan) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "# Relic stacking test sheet (ADR 0006: T2, T3, T6, T9)\n"
    );
    let _ = writeln!(
        s,
        "Profile: {}. Equip each preset from Relic Rites > All Presets, read the value on the stats screen and write it into the results table of its test. Names start with `T9 `, `T3 `, `T6 `, `T2 ` so `nr-app test-presets --remove-tests --write` can delete them again.\n",
        ctx.profile.player_name
    );
    let mut heroes: Vec<u8> = plan.presets().map(|p| p.hero).collect();
    heroes.sort_unstable();
    heroes.dedup();
    let _ = writeln!(s, "## Overview\n");
    let _ = writeln!(
        s,
        "Heroes used: {}.\n",
        heroes
            .iter()
            .map(|&h| hero_name(h))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let _ = writeln!(
        s,
        "| Preset | Hero | Vessel | Test |\n| --- | --- | --- | --- |"
    );
    for g in &plan.groups {
        for p in &g.presets {
            let _ = writeln!(
                s,
                "| `{}` | {} | {} | {} |",
                p.name,
                hero_name(p.hero),
                ctx.lex.vessel_name(p.vessel_id),
                g.id
            );
        }
    }
    let _ = writeln!(s);
    for g in &plan.groups {
        let _ = writeln!(s, "## {}: {} ({})\n", g.id, g.title, status_label(g.status));
        for n in &g.notes {
            if n.starts_with("- ") {
                let _ = writeln!(s, "{n}");
            } else {
                let _ = writeln!(s, "{n}\n");
            }
        }
        if !g.procedure.is_empty() {
            let _ = writeln!(s, "\nHow to measure:\n");
            for p in &g.procedure {
                let _ = writeln!(s, "- {p}");
            }
            let _ = writeln!(s);
        }
        for p in &g.presets {
            let _ = writeln!(
                s,
                "### `{}`: {}, {}\n",
                p.name,
                hero_name(p.hero),
                ctx.lex.vessel_name(p.vessel_id)
            );
            let slot_kind = |i: usize| if i < 3 { "normal" } else { "deep" };
            let vessel = ctx
                .vessels_for(p.hero)
                .into_iter()
                .find(|v| v.vessel_id == p.vessel_id);
            for (i, &h) in p.relics.iter().enumerate() {
                let colour = vessel
                    .as_ref()
                    .map_or("?", |v| colour_name(slot_colour(v, i).into()));
                match ctx.profile.relic(h) {
                    Some(r) => {
                        let _ = writeln!(
                            s,
                            "- slot {} ({}, {colour}): {}",
                            i + 1,
                            slot_kind(i),
                            ctx.relic_line(r, p.hero)
                        );
                    }
                    None => {
                        let _ = writeln!(s, "- slot {} ({}, {colour}): empty", i + 1, slot_kind(i));
                    }
                }
            }
            let _ = writeln!(s, "\nRead: {}. Expected: {}.\n", p.read, p.expected);
        }
        if !g.presets.is_empty() {
            let _ = writeln!(s, "Results:\n");
            let _ = writeln!(
                s,
                "| Preset | Reading | Expected | Verdict (adds / counts once / other) |\n| --- | --- | --- | --- |"
            );
            for p in &g.presets {
                let _ = writeln!(
                    s,
                    "| `{}` |  | {} |  |",
                    p.name,
                    p.expected.replace('|', "/")
                );
            }
            let _ = writeln!(s);
        }
    }
    s
}

// ---------------------------------------------------------------------------
// Command line
// ---------------------------------------------------------------------------

/// Usage of the command.
pub const USAGE: &str = "\
nr-app test-presets --save <NR0000.co2> [--hero N] [--profile N] [--game-dir DIR]
                    [--out DIR] [--write] [--remove-tests]

Prepares the in-game stacking tests (T2, T3, T6, T9) as named presets built from
your own relics. Default is a dry run: prints the plan and writes test-sheet.md.

  --save FILE      your NR0000.co2 (.sl2 is refused when writing)
  --hero N         use only this hero (1 Wylder, 3 Ironeye, ...); default: the
                   first of Wylder, Ironeye, Guardian, ... for which a test fits
  --profile N      profile 1-10 of the save; default: the one with most relics
  --game-dir DIR   the game's Game folder (default: found automatically, or the
                   NR_GAME_DIR environment variable)
  --out DIR        where test-sheet.md goes (default: here)
  --write          add the presets to the save (close the game first; a backup
                   is written next to the save). Refuses names that already
                   exist, so running twice adds nothing twice.
  --remove-tests   with --write: delete the presets whose names start with
                   'T9 ', 'T3 ', 'T6 ' or 'T2 ' (backup first); without
                   --write: list them.
";

/// Parsed `nr-app test-presets ...` command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestPresetsArgs {
    pub save: Option<PathBuf>,
    pub hero: Option<u8>,
    /// 1-based.
    pub profile: Option<usize>,
    pub game_dir: Option<PathBuf>,
    pub out: PathBuf,
    pub write: bool,
    pub remove_tests: bool,
    pub help: bool,
}

impl TestPresetsArgs {
    /// Parses the arguments after `test-presets`.
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Self, String> {
        let mut it = args.into_iter();
        let mut out = TestPresetsArgs {
            save: None,
            hero: None,
            profile: None,
            game_dir: None,
            out: PathBuf::from("."),
            write: false,
            remove_tests: false,
            help: false,
        };
        while let Some(arg) = it.next() {
            let (flag, inline) = match arg.split_once('=') {
                Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
                _ => (arg, None),
            };
            let mut value = |name: &str| {
                inline
                    .clone()
                    .or_else(|| it.next())
                    .ok_or_else(|| format!("{name} needs a value"))
            };
            match flag.as_str() {
                "--save" => out.save = Some(value("--save")?.into()),
                "--hero" => {
                    let v = value("--hero")?;
                    out.hero = Some(
                        v.parse::<u8>()
                            .ok()
                            .filter(|h| (1..=10).contains(h))
                            .ok_or_else(|| format!("--hero must be 1-10, got `{v}`"))?,
                    );
                }
                "--profile" => {
                    let v = value("--profile")?;
                    out.profile = Some(
                        v.parse::<usize>()
                            .ok()
                            .filter(|p| (1..=10).contains(p))
                            .ok_or_else(|| format!("--profile must be 1-10, got `{v}`"))?,
                    );
                }
                "--game-dir" => out.game_dir = Some(value("--game-dir")?.into()),
                "--out" => out.out = value("--out")?.into(),
                "--write" => out.write = true,
                "--remove-tests" => out.remove_tests = true,
                "-h" | "--help" => out.help = true,
                other => return Err(format!("unknown argument `{other}`\n\n{USAGE}")),
            }
        }
        if out.save.is_none() && !out.help {
            return Err(format!("--save is required\n\n{USAGE}"));
        }
        Ok(out)
    }
}

fn pick_profile(
    profiles: &[LoadedProfile],
    wanted: Option<usize>,
) -> Result<&LoadedProfile, String> {
    match wanted {
        Some(n) => profiles
            .iter()
            .find(|p| p.index + 1 == n)
            .ok_or_else(|| format!("profile {n} is not populated in this save")),
        None => profiles
            .iter()
            .max_by_key(|p| (p.profile.relics.len(), std::cmp::Reverse(p.index)))
            .ok_or_else(|| "the save has no populated profile".to_owned()),
    }
}

fn run(args: &TestPresetsArgs) -> Result<(), String> {
    let save = args.save.as_deref().expect("checked by parse");
    let candidate = SaveCandidate::from_path(save).map_err(|e| e.to_string())?;
    let bytes = std::fs::read(save).map_err(|e| format!("cannot read {}: {e}", save.display()))?;
    let (profiles, errors) = parse_save(bytes)?;
    for e in errors {
        eprintln!("warning: {e}");
    }
    let lp = pick_profile(&profiles, args.profile)?;
    println!(
        "Profile {} ({}), {} relics, {} presets in use.",
        lp.index + 1,
        lp.profile.player_name,
        lp.profile.relics.len(),
        lp.profile.presets.iter().filter(|p| p.valid).count()
    );

    if args.remove_tests {
        return remove_tests(args, save, lp);
    }

    let game_dir = args
        .game_dir
        .clone()
        .or_else(|| std::env::var_os("NR_GAME_DIR").map(PathBuf::from));
    let located = locate(
        &Env::from_process(),
        &Overrides {
            game_dir,
            save_file: None,
        },
    )
    .map_err(|e| e.to_string())?;
    let install = located
        .game
        .ok_or("no Nightreign install found; pass --game-dir")?;
    eprintln!("loading game data (a few seconds)...");
    let data = GameData::load(&install)?;
    let lex = Lexicon::from_game(&data.regulation, &data.texts);
    let owned: HashSet<u32> = vessel_states(&lp.profile, &data)
        .into_iter()
        .filter(|&(_, s)| s == Ownership::Owned)
        .map(|(id, _)| id)
        .collect();
    let (weights, _) = WeightProfile::builtin(None).map_err(|e| e.to_string())?;
    eprintln!("running the optimiser for every hero and objective...");
    let values = data.values.as_fn();
    let repeats = repeated_effects(&lp.profile, &data.regulation, &weights, &values, &owned);
    let ctx = Ctx {
        profile: &lp.profile,
        reg: &data.regulation,
        lex: &lex,
        owned: &owned,
        heroes: args
            .hero
            .map_or_else(|| DEFAULT_HERO_ORDER.to_vec(), |h| vec![h]),
        repeats: &repeats,
    };
    let plan = build_plan(&ctx);
    check_plan(&ctx, &plan)?;
    let sheet = render_sheet(&ctx, &plan);
    println!("{sheet}");
    std::fs::create_dir_all(&args.out)
        .map_err(|e| format!("cannot create {}: {e}", args.out.display()))?;
    let sheet_path = args.out.join("test-sheet.md");
    std::fs::write(&sheet_path, &sheet)
        .map_err(|e| format!("cannot write {}: {e}", sheet_path.display()))?;
    println!("Test sheet written to {}.", sheet_path.display());

    if !args.write {
        println!(
            "Dry run: nothing was written to the save. Add --write (game closed) to add the {} presets.",
            plan.presets().count()
        );
        return Ok(());
    }
    let requests: Vec<BuildRequest> = plan
        .presets()
        .map(|p| BuildRequest {
            hero_type: p.hero,
            vessel_id: p.vessel_id,
            relics: p.relics,
            name: p.name.clone(),
        })
        .collect();
    if requests.is_empty() {
        return Err("the plan has no presets to write".into());
    }
    let backup = apply_builds(&candidate.path, lp.index, &requests).map_err(|e| e.to_string())?;
    println!(
        "Wrote {} presets to {} (backup: {}):",
        requests.len(),
        candidate.path.display(),
        backup.display()
    );
    for r in &requests {
        println!("  {} (hero {})", r.name, hero_name(r.hero_type));
    }
    Ok(())
}

fn remove_tests(args: &TestPresetsArgs, save: &Path, lp: &LoadedProfile) -> Result<(), String> {
    let matching: Vec<&str> = lp
        .profile
        .presets
        .iter()
        .filter(|p| p.valid && is_test_name(&p.name))
        .map(|p| p.name.as_str())
        .collect();
    println!("Test presets in this profile: {}", matching.len());
    for n in &matching {
        println!("  {n}");
    }
    if !args.write {
        println!("Dry run: nothing was removed. Add --write (game closed) to delete them.");
        return Ok(());
    }
    let RemoveOutcome { removed, backup } =
        remove_presets(save, lp.index, &|p| is_test_name(&p.name)).map_err(|e| e.to_string())?;
    match backup {
        Some(b) => println!(
            "Removed {} presets (backup: {}).",
            removed.len(),
            b.display()
        ),
        None => println!("Nothing to remove; the save was not touched."),
    }
    Ok(())
}

/// Runs `nr-app test-presets ...`; the process exit code.
pub fn run_cli(args: TestPresetsArgs) -> i32 {
    if args.help {
        print!("{USAGE}");
        return 0;
    }
    match run(&args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nr_core::gamedata::regulation::{RelicParam, VesselParam};
    use nr_core::save::profile::{HeroLoadout, LoadoutLayout, OwnershipData, Vessel};

    /// Synthetic game: relic types 1-4 are normal (colours 0-3), 101-104 deep.
    struct Game {
        reg: Regulation,
        lex: Lexicon,
        profile: Profile,
        owned: HashSet<u32>,
    }

    fn effect(id: i32, exclusivity: i32, heroes: [bool; 10]) -> EffectParam {
        EffectParam {
            id,
            passive_sp_effect_ids: [-1; 3],
            compatibility_id: -1,
            exclusivity_id: exclusivity,
            attach_text_id: id,
            is_strongest_effect: false,
            is_lower_value_stronger: false,
            is_debuff: false,
            displayed_modifier_value: 0,
            permanent_sp_effect_id: 0,
            allow_heroes: heroes,
        }
    }

    fn relic(handle: u32, ty: u32, effects: &[u32], curses: &[u32]) -> Relic {
        let opt =
            |ids: &[u32]| -> [Option<u32>; 3] { std::array::from_fn(|i| ids.get(i).copied()) };
        Relic {
            ga_handle: handle,
            real_item_id: ty,
            is_deep: ty > 100,
            effects: opt(effects),
            curses: opt(curses),
            state_offset: 0,
        }
    }

    /// `effects`: (id, name, exclusivity id, wylder only).
    fn game(
        relics: Vec<Relic>,
        effects: &[(u32, &str, i32)],
        vessels: &[(u32, [i8; 3], [i8; 3])],
    ) -> Game {
        let all = [true; 10];
        let reg_effects: Vec<EffectParam> = effects
            .iter()
            .map(|&(id, _, excl)| effect(id as i32, excl, all))
            .collect();
        let reg = Regulation::from_rows(
            (1..=4)
                .map(|c| (c, false))
                .chain((1..=4).map(|c| (100 + c, true)))
                .map(|(id, deep)| RelicParam {
                    id,
                    color: ((id - 1) % 100) as u8,
                    is_deep: deep,
                    effect_tables: [-1; 3],
                    curse_tables: [-1; 3],
                })
                .collect(),
            vessels
                .iter()
                .map(|&(id, n, d)| VesselParam {
                    id: id as i32,
                    hero_type: 1,
                    normal_colors: n,
                    deep_colors: d,
                    unlock_flag: 0,
                    goods_id: id as i32,
                })
                .collect(),
            reg_effects,
        );
        let mut lex = Lexicon::default();
        for &(id, name, _) in effects {
            lex.effects.insert(id, name.to_owned());
        }
        for ty in 1..=4u32 {
            lex.relics.insert(ty, format!("Relic {ty}"));
            lex.relics.insert(100 + ty, format!("Deep relic {ty}"));
        }
        for &(id, ..) in vessels {
            lex.vessels.insert(id, format!("Vessel {id}"));
        }
        let profile = Profile {
            player_name: "tester".into(),
            murk: 0,
            relics,
            heroes: vec![HeroLoadout {
                hero_type: 1,
                cur_preset_idx: None,
                cur_vessel_id: 0,
                universal_vessels: vec![],
                hero_vessels: vessels
                    .iter()
                    .map(|v| Vessel {
                        vessel_id: v.0,
                        relics: [0; 6],
                    })
                    .collect(),
            }],
            presets: vec![],
            layout: LoadoutLayout {
                chunk_offset: 0,
                payload_size: 0,
                presets_offset: 0,
                preset_count: 0,
            },
            name_offset: 0,
            ownership: OwnershipData::default(),
        };
        let owned = vessels.iter().map(|v| v.0).collect();
        Game {
            reg,
            lex,
            profile,
            owned,
        }
    }

    impl Game {
        fn ctx<'a>(&'a self, repeats: &'a [RepeatedEffect]) -> Ctx<'a> {
            Ctx {
                profile: &self.profile,
                reg: &self.reg,
                lex: &self.lex,
                owned: &self.owned,
                heroes: vec![1],
                repeats,
            }
        }
    }

    fn preset<'a>(g: &'a TestGroup, name: &str) -> &'a PlannedPreset {
        g.presets
            .iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("no preset {name} in {:?}", g.presets))
    }

    #[test]
    fn slots_follow_kind_and_colour() {
        let v = VesselSlots {
            vessel_id: 1,
            normal: [1, 2, 4],
            deep: [3, 3, 0],
        };
        let n = |handle, colour| Fit {
            handle,
            colour,
            deep: false,
        };
        let d = |handle, colour| Fit {
            handle,
            colour,
            deep: true,
        };
        // Colour 2 takes the lowest slot it fits, then colour 1 the other.
        assert_eq!(
            assign(&v, &[n(10, 2), n(11, 1)]),
            Some([11, 10, 0, 0, 0, 0])
        );
        // Slot colour 4 accepts any colour.
        assert_eq!(
            assign(&v, &[n(10, 0), n(11, 2), n(12, 1)]),
            Some([12, 11, 10, 0, 0, 0])
        );
        assert_eq!(assign(&v, &[n(10, 0), n(11, 0)]), None);
        assert_eq!(assign(&v, &[n(10, 0)]), Some([0, 0, 10, 0, 0, 0]));
        // Deep relics only take deep slots.
        assert_eq!(
            assign(&v, &[d(20, 3), d(21, 0)]),
            Some([0, 0, 0, 20, 0, 21])
        );
        assert_eq!(assign(&v, &[d(20, 1)]), None);
        assert_eq!(assign(&v, &[d(20, 3), d(21, 3), d(22, 3)]), None);
    }

    #[test]
    fn names_are_recognisable_and_short() {
        assert_eq!(abbr("Improved Damage Negation at Low HP"), "ImpDamNeg");
        assert_eq!(abbr("FP Restoration upon Successive Attacks"), "FPResSuc");
        assert_eq!(abbr("!!!"), "X");
        assert!(is_test_name("T9 curse 1x") && is_test_name("T2 ImpDamNeg 2x"));
        assert!(!is_test_name("T9") && !is_test_name("My T9 build") && !is_test_name("NR Wylder"));
        for n in [
            "T6 atk 3x",
            "T9 curse 2xB",
            "T3 norm+deep A",
            "T2 ImpDamNeg 2x",
        ] {
            assert!(n.encode_utf16().count() <= PRESET_NAME_MAX_UNITS, "{n}");
        }
    }

    #[test]
    fn t9_uses_two_deep_relics_with_one_curse_and_reads_the_stat() {
        let effects = [
            (10, "Holy Damage Negation Up", -1),
            (900, "Reduced Strength and Intelligence", -1),
            (901, "Taking Damage Causes Frost Buildup", -1),
        ];
        let relics = vec![
            relic(0xC0800001, 101, &[10], &[900, 901]),
            relic(0xC0800002, 102, &[10], &[900]),
            relic(0xC0800003, 103, &[10], &[901]),
        ];
        let mut g = game(relics, &effects, &[(1000, [0, 1, 2], [0, 1, 2])]);
        g.lex.modifiers.insert(
            900,
            vec![
                ("addStrengthStatus".into(), -3.0),
                ("addMagicStatus".into(), -3.0),
            ],
        );
        let plan = build_plan(&g.ctx(&[]));
        let t9 = &plan.groups[0];
        assert_eq!(t9.status, Status::Prepared);
        let (one, two) = (preset(t9, "T9 curse 1x"), preset(t9, "T9 curse 2x"));
        // The stat curse ranks first (readable), the shared relic is the baseline.
        assert_eq!(one.relics.iter().filter(|&&h| h != 0).count(), 1);
        assert_eq!(two.relics.iter().filter(|&&h| h != 0).count(), 2);
        assert!(two.relics.contains(&0xC0800001) && two.relics.contains(&0xC0800002));
        assert!(one.relics.contains(&0xC0800001));
        assert_eq!(one.read, "Strength and Intelligence on the stats screen");
        assert_eq!(one.expected, "1x: -3 / -3 each");
        assert!(two.expected.starts_with("2x: -6 / -6 each"));
        // Frost is shared by relics 1 and 3: a bonus pair on the same baseline.
        let b = preset(t9, "T9 curse 2xB");
        assert!(b.relics.contains(&0xC0800001) && b.relics.contains(&0xC0800003));
        assert!(check_plan(&g.ctx(&[]), &plan).is_ok());
    }

    #[test]
    fn t9_without_a_duplicate_curse_is_not_prepared() {
        let effects = [(900, "Curse A", -1), (901, "Curse B", -1)];
        let relics = vec![
            relic(0xC0800001, 101, &[], &[900]),
            relic(0xC0800002, 102, &[], &[901]),
        ];
        let g = game(relics, &effects, &[(1000, [0, 1, 2], [0, 1, 2])]);
        let t9 = &build_plan(&g.ctx(&[])).groups[0];
        assert_eq!(t9.status, Status::NotPrepared);
        assert!(t9.presets.is_empty() && !t9.notes.is_empty());
    }

    #[test]
    fn t9_needs_deep_slot_colours_to_fit() {
        let effects = [(900, "Curse A", -1)];
        let relics = vec![
            relic(0xC0800001, 101, &[], &[900]),
            relic(0xC0800002, 102, &[], &[900]),
        ];
        // Deep slots are all colour 2 (relic colours 0 and 1 fit nowhere).
        let g = game(relics, &effects, &[(1000, [0, 1, 2], [2, 2, 2])]);
        let t9 = &build_plan(&g.ctx(&[])).groups[0];
        assert_eq!(t9.status, Status::NotPrepared);
    }

    fn imbue_effects() -> Vec<(u32, &'static str, i32)> {
        vec![
            (7120000, "Starting armament deals magic damage", 100),
            (7120100, "Starting armament deals fire damage", 100),
            (7000900, "Physical Attack Up", -1),
        ]
    }

    #[test]
    fn t3_swaps_two_clashing_relics_in_normal_slots() {
        let relics = vec![
            relic(0xC0800001, 1, &[7120000], &[]),
            relic(0xC0800002, 1, &[7120100, 7000900], &[]),
            // Not a clash partner: another colour.
            relic(0xC0800003, 2, &[7120100], &[]),
        ];
        let g = game(relics, &imbue_effects(), &[(1000, [0, 0, 1], [0, 1, 2])]);
        let t3 = &build_plan(&g.ctx(&[])).groups[1];
        assert_eq!(t3.status, Status::Partial);
        let (a, b) = (preset(t3, "T3 imbue A"), preset(t3, "T3 imbue B"));
        assert_eq!(a.relics[..2], [0xC0800001, 0xC0800002]);
        assert_eq!(b.relics[..2], [0xC0800002, 0xC0800001]);
        assert_eq!(a.vessel_id, b.vessel_id);
        assert!(a.expected.contains("magic damage shown"));
        assert!(b.expected.contains("fire damage shown"));
        assert!(
            t3.notes
                .iter()
                .any(|n| n.contains("Normal against deep slots cannot be prepared")),
            "the cross-slot gap is reported"
        );
    }

    #[test]
    fn t3_cross_slot_when_deep_relics_carry_the_clash() {
        let relics = vec![
            relic(0xC0800001, 1, &[7120000], &[]),
            relic(0xC0800002, 1, &[7120100], &[]),
            relic(0xC0800011, 101, &[7120000], &[]),
            relic(0xC0800012, 101, &[7120100], &[]),
        ];
        let g = game(relics, &imbue_effects(), &[(1000, [0, 0, 1], [0, 0, 1])]);
        let t3 = &build_plan(&g.ctx(&[])).groups[1];
        assert_eq!(t3.status, Status::Prepared);
        let (a, b) = (preset(t3, "T3 norm+deep A"), preset(t3, "T3 norm+deep B"));
        // A: normal magic + deep fire; B: normal fire + deep magic.
        assert_eq!((a.relics[0], a.relics[3]), (0xC0800001, 0xC0800012));
        assert_eq!((b.relics[0], b.relics[3]), (0xC0800002, 0xC0800011));
        assert!(check_plan(&g.ctx(&[]), &build_plan(&g.ctx(&[]))).is_ok());
    }

    #[test]
    fn t3_skips_effects_the_hero_cannot_use() {
        let mut g = game(
            vec![
                relic(0xC0800001, 1, &[7120000], &[]),
                relic(0xC0800002, 1, &[7120100], &[]),
            ],
            &imbue_effects(),
            &[(1000, [0, 0, 1], [0, 1, 2])],
        );
        // Make fire imbue Ironeye-only: not allowed for Wylder.
        let mut only3 = [false; 10];
        only3[2] = true;
        let fire = effect(7120100, 100, only3);
        let mut effects: Vec<EffectParam> = g.reg.effects().cloned().collect();
        effects.retain(|e| e.id != 7120100);
        effects.push(fire);
        g.reg = Regulation::from_rows(
            g.reg.relics().cloned().collect(),
            g.reg.vessels().cloned().collect(),
            effects,
        );
        let t3 = &build_plan(&g.ctx(&[])).groups[1];
        assert!(t3.presets.is_empty());
        assert_eq!(t3.status, Status::NotPrepared);
    }

    fn t6_game() -> Game {
        let effects = [
            (7001400, "Physical Attack Up", -1),
            (7001402, "Physical Attack Up +2", -1),
            (7000300, "Strength +1", -1),
            (7011111, "Improved Initial Standard Attack", -1),
        ];
        let relics = vec![
            relic(0xC0800001, 1, &[7001402, 7000300], &[]),
            relic(0xC0800002, 1, &[7001402, 7011111], &[]),
            relic(0xC0800003, 1, &[7001402], &[]),
            // The lower tier is owned three times too but must not be chosen.
            relic(0xC0800004, 1, &[7001400], &[]),
            relic(0xC0800005, 1, &[7001400], &[]),
            relic(0xC0800006, 1, &[7001400], &[]),
            // A higher tier owned once only.
            relic(0xC0800007, 1, &[7001403], &[]),
        ];
        let mut g = game(relics, &effects, &[(1000, [0, 0, 0], [0, 1, 2])]);
        for (id, rate) in [(7001400, 1.04), (7001402, 1.06), (7001403, 1.12)] {
            g.lex
                .modifiers
                .insert(id, vec![("physicsAttackRate".into(), rate)]);
        }
        g.lex
            .effects
            .insert(7001403, "Physical Attack Up +4".into());
        g.reg = Regulation::from_rows(
            g.reg.relics().cloned().collect(),
            g.reg.vessels().cloned().collect(),
            g.reg
                .effects()
                .cloned()
                .chain([effect(7001403, -1, [true; 10])])
                .collect(),
        );
        g
    }

    #[test]
    fn t6_picks_the_highest_tier_owned_twice_and_computes_the_expectations() {
        let g = t6_game();
        let t6 = &build_plan(&g.ctx(&[])).groups[2];
        assert_eq!(
            t6.status,
            Status::Partial,
            "one chosen relic has an attack effect"
        );
        let names: Vec<&str> = t6.presets.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["T6 atk 0x", "T6 atk 1x", "T6 atk 2x", "T6 atk 3x"]);
        let count = |n: &str| preset(t6, n).relics.iter().filter(|&&h| h != 0).count();
        assert_eq!(
            [
                count("T6 atk 0x"),
                count("T6 atk 1x"),
                count("T6 atk 2x"),
                count("T6 atk 3x")
            ],
            [0, 1, 2, 3]
        );
        // Only +2 relics, the clean ones first.
        for p in &t6.presets {
            for h in p.relics.iter().filter(|&&h| h != 0) {
                assert!([0xC0800001, 0xC0800002, 0xC0800003].contains(h));
            }
        }
        assert!(
            preset(t6, "T6 atk 1x").relics.contains(&0xC0800003),
            "cleanest relic first"
        );
        assert_eq!(preset(t6, "T6 atk 1x").expected, "AR0 x 1.06");
        assert_eq!(
            preset(t6, "T6 atk 2x").expected,
            "AR0 x 1.1236 (multiply) / x 1.12 (add) / x 1.06 (once)"
        );
        assert!(preset(t6, "T6 atk 3x").expected.starts_with("AR0 x 1.191"));
        assert!(check_plan(&g.ctx(&[]), &build_plan(&g.ctx(&[]))).is_ok());
    }

    #[test]
    fn t6_without_a_duplicate_is_not_prepared() {
        let g = game(
            vec![relic(0xC0800001, 1, &[7001402], &[])],
            &[(7001402, "Physical Attack Up +2", -1)],
            &[(1000, [0, 0, 0], [0, 1, 2])],
        );
        assert_eq!(
            build_plan(&g.ctx(&[])).groups[2].status,
            Status::NotPrepared
        );
    }

    fn t2_game() -> Game {
        let effects = [
            (1, "FP Restoration upon Flail Attacks", -1),
            (
                2,
                "Defeating enemies restores HP for allies but not for self",
                -1,
            ),
            (3, "Physical Attack Up", -1),
            (4, "Improved Damage Negation at Low HP", 50),
        ];
        let mut relics = Vec::new();
        for (i, e) in [1, 1, 2, 2, 3, 3, 4, 4].iter().enumerate() {
            relics.push(relic(0xC0800001 + i as u32, 1, &[*e], &[]));
        }
        game(relics, &effects, &[(1000, [0, 0, 0], [0, 1, 2])])
    }

    #[test]
    fn t2_takes_the_most_repeated_triggered_non_exclusive_effects() {
        let g = t2_game();
        let rep = |effect_id, repeats| RepeatedEffect {
            effect_id,
            repeats,
            builds: repeats,
        };
        // 3 is not triggered, 2 only helps allies, 4 is exclusive: only 1 counts.
        let repeats = [rep(3, 90), rep(2, 80), rep(4, 70), rep(1, 5)];
        let ctx = g.ctx(&repeats);
        let t2 = &build_plan(&ctx).groups[3];
        let names: Vec<&str> = t2.presets.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["T2 FPResFla 1x", "T2 FPResFla 2x"]);
        assert_eq!(t2.status, Status::Partial, "one effect of three");
        let (one, two) = (&t2.presets[0], &t2.presets[1]);
        assert_eq!(one.relics.iter().filter(|&&h| h != 0).count(), 1);
        assert_eq!(two.relics.iter().filter(|&&h| h != 0).count(), 2);
        assert!(t2.procedure.iter().any(|p| p.contains("gained")));
        assert!(check_plan(&ctx, &build_plan(&ctx)).is_ok());
    }

    #[test]
    fn t2_skips_effects_owned_once() {
        let g = game(
            vec![relic(0xC0800001, 1, &[1], &[])],
            &[(1, "FP Restoration upon Flail Attacks", -1)],
            &[(1000, [0, 0, 0], [0, 1, 2])],
        );
        let repeats = [RepeatedEffect {
            effect_id: 1,
            repeats: 4,
            builds: 4,
        }];
        let t2 = &build_plan(&g.ctx(&repeats)).groups[3];
        assert_eq!(t2.status, Status::NotPrepared);
        assert!(t2.notes.iter().any(|n| n.contains("one relic only")));
    }

    #[test]
    fn hero_preference_falls_through_to_the_next_hero() {
        let mut g = t2_game();
        // Wylder (1) has no vessel the relics fit; Ironeye (3) is not in the
        // profile at all: no hero works, so nothing is prepared.
        let ctx = Ctx {
            heroes: vec![3, 1],
            ..g.ctx(&[])
        };
        assert!(build_plan(&ctx).presets().all(|p| p.hero == 1));
        // A hero the profile lacks is never used.
        g.profile.heroes.clear();
        let ctx = Ctx {
            heroes: vec![1, 3],
            ..g.ctx(&[])
        };
        assert_eq!(build_plan(&ctx).presets().count(), 0);
    }

    #[test]
    fn check_plan_rejects_bad_loadouts() {
        let g = t6_game();
        let ctx = g.ctx(&[]);
        let plan = build_plan(&ctx);
        assert!(check_plan(&ctx, &plan).is_ok());
        let mut bad = plan.clone();
        bad.groups[2].presets[1].relics[3] = 0xC0800001; // normal relic in a deep slot
        assert!(check_plan(&ctx, &bad).is_err());
        let mut bad = plan.clone();
        bad.groups[2].presets[1].relics[0] = 0xC08FFFFF; // not owned
        assert!(check_plan(&ctx, &bad).is_err());
        let mut bad = plan.clone();
        bad.groups[2].presets[0].name = "not a test".into();
        assert!(check_plan(&ctx, &bad).is_err());
        let mut bad = plan.clone();
        bad.groups[2].presets[1].name = bad.groups[2].presets[0].name.clone();
        assert!(check_plan(&ctx, &bad).is_err());
        let mut bad = plan;
        bad.groups[2].presets[0].vessel_id = 4242;
        assert!(check_plan(&ctx, &bad).is_err());
    }

    #[test]
    fn repeated_effects_counts_copies_per_build() {
        let effects = [(10, "Physical Attack Up", -1), (11, "Strength +1", -1)];
        let relics = vec![
            relic(0xC0800001, 1, &[10], &[]),
            relic(0xC0800002, 1, &[10], &[]),
            relic(0xC0800003, 1, &[11], &[]),
        ];
        let g = game(relics, &effects, &[(1000, [0, 0, 0], [0, 1, 2])]);
        let (weights, _) = WeightProfile::load(
            "version = 1\n[default.damage.effects]\n10 = 5\n11 = 1\n",
            None,
            None,
        )
        .unwrap();
        let out = repeated_effects(&g.profile, &g.reg, &weights, &|_| 1.0, &g.owned);
        let e10 = out.iter().find(|r| r.effect_id == 10).expect("repeated");
        assert!(e10.repeats >= 1 && e10.builds >= 1);
        assert!(out.iter().all(|r| r.effect_id != 11), "owned once");
        assert!(out.windows(2).all(|w| w[0].repeats >= w[1].repeats));
    }

    #[test]
    fn arguments() {
        let parse = |a: &[&str]| TestPresetsArgs::parse(a.iter().map(|s| s.to_string()));
        let a = parse(&["--save", "x.co2", "--hero=3", "--write", "--out", "o"]).unwrap();
        assert_eq!(a.save.as_deref(), Some(Path::new("x.co2")));
        assert_eq!((a.hero, a.write, a.remove_tests), (Some(3), true, false));
        assert_eq!(a.out, PathBuf::from("o"));
        assert!(
            parse(&["--remove-tests", "--save", "x.co2"])
                .unwrap()
                .remove_tests
        );
        assert!(parse(&[]).is_err());
        assert!(parse(&["--save", "x", "--hero", "11"]).is_err());
        assert!(parse(&["--save", "x", "--profile", "0"]).is_err());
        assert!(parse(&["--save", "x", "--bogus"]).is_err());
        assert!(parse(&["--help"]).unwrap().help);
    }

    /// Prints the plan for the live save; runs only with `NR_GAME_DIR` and
    /// `NR_SAVE` (use a copy of the `.co2`).
    #[test]
    fn real_data_plan() {
        let (Some(game), Some(save)) =
            (std::env::var_os("NR_GAME_DIR"), std::env::var_os("NR_SAVE"))
        else {
            eprintln!("NR_GAME_DIR / NR_SAVE not set, skipping");
            return;
        };
        let install = nr_core::locate::GameInstall::from_game_dir(game).unwrap();
        let data = GameData::load(&install).unwrap();
        let (profiles, _) = parse_save(std::fs::read(save).unwrap()).unwrap();
        let lp = pick_profile(&profiles, None).unwrap();
        let lex = Lexicon::from_game(&data.regulation, &data.texts);
        let owned: HashSet<u32> = vessel_states(&lp.profile, &data)
            .into_iter()
            .filter(|&(_, s)| s == Ownership::Owned)
            .map(|(id, _)| id)
            .collect();
        let (weights, _) = WeightProfile::builtin(None).unwrap();
        let values = data.values.as_fn();
        let repeats = repeated_effects(&lp.profile, &data.regulation, &weights, &values, &owned);
        let ctx = Ctx {
            profile: &lp.profile,
            reg: &data.regulation,
            lex: &lex,
            owned: &owned,
            heroes: DEFAULT_HERO_ORDER.to_vec(),
            repeats: &repeats,
        };
        let plan = build_plan(&ctx);
        check_plan(&ctx, &plan).unwrap();
        assert!(plan.presets().count() > 0);
        eprintln!("{}", render_sheet(&ctx, &plan));
    }
}
