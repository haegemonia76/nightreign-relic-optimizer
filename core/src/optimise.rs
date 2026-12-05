//! Relic build optimiser (issue #7).
//!
//! For one [`Hero`] and one [`Objective`] it searches every vessel the hero
//! can use and returns the best builds: a vessel plus up to 3 normal and 3 deep
//! relics, scored with a [`WeightProfile`].
//!
//! # Constraints (all verified on the reference saves)
//!
//! * **Slot colours.** `VesselParam::normal_colors` gives the colours of
//!   slots 0-2 and `deep_colors` those of slots 3-5. Relic colours and slot
//!   colours use the same numbering `0..=3` (the four relic colours, no
//!   colour 0 wildcard: relics of colour 0 exist, 705 normal and 54 deep relic
//!   types, and every one of the 76 relics equipped in the reference saves sits
//!   in a slot of the same colour). Slot colour `4` accepts any relic colour.
//!   A slot colour outside `0..=4` accepts nothing.
//! * **Halves.** Normal slots take non-deep relics, deep slots deep relics
//!   ([`crate::save::profile::Relic::is_deep`]).
//! * **No relic twice** in a build. Relics already equipped on other heroes (or
//!   in other vessels) are candidates like any other.
//! * **Hero restriction.** `EffectParam::allows_hero` gates the *effect*, not
//!   the equipping (ADR 0009: relic rolls ignore the hero, the reference save
//!   equips 5 such relics, 3 of them in a hero's current vessel, and the
//!   community documents the effect as dimmed). A relic whose param row or any
//!   effect row is missing is not a candidate. Every other relic is, and an
//!   effect or curse the hero is not allowed to use is *inert*: it scores `0`,
//!   never stacks and is flagged [`ScoredEffect::inert`] /
//!   [`EffectContribution::inert`]; the relic's other effects count.
//!   [`Optimiser::with_allow_inert_effects`]`(false)` restores the strict rule
//!   (a relic with any such effect is not a candidate).
//! * **Vessels.** Candidates are the hero's own vessels in the profile
//!   ([`crate::save::profile::HeroLoadout::vessels`]: universal then hero ones)
//!   whose `VesselParam::hero_type` is the hero or not a hero id (`0`, or `11`
//!   for the shared vessels 19000-19010 in the reference regulation). The save
//!   lists 11 vessels for every hero whether or not the player unlocked them
//!   (there is no ownership information in the loadout chunk; `unlock_flag`s
//!   are event flags that the profile parser does not read), so by default all
//!   listed vessels are used; [`Optimiser::with_owned_vessels`] restricts them.
//!
//! # Scoring
//!
//! Each effect on a relic (3 effects, then the 3 curses) gets
//! `score = weight x value`:
//!
//! * `weight = WeightProfile::weight(hero, objective, effect_id)`. For a
//!   **curse**, a weight of exactly `0.0` (the weights files are mostly zero)
//!   is replaced by [`DEFAULT_CURSE_WEIGHT`] (`-1.0`) so a curse is never free;
//!   any other weight, including a positive one, is used as is.
//! * `value` comes from [`Optimiser::with_values`]. It defaults to `1.0`;
//!   the app plugs the real magnitudes in here (`EffectValues`). The optimiser treats larger as
//!   better, so a source of values for `is_lower_value_stronger` effects must
//!   already return "larger = stronger".
//!
//! # Stacking
//!
//! Evidence and status of every rule: `docs/adr/0011-measured-stacking.md`
//! (measured in game, takes precedence) and `docs/adr/0006-effect-stacking-rules.md`
//! (data heuristic, evidence tool: `core/examples/stacking_report.rs`).
//!
//! **Table first.** [`crate::stacking::StackTable`] (`core/data/stacking.toml`,
//! optional user override file) maps an effect id to a mode; an entry beats the
//! heuristic below. `once` is [`StackGroup::Single`] (a second copy adds
//! nothing, other ids add), `add` leaves the effect ungrouped even when the
//! heuristic would group it, `multiply` is the multiplicative rule below.
//!
//! **Heuristic** for ids without an entry. An effect belongs to at most one
//! [`StackGroup`]:
//!
//! 1. `exclusivity_id >= 0`: [`StackGroup::Exclusive`]. At most one effect per
//!    group applies at a time, whether the second one is another effect of the
//!    group or a second copy of the same effect (27 of the 29 groups on the
//!    reference install hold a single effect: the game's "does not stack with
//!    itself" flag).
//! 2. otherwise an effect that is restricted to exactly one hero
//!    (`allow_heroes`: character-exclusive effects) or that owns a
//!    `permanent_sp_effect_id` (a counter or permanent state that accumulates
//!    over the run): [`StackGroup::Single`], keyed by the effect id. A second
//!    copy of the same effect adds nothing; other tiers (other ids) do add.
//! 3. otherwise the effect is ungrouped and simply adds up, including several
//!    copies of the same effect id on several relics.
//!
//! In a group, only the **best-scoring positive** effect counts; the others
//! count `0`. Effects whose score is `<= 0` (curses, negatively weighted
//! effects) always count in full: stacking never hides a penalty.
//!
//! ## Multiplicative effects (`multiply`, issue #44)
//!
//! Measured: copies of one attack-rate effect multiply (rate 1.06: attack
//! 56 / 59 / 63 / 67 with 0 / 1 / 2 / 3 copies, i.e. `56 x 1.06^n`). An effect
//! in mode `multiply` whose passive SpEffect has a rate field (neutral `1.0`,
//! [`crate::gamedata::speffect::EffectValues::rate`], e.g. `physicsAttackRate
//! = 1.06`) forms a [`StackGroup::Multiply`] *family* with every other copy
//! that scales the same field in the same direction (`rate > 1`: more, `< 1`:
//! less damage taken, etc.). An effect without such a field stays additive.
//!
//! Let `s_i = weight x value` be the score of copy `i` on its own, `r_i` its
//! rate factor, `f_i = |r_i - 1|` and `u_i = s_i / f_i` (score per unit of
//! rate). Order the positive copies of the family by `u` descending (ties:
//! `s`, then `r`, descending); the family contributes
//!
//! ```text
//! T = sum_i s_i x prod_{j before i} r_j
//! ```
//!
//! * One copy is `s_1`: single-copy scores are exactly as before.
//! * Copies with the same `u` (tiers of one series under one weight, the
//!   normal case) give `T = (s / f) x (prod r_i - 1)`, i.e.
//!   `weight x value / f x (prod (1 + f_i) - 1)`: three copies of rate 1.06
//!   are `1.06^3 - 1 = 0.1910` units against `3 x 0.06 = 0.18` added. With
//!   `value = f` and `weight = 1` the score is literally `prod (1 + f_i) - 1`.
//! * For `rate < 1` (damage-cut rates) the same formula gives the remaining
//!   damage product: a second 10 % cut adds `0.9 x` the first, `1 - 0.9^2`
//!   in total.
//! * Different `u` in one family (other weights, other series): the copy with
//!   the larger `u` is applied first and every later copy is scaled by the
//!   earlier rates. `T` never exceeds `sum_i s_i x prod_{j != i} r_j`.
//! * Score `<= 0` copies (a negative weight) are additive and outside the
//!   product, as in every group.
//!
//! The search stays exact: adding a copy to any build raises `T` by at most
//! `s x prod r_others` (a telescoping argument over the `u` order), so a
//! relic's independent score is bounded by
//! `s x (product of the five strongest other relics' rate products)` per
//! multiplicative effect (see "Algorithm", step 3).
//!
//! Not stacking rules, deliberately ignored:
//!
//! * `compatibility_id`: a roll-time constraint (a random relic never carries
//!   two effects of one compatibility id; 0 of 531 relics of the reference
//!   save do, while loadouts freely combine them). Sharing it says nothing
//!   about effects on different relics.
//! * `is_strongest_effect`: marks the highest tier of a tier family (74 of the
//!   79 flagged families flag exactly their highest id). It is not a
//!   "best of the compatibility group" rule.
//! * `is_lower_value_stronger`: only tells which direction of a value is
//!   better; see `value` above.
//!
//! # Exclusive groups: the left-most rule
//!
//! The game applies the effect of the **left-most** relic of a group of
//! clashing effects and greys out the others (measured, ADR 0011, between two
//! normal slots and on the weapon sheet; normal versus deep slot order is not
//! measured). The search scores a group by its best effect, so the returned
//! build is ordered to make that true in game: within each half (normal slots,
//! deep slots) the relics are permuted, never changing the set of relics, the
//! half or the slot colours (a relic only moves to a slot whose colour it fits),
//! so that the relic holding a group's best-scoring effect sits left of the
//! relics holding a lesser effect of that group, as far as the colours allow.
//! When several groups ask for opposite orders the permutation satisfying most
//! constraints wins, then the one moving the fewest relics. A best relic in
//! the deep half with a rival in the normal half cannot be moved across halves:
//! that build is optimistic if the game orders normal slots first.
//! Whether duplicates of triggered or conditional effects stack is a per-effect
//! question the table answers where known (ADR 0006, 0011).
//!
//! # Ranking and distinctness
//!
//! Builds are ranked by score, then by number of relics placed (more is
//! better, so a zero-score relic still fills a slot), then by search order.
//! Slots may stay empty: leaving a slot empty is always allowed and scores 0.
//! A build with no relic at all is never returned. Builds are *distinct* when
//! their multisets of relic signatures (colour, deep flag, effects, curses)
//! differ per half, whatever the vessel or slot arrangement: duplicate copies of
//! the same relic are interchangeable (the lowest `ga_handle`s are used) and the
//! same relics in two vessels are one build (the first vessel found keeps it).
//!
//! # Diversity of the returned builds (issue #13)
//!
//! The plain top 5 under the ranking above tends to be near-copies (one
//! relic swapped). [`Optimiser`] therefore selects builds **greedily** under a
//! diversity rule with limit `m` ([`Optimiser::with_max_shared`], default
//! [`DEFAULT_MAX_SHARED`] = 4):
//!
//! * Build 1 is the exact optimum (ranking above).
//! * Build `k` is the best build, in the same ranking, that is not identical
//!   to any of the builds `1..k` and satisfies, against **each** earlier build
//!   `j`: *it uses a different vessel, or it shares at most `m` relics with
//!   build `j`*.
//! * Two builds *share* as many relics as the size of the multiset
//!   intersection of their relic signatures (colour, deep flag, effects,
//!   curses, the same signature as in distinctness above), so two copies of
//!   one relic are the same relic and are shared once per copy present in both.
//!
//! Rationale: with at most 6 relics, `m = 4` forces every alternative within a
//! vessel to replace at least 2 relics (a one-relic swap is not an
//! alternative), while a different vessel (other slot colours, other
//! ownership) is a real alternative even with similar relics. This is
//! *greedy*, not globally optimal over triples: the second build is the best
//! compatible with the first, even if another pair would give a better third.
//! `m >= 6` disables the overlap limit (only identical builds are excluded),
//! which is what [`best_builds`] does.
//!
//! # Pinned relics
//!
//! [`Optimiser::with_pinned`] makes a set of relic handles mandatory: every
//! returned build contains all of them, whatever slot or colour arrangement
//! suits them (a pin is a relic, not a slot). A pinned relic is its own
//! class, never part of the free pool. For each vessel the search first
//! enumerates the distinct ways to put the pinned relics in slots that take
//! them (deep relics in deep slots, colour rules; relics of one half and
//! colour are interchangeable between same-colour slots), then runs the usual
//! exact search over the remaining free slots and relics, starting from the
//! pinned relics' stacking state and score. Pinned relics score normally
//! (stacking, mix, target). The diversity rule counts only free relics: pinned
//! relics are shared by construction. Vessels that cannot host all pins do not
//! compete; when none can, [`PinConflict`]s say why. With nothing pinned the
//! search is exactly the unpinned one.
//!
//! # Algorithm
//!
//! Exact branch and bound, per vessel, with one result list shared by all
//! vessels so the threshold is global. With diversity, one search runs per
//! returned build (limit 1), with the earlier builds as constraints: a node is
//! pruned as soon as its relics share more than `m` with an earlier build of
//! the same vessel (sharing only grows along a branch), and earlier builds are
//! never offered again. The bound below is reused unchanged:
//!
//! 1. Relics are merged into *classes* of identical signature (a real save has
//!    528 signatures for 531 relics, so this mostly bounds multiplicity).
//! 2. Slots of one half with the same colour form a *run*: they share a sorted
//!    candidate list and pick strictly increasing positions (symmetry
//!    breaking: every multiset is generated once per arrangement). Empty slots
//!    in a run are trailing.
//! 3. Depth-first over runs. The *bound score* of a class (every effect
//!    counted without stacking, each multiplicative effect scaled by the
//!    strongest rate product the other relics could bring) is an upper bound
//!    of its marginal contribution, because stacking only removes positive
//!    score and a multiplicative copy gains at most `s x prod r_others`. The bound of a node is its
//!    exact score so far (stacking tracked incrementally) plus, per remaining
//!    run, the sum of the best remaining positive bound scores. A node is
//!    pruned when its `(score, filled)` bound cannot beat the current
//!    `limit`-th best. Candidate lists are sorted by bound score, so the
//!    scan of a list stops at the first pruned candidate.
//!
//! Worst case exponential, in practice the bound is tight: a full-size
//! inventory (about 550 relics, 11 vessels, 3 objectives) takes well under a
//! second in release. Dominated relics are not removed beyond the duplicate
//! merge; the bound already discards them.

use std::collections::{HashMap, HashSet};

use crate::gamedata::regulation::{EffectParam, Regulation};
use crate::gamedata::speffect::Rate;
use crate::save::profile::{Profile, RELIC_SLOTS};
use crate::stacking::{StackMode, StackTable};
use crate::weights::{Hero, Objective, WeightProfile};

/// Default number of builds returned.
pub const TOP_N: usize = 5;

/// Default limit of relics a returned build may share with a better returned
/// build of the same vessel; see the module docs.
pub const DEFAULT_MAX_SHARED: usize = 4;

/// Weight used for a curse whose weight in the profile is exactly `0.0`.
pub const DEFAULT_CURSE_WEIGHT: f64 = -1.0;

/// Slot colour that accepts a relic of any colour.
pub const ANY_COLOUR: i8 = 4;

pub use crate::mix::OBJECTIVES;

const NONE: u32 = u32::MAX;

/// Stacking group of an effect; see the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StackGroup {
    /// Shared `exclusivity_id`: one effect per build.
    Exclusive(i32),
    /// The effect id of an effect that does not stack with a copy of itself.
    Single(i32),
    /// Copies multiply: the rate field they scale (`physicsAttackRate`, ...)
    /// and whether the rate is above `1.0` (more) or below (less).
    Multiply(&'static str, bool),
}

impl StackGroup {
    /// Stacking group of an effect row, `None` when it adds up. The table is
    /// consulted first (`once` is [`StackGroup::Single`], `add` and `multiply`
    /// are `None` here: `multiply` needs the rate, see [`StackGroup::resolve`]),
    /// then the heuristic of the module docs.
    pub fn of(effect: &EffectParam, table: &StackTable) -> Option<StackGroup> {
        match table.mode(effect.id) {
            Some(StackMode::Once) => Some(StackGroup::Single(effect.id)),
            Some(StackMode::Add | StackMode::Multiply) => None,
            None => {
                if effect.exclusivity_id >= 0 {
                    Some(StackGroup::Exclusive(effect.exclusivity_id))
                } else if effect.permanent_sp_effect_id > 0
                    || effect.allow_heroes.iter().filter(|a| **a).count() == 1
                {
                    Some(StackGroup::Single(effect.id))
                } else {
                    None
                }
            }
        }
    }

    /// [`StackGroup::of`] plus the multiplicative family: a `multiply` entry
    /// with a usable rate (finite, positive, not `1.0`) is a
    /// [`StackGroup::Multiply`]; without one the effect adds up.
    pub fn resolve(
        effect: &EffectParam,
        table: &StackTable,
        rate: Option<Rate>,
    ) -> Option<StackGroup> {
        match (table.mode(effect.id), rate) {
            (Some(StackMode::Multiply), Some(r)) if usable_rate(r.factor) => {
                Some(StackGroup::Multiply(r.field, r.factor > 1.0))
            }
            _ => Self::of(effect, table),
        }
    }

    /// The mode to show for an effect in this group: the table's vocabulary,
    /// `None` for an exclusivity group (its own rule).
    pub fn mode(group: Option<StackGroup>) -> Option<StackMode> {
        match group {
            None => Some(StackMode::Add),
            Some(StackGroup::Single(_)) => Some(StackMode::Once),
            Some(StackGroup::Multiply(..)) => Some(StackMode::Multiply),
            Some(StackGroup::Exclusive(_)) => None,
        }
    }
}

fn usable_rate(r: f64) -> bool {
    r.is_finite() && r > 0.0 && (r - 1.0).abs() > 1e-9
}

/// Score of one effect or curse: `weight x value`, with the default curse
/// weight applied to a zero curse weight.
pub fn effect_score(weight: f64, value: f64, curse: bool) -> f64 {
    let weight = if curse && weight == 0.0 {
        DEFAULT_CURSE_WEIGHT
    } else {
        weight
    };
    weight * value
}

/// One effect or curse of a candidate relic, already scored.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoredEffect {
    /// `AttachEffectParam` id.
    pub effect_id: u32,
    /// Whether it is one of the relic's curses.
    pub curse: bool,
    /// `weight x value` (negative for curses).
    pub score: f64,
    /// Stacking group, if any.
    pub group: Option<StackGroup>,
    /// Rate factor of one copy (`1.06`, `0.9`); only read for
    /// [`StackGroup::Multiply`] effects, `1.0` otherwise.
    pub rate: f64,
    /// The effect is restricted to other heroes: kept on the relic, scored
    /// `0`, never grouped (see [`Optimiser::with_allow_inert_effects`]).
    pub inert: bool,
}

/// A relic that may be placed in a build.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// Save handle.
    pub ga_handle: u32,
    /// `EquipParamAntique` row id.
    pub relic_type: u32,
    /// Relic colour (`0..=3`).
    pub colour: u8,
    /// Deep relics fill deep slots, the others normal slots.
    pub deep: bool,
    /// Effects then curses.
    pub effects: Vec<ScoredEffect>,
}

/// The slot colours of a vessel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VesselSlots {
    /// `AntiqueStandParam` id.
    pub vessel_id: u32,
    /// Colours of slots 0-2.
    pub normal: [i8; 3],
    /// Colours of slots 3-5.
    pub deep: [i8; 3],
}

impl VesselSlots {
    fn colour(&self, slot: usize) -> i8 {
        if slot < 3 {
            self.normal[slot]
        } else {
            self.deep[slot - 3]
        }
    }
}

/// What one effect contributes inside a build.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectContribution {
    /// `AttachEffectParam` id.
    pub effect_id: u32,
    /// Whether it is a curse.
    pub curse: bool,
    /// Score on its own.
    pub base: f64,
    /// Score counted in this build (`0` when a stacking rule hides it, more
    /// than `base` for a later copy of a multiplicative effect).
    pub counted: f64,
    /// The effect is not allowed for the hero and scores `0`.
    pub inert: bool,
    /// How copies of the effect combine in this build (`None`: exclusivity
    /// group, or an inert effect).
    pub stack: Option<StackMode>,
}

/// A relic placed in a slot, with its contributions.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedRelic {
    /// Save handle.
    pub ga_handle: u32,
    /// `EquipParamAntique` row id.
    pub relic_type: u32,
    /// Sum of the counted scores of its effects.
    pub score: f64,
    /// Effects then curses, in the relic's order.
    pub effects: Vec<EffectContribution>,
}

/// A vessel with its relics.
#[derive(Debug, Clone, PartialEq)]
pub struct Build {
    /// `AntiqueStandParam` id.
    pub vessel_id: u32,
    /// Slots 0-2 normal, 3-5 deep, in vessel slot order; `None` = empty.
    pub slots: [Option<PlacedRelic>; RELIC_SLOTS],
    /// Total score (sum of the counted scores).
    pub score: f64,
}

impl Build {
    /// Relic handles in slot order, `None` for an empty slot.
    pub fn handles(&self) -> [Option<u32>; RELIC_SLOTS] {
        std::array::from_fn(|i| self.slots[i].as_ref().map(|r| r.ga_handle))
    }

    /// Number of relics placed.
    pub fn filled(&self) -> usize {
        self.slots.iter().flatten().count()
    }
}

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

/// Signature class: relics with identical colour, deep flag and scored effects.
struct Class {
    /// `(ga_handle, relic_type)`, ascending handle.
    members: Vec<(u32, u32)>,
    /// A pinned relic: alone in its class, pre-placed in every build.
    pinned: bool,
    deep: bool,
    colour: u8,
    effects: Vec<ScoredEffect>,
    /// Upper bound of the class's marginal contribution to any build: the
    /// sum of its effect scores, stacking ignored, each multiplicative effect
    /// scaled by the strongest rate product the other relics could bring.
    bound: f64,
}

fn build_classes(candidates: &[Candidate], pinned: &HashSet<u32>) -> Vec<Class> {
    type Sig = (
        Option<u32>,
        u8,
        bool,
        Vec<(u32, bool, u64, Option<StackGroup>, u64)>,
    );
    let mut index: HashMap<Sig, usize> = HashMap::new();
    let mut classes: Vec<Class> = Vec::new();
    for c in candidates {
        let mut effects = c.effects.clone();
        for e in &mut effects {
            // A multiplicative effect needs a usable rate; otherwise it adds.
            if matches!(e.group, Some(StackGroup::Multiply(..))) && !usable_rate(e.rate) {
                e.group = None;
            }
            if !matches!(e.group, Some(StackGroup::Multiply(..))) {
                e.rate = 1.0;
            }
        }
        effects.sort_by(|a, b| {
            (a.curse, a.effect_id)
                .cmp(&(b.curse, b.effect_id))
                .then(a.score.total_cmp(&b.score))
        });
        let pin = pinned.contains(&c.ga_handle).then_some(c.ga_handle);
        let sig: Sig = (
            pin,
            c.colour,
            c.deep,
            effects
                .iter()
                .map(|e| {
                    (
                        e.effect_id,
                        e.curse,
                        e.score.to_bits(),
                        e.group,
                        e.rate.to_bits(),
                    )
                })
                .collect(),
        );
        let at = *index.entry(sig).or_insert_with(|| {
            classes.push(Class {
                members: Vec::new(),
                pinned: pin.is_some(),
                deep: c.deep,
                colour: c.colour,
                bound: effects.iter().map(|e| e.score).sum(),
                effects,
            });
            classes.len() - 1
        });
        classes[at].members.push((c.ga_handle, c.relic_type));
    }
    for c in &mut classes {
        c.members.sort_unstable();
    }
    bound_multiplicative(&mut classes);
    classes
}

/// Rate product of the positive effects of `family` on one class.
fn relic_product(class: &Class, family: (&'static str, bool)) -> f64 {
    class
        .effects
        .iter()
        .filter(|e| e.score > 0.0 && e.group == Some(StackGroup::Multiply(family.0, family.1)))
        .map(|e| e.rate)
        .product()
}

/// Raises the bound of every class that carries a positive multiplicative
/// effect of an "up" family (`rate > 1`) to its worst-case marginal
/// contribution: a copy of score `s` gains at most `s x prod r` over the other
/// copies, and a build holds at most `RELIC_SLOTS - 1` other relics. For a
/// "down" family (`rate < 1`) a copy gains at most its own score.
fn bound_multiplicative(classes: &mut [Class]) {
    let mut families: HashMap<(&'static str, bool), Vec<f64>> = HashMap::new();
    for c in classes.iter() {
        let mut seen: Vec<(&'static str, bool)> = Vec::new();
        for e in &c.effects {
            if let (Some(StackGroup::Multiply(f, true)), true) = (e.group, e.score > 0.0)
                && !seen.contains(&(f, true))
            {
                seen.push((f, true));
                let r = relic_product(c, (f, true));
                let list = families.entry((f, true)).or_default();
                list.extend(std::iter::repeat_n(r, c.members.len().min(RELIC_SLOTS)));
            }
        }
    }
    for list in families.values_mut() {
        list.sort_by(|a, b| b.total_cmp(a));
        list.truncate(RELIC_SLOTS);
    }
    for c in classes.iter_mut() {
        let mut bound = 0.0;
        for e in &c.effects {
            let scaled = match (e.group, e.score > 0.0) {
                (Some(StackGroup::Multiply(f, true)), true) => {
                    let own = relic_product(c, (f, true));
                    let list = &families[&(f, true)];
                    let others: f64 = match list.iter().position(|x| *x == own) {
                        Some(i) => list
                            .iter()
                            .enumerate()
                            .filter(|(j, _)| *j != i)
                            .map(|(_, x)| x)
                            .product(),
                        None => list.iter().take(RELIC_SLOTS - 1).product(),
                    };
                    e.score * others * (own / e.rate) * (1.0 + 1e-12)
                }
                _ => e.score,
            };
            bound += scaled;
        }
        c.bound = bound;
    }
}

/// Whether a slot of colour `slot` takes a relic of colour `relic`.
fn slot_accepts(slot: i8, relic: u8) -> bool {
    slot == ANY_COLOUR || ((0..ANY_COLOUR).contains(&slot) && i16::from(relic) == i16::from(slot))
}

/// Same-colour slots of one half, searched together.
struct Run {
    /// Vessel slot indices, ascending.
    slots: Vec<usize>,
    /// Class indices, best bound score first, each class repeated
    /// `min(members, slots)` times.
    items: Vec<u32>,
    /// `prefix[i]` = sum of `max(0, score)` of `items[..i]`.
    prefix: Vec<f64>,
}

impl Run {
    /// Bound on the score of filling `r` slots with items at positions `>= from`.
    fn gain(&self, from: usize, r: usize) -> f64 {
        let to = (from + r).min(self.items.len());
        if from >= to {
            0.0
        } else {
            self.prefix[to] - self.prefix[from]
        }
    }

    /// Bound on the relics placed in `r` slots from position `from`.
    fn fill(&self, from: usize, r: usize) -> usize {
        r.min(self.items.len().saturating_sub(from))
    }
}

/// Runs over the slots of `vessel` that are not `taken` by a pinned relic;
/// pinned classes are never items.
fn build_runs(classes: &[Class], vessel: &VesselSlots, taken: &[u32; RELIC_SLOTS]) -> Vec<Run> {
    let mut runs = Vec::new();
    for half in 0..2usize {
        let mut colours: Vec<i8> = Vec::new();
        for slot in (half * 3..half * 3 + 3).filter(|&s| taken[s] == NONE) {
            let colour = vessel.colour(slot);
            if !colours.contains(&colour) {
                colours.push(colour);
            }
        }
        for colour in colours {
            let slots: Vec<usize> = (half * 3..half * 3 + 3)
                .filter(|&s| taken[s] == NONE && vessel.colour(s) == colour)
                .collect();
            let mut eligible: Vec<u32> = (0..classes.len() as u32)
                .filter(|&i| {
                    let c = &classes[i as usize];
                    !c.pinned && c.deep == (half == 1) && slot_accepts(colour, c.colour)
                })
                .collect();
            eligible.sort_by(|&a, &b| {
                classes[b as usize]
                    .bound
                    .total_cmp(&classes[a as usize].bound)
                    .then(a.cmp(&b))
            });
            let mut items = Vec::new();
            for i in eligible {
                let copies = classes[i as usize].members.len().min(slots.len());
                items.extend(std::iter::repeat_n(i, copies));
            }
            let mut prefix = vec![0.0];
            for &i in &items {
                let last = *prefix.last().unwrap_or(&0.0);
                prefix.push(last + classes[i as usize].bound.max(0.0));
            }
            runs.push(Run {
                slots,
                items,
                prefix,
            });
        }
    }
    runs
}

/// One positive copy of a multiplicative effect.
#[derive(Clone, Copy)]
struct Copy1 {
    /// Score per unit of rate, `s / |r - 1|`: the application order.
    u: f64,
    /// Score of the copy on its own.
    s: f64,
    /// Rate factor of the copy.
    r: f64,
}

impl Copy1 {
    fn of(e: &ScoredEffect) -> Copy1 {
        Copy1 {
            u: e.score / (e.rate - 1.0).abs(),
            s: e.score,
            r: e.rate,
        }
    }

    /// Application order: larger `u` first, then larger `s`, then larger `r`.
    fn order(a: &Copy1, b: &Copy1) -> std::cmp::Ordering {
        b.u.total_cmp(&a.u)
            .then(b.s.total_cmp(&a.s))
            .then(b.r.total_cmp(&a.r))
    }
}

/// Contribution of a family's copies, already in application order.
fn family_total(copies: &[Copy1]) -> f64 {
    let mut product = 1.0;
    let mut total = 0.0;
    for c in copies {
        total += c.s * product;
        product *= c.r;
    }
    total
}

/// What [`Stack::undo`] reverts.
enum Undo {
    /// Best score of group `.0` was `.1`.
    Group(usize, f64),
    /// A group was pushed.
    NewGroup,
    /// A copy was inserted at `.1` of family `.0`, whose total was `.2`.
    Copy(usize, usize, f64),
    /// A family was pushed.
    NewFamily,
}

/// A multiplicative family: its copies in application order and their total.
struct Family {
    key: (&'static str, bool),
    copies: Vec<Copy1>,
    total: f64,
}

/// Incremental stacking state: the best positive score per group and the
/// copies per multiplicative family.
#[derive(Default)]
struct Stack {
    groups: Vec<(StackGroup, f64)>,
    families: Vec<Family>,
    trail: Vec<Undo>,
}

impl Stack {
    /// Adds a class and returns the change of the build score.
    fn add(&mut self, effects: &[ScoredEffect]) -> f64 {
        let mut delta = 0.0;
        for e in effects {
            let Some(group) = e.group.filter(|_| e.score > 0.0) else {
                delta += e.score;
                continue;
            };
            if let StackGroup::Multiply(field, up) = group {
                delta += self.add_copy((field, up), Copy1::of(e));
                continue;
            }
            match self.groups.iter().position(|(g, _)| *g == group) {
                Some(i) => {
                    let best = self.groups[i].1;
                    if e.score > best {
                        delta += e.score - best;
                        self.trail.push(Undo::Group(i, best));
                        self.groups[i].1 = e.score;
                    }
                }
                None => {
                    delta += e.score;
                    self.trail.push(Undo::NewGroup);
                    self.groups.push((group, e.score));
                }
            }
        }
        delta
    }

    fn add_copy(&mut self, key: (&'static str, bool), copy: Copy1) -> f64 {
        let fam = match self.families.iter().position(|f| f.key == key) {
            Some(i) => i,
            None => {
                self.trail.push(Undo::NewFamily);
                self.families.push(Family {
                    key,
                    copies: Vec::new(),
                    total: 0.0,
                });
                self.families.len() - 1
            }
        };
        let family = &mut self.families[fam];
        let at = family
            .copies
            .partition_point(|c| Copy1::order(c, &copy).is_lt());
        let old = family.total;
        family.copies.insert(at, copy);
        family.total = family_total(&family.copies);
        self.trail.push(Undo::Copy(fam, at, old));
        family.total - old
    }

    fn mark(&self) -> usize {
        self.trail.len()
    }

    fn undo(&mut self, mark: usize) {
        while self.trail.len() > mark {
            match self.trail.pop() {
                Some(Undo::Group(i, old)) => self.groups[i].1 = old,
                Some(Undo::NewGroup) => {
                    self.groups.pop();
                }
                Some(Undo::Copy(fam, at, old)) => {
                    let family = &mut self.families[fam];
                    family.copies.remove(at);
                    family.total = old;
                }
                Some(Undo::NewFamily) => {
                    self.families.pop();
                }
                None => break,
            }
        }
    }
}

struct Entry {
    score: f64,
    filled: usize,
    vessel: VesselSlots,
    /// Class per vessel slot, [`NONE`] when empty.
    chosen: [u32; RELIC_SLOTS],
    /// Sorted class ids per half; identifies the build.
    key: [u32; RELIC_SLOTS],
}

/// `(score, filled)` strictly better than `other`, with a float tolerance.
fn better(a: (f64, usize), b: (f64, usize)) -> bool {
    let eps = 1e-9 * (1.0 + a.0.abs().max(b.0.abs()));
    a.0 > b.0 + eps || ((a.0 - b.0).abs() <= eps && a.1 > b.1)
}

/// The best distinct builds found so far.
struct Top {
    limit: usize,
    entries: Vec<Entry>,
    /// Keys of builds that must not be offered again.
    forbidden: Vec<[u32; RELIC_SLOTS]>,
}

impl Top {
    fn prunes(&self, bound: f64, filled: usize) -> bool {
        self.entries.len() >= self.limit
            && self
                .entries
                .last()
                .is_some_and(|w| !better((bound, filled), (w.score, w.filled)))
    }

    fn offer(&mut self, entry: Entry) {
        if entry.filled == 0
            || self.entries.iter().any(|e| e.key == entry.key)
            || self.forbidden.contains(&entry.key)
        {
            return;
        }
        if self.prunes(entry.score, entry.filled) {
            return;
        }
        let at = self
            .entries
            .iter()
            .position(|e| better((entry.score, entry.filled), (e.score, e.filled)))
            .unwrap_or(self.entries.len());
        self.entries.insert(at, entry);
        self.entries.truncate(self.limit);
    }
}

struct Search<'a> {
    classes: &'a [Class],
    vessel: VesselSlots,
    runs: Vec<Run>,
    /// `suffix_gain[r]`: bound of runs `r..`.
    suffix_gain: Vec<f64>,
    suffix_fill: Vec<usize>,
    stack: Stack,
    chosen: [u32; RELIC_SLOTS],
    used: Vec<u16>,
    /// Per earlier build of this vessel: copies of each class it uses.
    limits: Vec<Vec<u16>>,
    /// Relics shared so far with each of `limits`.
    shared: Vec<usize>,
    max_shared: usize,
    /// Score and relic count of the pinned relics already in place.
    base: (f64, usize),
    top: &'a mut Top,
}

impl<'a> Search<'a> {
    /// `pre` holds the pinned class of each slot taken by a pinned relic,
    /// [`NONE`] for the free slots.
    fn new(
        classes: &'a [Class],
        vessel: VesselSlots,
        selected: &[Entry],
        max_shared: usize,
        pre: [u32; RELIC_SLOTS],
        top: &'a mut Top,
    ) -> Self {
        let limits: Vec<Vec<u16>> = selected
            .iter()
            .filter(|e| e.vessel.vessel_id == vessel.vessel_id)
            .map(|e| {
                let mut counts = vec![0u16; classes.len()];
                for &c in e.chosen.iter().filter(|&&c| c != NONE) {
                    counts[c as usize] += 1;
                }
                counts
            })
            .collect();
        let runs = build_runs(classes, &vessel, &pre);
        let mut suffix_gain = vec![0.0; runs.len() + 1];
        let mut suffix_fill = vec![0; runs.len() + 1];
        for i in (0..runs.len()).rev() {
            suffix_gain[i] = suffix_gain[i + 1] + runs[i].gain(0, runs[i].slots.len());
            suffix_fill[i] = suffix_fill[i + 1] + runs[i].fill(0, runs[i].slots.len());
        }
        let mut stack = Stack::default();
        let mut used = vec![0; classes.len()];
        let mut base = (0.0, 0);
        for &c in pre.iter().filter(|&&c| c != NONE) {
            base.0 += stack.add(&classes[c as usize].effects);
            base.1 += 1;
            used[c as usize] += 1;
        }
        Search {
            classes,
            vessel,
            runs,
            suffix_gain,
            suffix_fill,
            stack,
            chosen: pre,
            used,
            shared: vec![0; limits.len()],
            limits,
            max_shared,
            base,
            top,
        }
    }

    /// Searches every arrangement of the free slots.
    fn run(&mut self) {
        let (score, filled) = self.base;
        self.dfs(0, 0, 0, score, filled);
    }

    fn dfs(&mut self, run: usize, k: usize, next: usize, score: f64, filled: usize) {
        if run == self.runs.len() {
            self.leaf(score, filled);
            return;
        }
        let len = self.runs[run].slots.len();
        if k == len {
            self.dfs(run + 1, 0, 0, score, filled);
            return;
        }
        let r = len - k;
        let tail_gain = self.suffix_gain[run + 1];
        let tail_fill = self.suffix_fill[run + 1];
        for idx in next..self.runs[run].items.len() {
            let item = self.runs[run].items[idx] as usize;
            let bound =
                score + self.classes[item].bound + self.runs[run].gain(idx + 1, r - 1) + tail_gain;
            let bound_fill = filled + 1 + self.runs[run].fill(idx + 1, r - 1) + tail_fill;
            if self.top.prunes(bound, bound_fill) {
                break;
            }
            if usize::from(self.used[item]) >= self.classes[item].members.len() {
                continue;
            }
            // Sharing with an earlier build grows by one while this copy of
            // the class is still within that build's copies.
            let used = self.used[item];
            let mut over = false;
            for (limit, shared) in self.limits.iter().zip(self.shared.iter_mut()) {
                if used < limit[item] {
                    *shared += 1;
                    over |= *shared > self.max_shared;
                }
            }
            if !over {
                let mark = self.stack.mark();
                let delta = self.stack.add(&self.classes[item].effects);
                self.used[item] += 1;
                self.chosen[self.runs[run].slots[k]] = item as u32;
                self.dfs(run, k + 1, idx + 1, score + delta, filled + 1);
                self.chosen[self.runs[run].slots[k]] = NONE;
                self.used[item] -= 1;
                self.stack.undo(mark);
            }
            for (limit, shared) in self.limits.iter().zip(self.shared.iter_mut()) {
                if used < limit[item] {
                    *shared -= 1;
                }
            }
        }
        // Empty slot: the rest of the run stays empty.
        if !self.top.prunes(score + tail_gain, filled + tail_fill) {
            self.dfs(run + 1, 0, 0, score, filled);
        }
    }

    fn leaf(&mut self, score: f64, filled: usize) {
        let mut key = [NONE; RELIC_SLOTS];
        for (i, &c) in self.chosen.iter().enumerate() {
            key[i] = c;
        }
        key[..3].sort_unstable();
        key[3..].sort_unstable();
        self.top.offer(Entry {
            score,
            filled,
            vessel: self.vessel,
            chosen: self.chosen,
            key,
        });
    }
}

/// Orders the relics of each half so that, in every exclusivity group, the
/// relic holding the best-scoring positive effect is left of the relics that
/// only hold a lesser one (the game applies the left-most; module docs). Only
/// permutes relics inside a half onto slots whose colour they fit.
fn left_most(
    classes: &[Class],
    vessel: &VesselSlots,
    picked: &mut [Option<(usize, u32, u32)>; RELIC_SLOTS],
) {
    let mut best: HashMap<i32, f64> = HashMap::new();
    let exclusive = |class: usize| {
        classes[class]
            .effects
            .iter()
            .filter(|e| e.score > 0.0)
            .filter_map(|e| match e.group {
                Some(StackGroup::Exclusive(g)) => Some((g, e.score)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    for (class, _, _) in picked.iter().flatten() {
        for (g, score) in exclusive(*class) {
            let b = best.entry(g).or_insert(score);
            *b = b.max(score);
        }
    }
    // Slot `a` must stay left of slot `b` (current slots, relics are tracked
    // by where they stand now).
    let mut constraints: Vec<(usize, usize)> = Vec::new();
    for (a, pa) in picked.iter().enumerate() {
        let Some((ca, _, _)) = pa else { continue };
        for (b, pb) in picked.iter().enumerate() {
            let Some((cb, _, _)) = pb else { continue };
            if a == b {
                continue;
            }
            let theirs = exclusive(*cb);
            let wins = exclusive(*ca).into_iter().any(|(g, score)| {
                score == best[&g]
                    && theirs.iter().any(|&(h, t)| h == g && t < best[&g])
                    && !theirs.iter().any(|&(h, t)| h == g && t == best[&g])
            });
            if wins {
                constraints.push((a, b));
            }
        }
    }
    if constraints.is_empty() {
        return;
    }
    const PERMUTATIONS: [[usize; 3]; 6] = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for half in 0..2usize {
        let base = half * 3;
        // `(satisfied, moved)` of the best arrangement so far; `to[old]` = new slot offset.
        let mut chosen: Option<((usize, usize), [usize; 3])> = None;
        for to in PERMUTATIONS {
            let mut fits = true;
            let mut moved = 0;
            // Empty slots stay empty: the set of occupied slots is unchanged.
            if to
                .iter()
                .enumerate()
                .any(|(old, &new)| picked[base + old].is_none() && new != old)
            {
                continue;
            }
            let mut position: [usize; RELIC_SLOTS] = std::array::from_fn(|i| i);
            for (old, &new) in to.iter().enumerate() {
                position[base + old] = base + new;
                if let Some((class, _, _)) = picked[base + old] {
                    fits &= slot_accepts(vessel.colour(base + new), classes[class].colour);
                    moved += usize::from(new != old);
                }
            }
            if !fits {
                continue;
            }
            let satisfied = constraints
                .iter()
                .filter(|(a, b)| position[*a] < position[*b])
                .count();
            if chosen.is_none_or(|((bs, bm), _)| {
                (satisfied, std::cmp::Reverse(moved)) > (bs, std::cmp::Reverse(bm))
            }) {
                chosen = Some(((satisfied, moved), to));
            }
        }
        if let Some((_, to)) = chosen {
            let old: [Option<(usize, u32, u32)>; 3] = std::array::from_fn(|i| picked[base + i]);
            for (i, &new) in to.iter().enumerate() {
                picked[base + new] = old[i];
            }
        }
    }
}

fn materialise(classes: &[Class], entry: &Entry) -> Build {
    let mut cursor = vec![0usize; classes.len()];
    let mut picked: [Option<(usize, u32, u32)>; RELIC_SLOTS] = [None; RELIC_SLOTS];
    for (slot, &c) in entry.chosen.iter().enumerate() {
        if c != NONE {
            let class = c as usize;
            let (handle, relic_type) = classes[class].members[cursor[class]];
            cursor[class] += 1;
            picked[slot] = Some((class, handle, relic_type));
        }
    }
    left_most(classes, &entry.vessel, &mut picked);
    // Best positive score per group, awarded to its first holder in slot order.
    let mut best: HashMap<StackGroup, f64> = HashMap::new();
    // Copies per multiplicative family: `(copy, slot, effect index)`.
    type Copies = Vec<(Copy1, usize, usize)>;
    let mut families: HashMap<(&'static str, bool), Copies> = HashMap::new();
    for (slot, p) in picked.iter().enumerate() {
        let Some((class, _, _)) = p else { continue };
        for (i, e) in classes[*class].effects.iter().enumerate() {
            match e.group.filter(|_| e.score > 0.0) {
                Some(StackGroup::Multiply(field, up)) => {
                    families
                        .entry((field, up))
                        .or_default()
                        .push((Copy1::of(e), slot, i));
                }
                Some(g) => {
                    let b = best.entry(g).or_insert(e.score);
                    if e.score > *b {
                        *b = e.score;
                    }
                }
                None => {}
            }
        }
    }
    // Multiplicative copies in application order, each counted at its score
    // times the rates applied before it.
    let mut multiplied: HashMap<(usize, usize), f64> = HashMap::new();
    for copies in families.values_mut() {
        copies.sort_by(|a, b| {
            Copy1::order(&a.0, &b.0)
                .then(a.1.cmp(&b.1))
                .then(a.2.cmp(&b.2))
        });
        let mut product = 1.0;
        for (copy, slot, i) in copies.iter() {
            multiplied.insert((*slot, *i), copy.s * product);
            product *= copy.r;
        }
    }
    let mut awarded: HashSet<StackGroup> = HashSet::new();
    let mut total = 0.0;
    let slots = std::array::from_fn(|slot| {
        let (class, ga_handle, relic_type) = picked[slot]?;
        let mut effects = Vec::new();
        let mut score = 0.0;
        for (i, e) in classes[class].effects.iter().enumerate() {
            let counted = match e.group.filter(|_| e.score > 0.0) {
                Some(StackGroup::Multiply(..)) => multiplied[&(slot, i)],
                Some(g) if best.get(&g) == Some(&e.score) && awarded.insert(g) => e.score,
                Some(_) => 0.0,
                None => e.score,
            };
            score += counted;
            effects.push(EffectContribution {
                effect_id: e.effect_id,
                curse: e.curse,
                base: e.score,
                counted,
                inert: e.inert,
                stack: if e.inert {
                    None
                } else {
                    StackGroup::mode(e.group)
                },
            });
        }
        total += score;
        Some(PlacedRelic {
            ga_handle,
            relic_type,
            score,
            effects,
        })
    });
    Build {
        vessel_id: entry.vessel.vessel_id,
        slots,
        score: total,
    }
}

/// The `limit` best distinct builds over all `vessels`, best first.
///
/// This is the exact search described in the module docs, without a diversity
/// limit (only identical builds are excluded); it knows nothing of game data,
/// only of scored candidates. Empty when `limit` is 0, there is no vessel, or
/// no build with at least one relic exists.
pub fn best_builds(candidates: &[Candidate], vessels: &[VesselSlots], limit: usize) -> Vec<Build> {
    best_builds_diverse(candidates, vessels, limit, RELIC_SLOTS)
}

/// Score of a fixed set of relics under the stacking rules: what a build made
/// of exactly these relics counts. Arrangement does not matter.
pub fn score_relics(relics: &[&Candidate]) -> f64 {
    let mut stack = Stack::default();
    relics.iter().map(|r| stack.add(&r.effects)).sum()
}

/// Greedy diverse selection: build 1 is the optimum, build `k` the best build
/// that differs from builds `1..k` and, against each of them, either uses
/// another vessel or shares at most `max_shared` relics (multiset
/// intersection of relic signatures). See "Diversity" in the module docs.
///
/// `max_shared >= 6` disables the overlap limit, which equals
/// [`best_builds`].
pub fn best_builds_diverse(
    candidates: &[Candidate],
    vessels: &[VesselSlots],
    limit: usize,
    max_shared: usize,
) -> Vec<Build> {
    best_builds_pinned(candidates, vessels, limit, max_shared, &HashSet::new()).unwrap_or_default()
}

/// A reason why the pinned relics cannot all be placed in some vessels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinConflict {
    /// Vessels (`AntiqueStandParam` ids) the reason applies to; empty for a
    /// reason that is about the relics, not a vessel.
    pub vessel_ids: Vec<u32>,
    /// Machine-readable reason: `pin_unavailable` (a pinned handle is not a
    /// candidate), `too_many_normal`, `too_many_deep`, `colour` (more locked
    /// relics of one colour than slots that take it) or `colour_mix` (each
    /// colour fits but not all together).
    pub code: &'static str,
    /// Human-readable reason.
    pub message: String,
}

/// Slot placements of the pinned classes in one vessel, one entry per
/// distinct outcome (pinned relics of one half and colour are
/// interchangeable between same-colour slots): the class of each pinned slot,
/// [`NONE`] elsewhere. A single all-free placement when nothing is pinned.
fn pin_placements(classes: &[Class], vessel: &VesselSlots) -> Vec<[u32; RELIC_SLOTS]> {
    let pins: Vec<usize> = (0..classes.len()).filter(|&i| classes[i].pinned).collect();
    let mut out = Vec::new();
    let mut seen: HashSet<Vec<(usize, i8)>> = HashSet::new();
    let mut at = [NONE; RELIC_SLOTS];
    fn go(
        classes: &[Class],
        vessel: &VesselSlots,
        pins: &[usize],
        n: usize,
        at: &mut [u32; RELIC_SLOTS],
        seen: &mut HashSet<Vec<(usize, i8)>>,
        out: &mut Vec<[u32; RELIC_SLOTS]>,
    ) {
        if n == pins.len() {
            let mut sig: Vec<(usize, i8)> = Vec::new();
            for (slot, &c) in at.iter().enumerate() {
                if c != NONE {
                    sig.push((c as usize * 2 + usize::from(slot >= 3), vessel.colour(slot)));
                }
            }
            sig.sort_unstable();
            if seen.insert(sig) {
                out.push(*at);
            }
            return;
        }
        let class = &classes[pins[n]];
        for slot in 0..RELIC_SLOTS {
            if at[slot] == NONE
                && (slot >= 3) == class.deep
                && slot_accepts(vessel.colour(slot), class.colour)
            {
                at[slot] = pins[n] as u32;
                go(classes, vessel, pins, n + 1, at, seen, out);
                at[slot] = NONE;
            }
        }
    }
    go(classes, vessel, &pins, 0, &mut at, &mut seen, &mut out);
    out
}

/// Colour names of the relic colours `0..=3`, as the app's fallback legend.
fn colour_name(colour: u8) -> &'static str {
    ["Red", "Blue", "Yellow", "Green"]
        .get(usize::from(colour))
        .copied()
        .unwrap_or("Unknown")
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Why no placement of the pinned classes exists in `vessel`.
fn explain_pins(classes: &[Class], vessel: &VesselSlots) -> Vec<(&'static str, String)> {
    let mut why = Vec::new();
    for deep in [false, true] {
        let half = if deep { "deep" } else { "normal" };
        let pins: Vec<&Class> = classes
            .iter()
            .filter(|c| c.pinned && c.deep == deep)
            .collect();
        let slots = if deep { 3..6 } else { 0..3 };
        if pins.len() > 3 {
            why.push((
                if deep {
                    "too_many_deep"
                } else {
                    "too_many_normal"
                },
                format!(
                    "{} locked {half} relics but the vessel has 3 {half} slots",
                    pins.len()
                ),
            ));
            continue;
        }
        let mut colours: Vec<u8> = pins.iter().map(|c| c.colour).collect();
        colours.sort_unstable();
        colours.dedup();
        for colour in colours {
            let need = pins.iter().filter(|c| c.colour == colour).count();
            let have = slots
                .clone()
                .filter(|&s| slot_accepts(vessel.colour(s), colour))
                .count();
            if need > have {
                why.push((
                    "colour",
                    format!(
                        "{need} locked {half} {name} {} but the vessel has {} that {} {name}",
                        if need == 1 { "relic" } else { "relics" },
                        plural(have, &format!("{half} slot"), &format!("{half} slots")),
                        if have == 1 { "takes" } else { "take" },
                        name = colour_name(colour),
                    ),
                ));
            }
        }
    }
    if why.is_empty() {
        why.push((
            "colour_mix",
            "the colours of the locked relics cannot all be placed in this vessel's slots"
                .to_owned(),
        ));
    }
    why
}

/// [`best_builds_diverse`] where every relic whose handle is in `pinned` must
/// be in every returned build (see "Pinned relics" in the module docs). The
/// search stays exact; with nothing pinned it is the same search as before.
///
/// `Err` holds the reasons when no vessel can host all the pinned relics (or
/// a pinned handle is not among `candidates`); only vessels that can host
/// them compete otherwise.
pub fn best_builds_pinned(
    candidates: &[Candidate],
    vessels: &[VesselSlots],
    limit: usize,
    max_shared: usize,
    pinned: &HashSet<u32>,
) -> Result<Vec<Build>, Vec<PinConflict>> {
    let missing: Vec<u32> = {
        let have: HashSet<u32> = candidates.iter().map(|c| c.ga_handle).collect();
        let mut m: Vec<u32> = pinned
            .iter()
            .copied()
            .filter(|h| !have.contains(h))
            .collect();
        m.sort_unstable();
        m
    };
    if !missing.is_empty() {
        return Err(vec![PinConflict {
            vessel_ids: Vec::new(),
            code: "pin_unavailable",
            message: format!(
                "{} cannot be used as {}",
                plural(missing.len(), "locked relic", "locked relics"),
                if missing.len() == 1 {
                    "a candidate"
                } else {
                    "candidates"
                }
            ),
        }]);
    }
    if limit == 0 {
        return Ok(Vec::new());
    }
    let classes = build_classes(candidates, pinned);
    let placements: Vec<(VesselSlots, Vec<[u32; RELIC_SLOTS]>)> = vessels
        .iter()
        .map(|&v| (v, pin_placements(&classes, &v)))
        .collect();
    if !pinned.is_empty() && !vessels.is_empty() && placements.iter().all(|(_, p)| p.is_empty()) {
        let mut out: Vec<PinConflict> = Vec::new();
        for (v, _) in &placements {
            for (code, message) in explain_pins(&classes, v) {
                match out
                    .iter_mut()
                    .find(|c| c.code == code && c.message == message)
                {
                    Some(c) => c.vessel_ids.push(v.vessel_id),
                    None => out.push(PinConflict {
                        vessel_ids: vec![v.vessel_id],
                        code,
                        message,
                    }),
                }
            }
        }
        return Err(out);
    }
    let mut selected: Vec<Entry> = Vec::new();
    for _ in 0..limit {
        let mut top = Top {
            limit: 1,
            entries: Vec::new(),
            forbidden: selected.iter().map(|e| e.key).collect(),
        };
        for (vessel, pre) in &placements {
            for &pre in pre {
                Search::new(&classes, *vessel, &selected, max_shared, pre, &mut top).run();
            }
        }
        match top.entries.pop() {
            Some(entry) => selected.push(entry),
            None => break,
        }
    }
    Ok(selected.iter().map(|e| materialise(&classes, e)).collect())
}

// ---------------------------------------------------------------------------
// Game data resolution
// ---------------------------------------------------------------------------

/// Optimiser for one profile, regulation and weight profile.
pub struct Optimiser<'a> {
    profile: &'a Profile,
    regulation: &'a Regulation,
    weights: &'a WeightProfile,
    deep_weights: Option<&'a WeightProfile>,
    value: Box<dyn Fn(u32) -> f64 + 'a>,
    rates: Box<dyn Fn(u32) -> Option<Rate> + 'a>,
    stacking: &'a StackTable,
    owned_vessels: Option<HashSet<u32>>,
    max_shared: usize,
    allow_inert: bool,
    limit: usize,
    pinned: HashSet<u32>,
    excluded: HashSet<u32>,
}

impl<'a> Optimiser<'a> {
    /// Optimiser using every vessel the profile lists, a value of 1 per effect and
    /// relics with inert effects allowed.
    pub fn new(
        profile: &'a Profile,
        regulation: &'a Regulation,
        weights: &'a WeightProfile,
    ) -> Self {
        Optimiser {
            profile,
            regulation,
            weights,
            deep_weights: None,
            value: Box::new(|_| 1.0),
            rates: Box::new(|_| None),
            stacking: StackTable::builtin(),
            owned_vessels: None,
            max_shared: DEFAULT_MAX_SHARED,
            allow_inert: true,
            limit: TOP_N,
            pinned: HashSet::new(),
            excluded: HashSet::new(),
        }
    }

    /// Whether relics that carry an effect or curse the hero is not allowed to
    /// use are candidates (default `true`). Such an effect scores `0`, is
    /// flagged `inert` and never stacks; the relic's other effects count.
    /// `false` is the strict rule: the relic is not a candidate (ADR 0009).
    pub fn with_allow_inert_effects(mut self, allow: bool) -> Self {
        self.allow_inert = allow;
        self
    }

    /// Scores the **deep** relics (those whose [`Candidate::deep`] is set) with
    /// `weights` instead of the profile given to [`Optimiser::new`], which keeps
    /// scoring the normal relics. Used by a Nightlord target: the boss of a
    /// Depth of Night run is random, so the target steers the normal relics only.
    ///
    /// A relic's effects are scored with the weights of its own class, once, when
    /// the candidates are built; the stacking rules then read those scores like
    /// any others. Two copies of one effect (a normal and a deep relic) may thus
    /// carry different scores: a `once` / exclusive group counts the best
    /// positive one, a multiplicative family orders its copies by score per unit
    /// of rate, additive effects sum. The search, [`Optimiser::score_builds`]
    /// and everything else built on the candidates use the same scores, so the
    /// result stays exact. Without this call both classes use the same weights.
    pub fn with_deep_weights(mut self, weights: &'a WeightProfile) -> Self {
        self.deep_weights = Some(weights);
        self
    }

    /// Replaces the value of an effect (default 1.0); see the module docs.
    pub fn with_values(mut self, value: impl Fn(u32) -> f64 + 'a) -> Self {
        self.value = Box::new(value);
        self
    }

    /// Replaces the rate field of an effect (default: none, so every
    /// `multiply` effect of the stacking table adds up); see the module docs.
    /// The app passes `EffectValues::rate_fn()`.
    pub fn with_rates(mut self, rates: impl Fn(u32) -> Option<Rate> + 'a) -> Self {
        self.rates = Box::new(rates);
        self
    }

    /// Replaces the stacking table (default: [`StackTable::builtin`]).
    pub fn with_stacking(mut self, table: &'a StackTable) -> Self {
        self.stacking = table;
        self
    }

    /// Restricts the vessels to these `AntiqueStandParam` ids.
    pub fn with_owned_vessels(mut self, owned: HashSet<u32>) -> Self {
        self.owned_vessels = Some(owned);
        self
    }

    /// Sets how many relics a returned build may share with a better returned
    /// build of the same vessel (default [`DEFAULT_MAX_SHARED`]); see the
    /// module docs. `6` or more disables the limit.
    pub fn with_max_shared(mut self, max_shared: usize) -> Self {
        self.max_shared = max_shared;
        self
    }

    /// Pins relics by handle: every returned build contains all of them
    /// (module docs, "Pinned relics"). Default: none.
    pub fn with_pinned(mut self, pinned: HashSet<u32>) -> Self {
        self.pinned = pinned;
        self
    }

    /// Removes relics by handle from the candidate pool (ADR 0019, update):
    /// they appear in no returned build. Nothing else changes (stacking, mix,
    /// target, vessels, pins). Default: none. Callers keep pins and exclusions
    /// disjoint; an excluded pin is simply not a candidate.
    pub fn with_excluded(mut self, excluded: HashSet<u32>) -> Self {
        self.excluded = excluded;
        self
    }

    /// Whether the relic with this handle is a candidate of `hero`.
    pub fn is_candidate(&self, hero: Hero, objective: Objective, handle: u32) -> bool {
        let only = HashSet::from([handle]);
        !self.candidates_of(hero, objective, Some(&only)).is_empty()
    }

    /// Sets how many builds [`Optimiser::optimise`] and
    /// [`Optimiser::optimise_vessel`] return (default [`TOP_N`]).
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    /// Relics that may be used by `hero`, scored for `objective`.
    pub fn candidates(&self, hero: Hero, objective: Objective) -> Vec<Candidate> {
        self.candidates_of(hero, objective, None)
    }

    /// [`Optimiser::candidates`], optionally only the relics whose handle is in `only`.
    fn candidates_of(
        &self,
        hero: Hero,
        objective: Objective,
        only: Option<&HashSet<u32>>,
    ) -> Vec<Candidate> {
        let hero_type = hero.hero_type();
        let mut out = Vec::new();
        'relics: for relic in &self.profile.relics {
            if only.is_some_and(|o| !o.contains(&relic.ga_handle)) {
                continue;
            }
            if self.excluded.contains(&relic.ga_handle) {
                continue;
            }
            let Some(param) = self.regulation.relic(relic.real_item_id as i32) else {
                continue;
            };
            let mut effects = Vec::new();
            let ids = relic
                .effects
                .iter()
                .map(|e| (e, false))
                .chain(relic.curses.iter().map(|e| (e, true)));
            for (id, curse) in ids {
                let Some(&id) = id.as_ref() else { continue };
                let Some(effect) = self.regulation.effect(id as i32) else {
                    continue 'relics;
                };
                let inert = !effect.allows_hero(hero_type);
                if inert && !self.allow_inert {
                    continue 'relics;
                }
                let weights = match self.deep_weights {
                    Some(deep) if relic.is_deep => deep,
                    _ => self.weights,
                };
                let weight = weights.weight(hero, objective, id);
                let rate = if inert { None } else { (self.rates)(id) };
                let group = if inert {
                    None
                } else {
                    StackGroup::resolve(effect, self.stacking, rate)
                };
                effects.push(ScoredEffect {
                    effect_id: id,
                    curse,
                    score: if inert {
                        0.0
                    } else {
                        effect_score(weight, (self.value)(id), curse)
                    },
                    group,
                    rate: rate.map_or(1.0, |r| r.factor),
                    inert,
                });
            }
            out.push(Candidate {
                ga_handle: relic.ga_handle,
                relic_type: relic.real_item_id,
                colour: param.color,
                deep: relic.is_deep,
                effects,
            });
        }
        out
    }

    /// The vessels `hero` may use, in profile order (universal first).
    pub fn vessels(&self, hero: Hero) -> Vec<VesselSlots> {
        let Some(loadout) = self.profile.hero(hero.hero_type()) else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for v in loadout.vessels() {
            if !seen.insert(v.vessel_id)
                || self
                    .owned_vessels
                    .as_ref()
                    .is_some_and(|o| !o.contains(&v.vessel_id))
            {
                continue;
            }
            let Some(param) = self.regulation.vessel(v.vessel_id as i32) else {
                continue;
            };
            let own = i16::from(param.hero_type) == i16::from(hero.hero_type());
            if own || !(1..=10).contains(&param.hero_type) {
                out.push(VesselSlots {
                    vessel_id: v.vessel_id,
                    normal: param.normal_colors,
                    deep: param.deep_colors,
                });
            }
        }
        out
    }

    /// Score of each build's relics under `objective`, with the stacking rules
    /// and without moving anything (a build keeps every relic it has). `None`
    /// for a build with a relic that is not a candidate of `hero`.
    pub fn score_builds(
        &self,
        hero: Hero,
        objective: Objective,
        builds: &[Build],
    ) -> Vec<Option<f64>> {
        let wanted: HashSet<u32> = builds
            .iter()
            .flat_map(|b| b.slots.iter().flatten().map(|r| r.ga_handle))
            .collect();
        let by_handle: HashMap<u32, Candidate> = self
            .candidates_of(hero, objective, Some(&wanted))
            .into_iter()
            .map(|c| (c.ga_handle, c))
            .collect();
        builds
            .iter()
            .map(|b| {
                let relics = b
                    .slots
                    .iter()
                    .flatten()
                    .map(|r| by_handle.get(&r.ga_handle))
                    .collect::<Option<Vec<_>>>()?;
                Some(score_relics(&relics))
            })
            .collect()
    }

    /// Top builds (default [`TOP_N`]) for one objective over all usable
    /// vessels, selected under the diversity rule. Empty when the pinned
    /// relics fit no vessel; see [`Optimiser::optimise_checked`].
    pub fn optimise(&self, hero: Hero, objective: Objective) -> Vec<Build> {
        self.optimise_checked(hero, objective, None)
            .unwrap_or_default()
    }

    /// Top builds of a single vessel (empty if the hero cannot use it).
    pub fn optimise_vessel(&self, hero: Hero, objective: Objective, vessel_id: u32) -> Vec<Build> {
        self.optimise_checked(hero, objective, Some(vessel_id))
            .unwrap_or_default()
    }

    /// [`Optimiser::optimise`] (all usable vessels, `vessel` `None`) or
    /// [`Optimiser::optimise_vessel`], reporting why the pinned relics fit
    /// no vessel instead of returning an empty list.
    pub fn optimise_checked(
        &self,
        hero: Hero,
        objective: Objective,
        vessel: Option<u32>,
    ) -> Result<Vec<Build>, Vec<PinConflict>> {
        let vessels: Vec<VesselSlots> = self
            .vessels(hero)
            .into_iter()
            .filter(|v| vessel.is_none_or(|id| v.vessel_id == id))
            .collect();
        best_builds_pinned(
            &self.candidates(hero, objective),
            &vessels,
            self.limit,
            self.max_shared,
            &self.pinned,
        )
    }

    /// Top builds for every objective, in [`OBJECTIVES`] order.
    pub fn optimise_all(&self, hero: Hero) -> Vec<(Objective, Vec<Build>)> {
        OBJECTIVES
            .iter()
            .map(|&o| (o, self.optimise(hero, o)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stacking::StackTable;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// Effect pool: id -> (score, group). Scores are small integers so sums
    /// are exact in floating point.
    fn pool_effect(id: u32) -> ScoredEffect {
        let (score, group, rate) = match id {
            1 => (3.0, None, 1.0),
            2 => (2.0, None, 1.0),
            3 => (1.0, None, 1.0),
            4 => (0.0, None, 1.0),
            5 => (4.0, Some(StackGroup::Exclusive(1)), 1.0),
            6 => (3.0, Some(StackGroup::Exclusive(1)), 1.0),
            7 => (2.0, Some(StackGroup::Single(7)), 1.0),
            8 => (5.0, Some(StackGroup::Single(8)), 1.0),
            9 => (-1.0, Some(StackGroup::Exclusive(2)), 1.0),
            10 => (-2.0, None, 1.0),
            12 => (0.0, None, 1.0),
            13 => (
                3.0,
                Some(StackGroup::Multiply("physicsAttackRate", true)),
                1.1,
            ),
            14 => (
                2.0,
                Some(StackGroup::Multiply("physicsAttackRate", true)),
                1.05,
            ),
            15 => (
                2.0,
                Some(StackGroup::Multiply("magicDamageCutRate", false)),
                0.9,
            ),
            _ => (-3.0, Some(StackGroup::Single(11)), 1.0),
        };
        ScoredEffect {
            effect_id: id,
            curse: (9..=11).contains(&id),
            score,
            group,
            rate,
            inert: id == 12,
        }
    }

    fn random_inventory(rng: &mut Rng) -> (Vec<Candidate>, Vec<VesselSlots>) {
        let n = 4 + rng.below(8) as usize;
        let mut cands: Vec<Candidate> = Vec::new();
        for i in 0..n {
            if i > 0 && rng.below(4) == 0 {
                let mut copy = cands[rng.below(i as u64) as usize].clone();
                copy.ga_handle = 100 + i as u32;
                cands.push(copy);
                continue;
            }
            let deep = rng.below(2) == 0;
            let mut effects = Vec::new();
            for _ in 0..1 + rng.below(3) {
                let id = 1 + rng.below(9) as u32;
                effects.push(pool_effect(if id == 9 { 12 } else { id }));
            }
            if deep {
                for _ in 0..rng.below(3) {
                    effects.push(pool_effect(9 + rng.below(3) as u32));
                }
            }
            if rng.below(3) == 0 {
                effects.push(pool_effect(13 + rng.below(3) as u32));
            }
            cands.push(Candidate {
                ga_handle: 100 + i as u32,
                relic_type: 1,
                colour: rng.below(4) as u8,
                deep,
                effects,
            });
        }
        let vessels = (0..1 + rng.below(3))
            .map(|v| VesselSlots {
                vessel_id: v as u32 + 1,
                normal: std::array::from_fn(|_| rng.below(5) as i8),
                deep: std::array::from_fn(|_| rng.below(5) as i8),
            })
            .collect();
        (cands, vessels)
    }

    /// Independent evaluation of the documented stacking rule.
    fn reference_score(relics: &[&Candidate]) -> f64 {
        let mut groups: HashMap<StackGroup, f64> = HashMap::new();
        let mut families: HashMap<StackGroup, Vec<(f64, f64, f64)>> = HashMap::new();
        let mut total = 0.0;
        for e in relics.iter().flat_map(|r| &r.effects) {
            match e.group {
                Some(g @ StackGroup::Multiply(..)) if e.score > 0.0 => {
                    families.entry(g).or_default().push((
                        e.score / (e.rate - 1.0).abs(),
                        e.score,
                        e.rate,
                    ));
                }
                Some(g) if e.score > 0.0 => {
                    let b = groups.entry(g).or_insert(0.0);
                    *b = b.max(e.score);
                }
                _ => total += e.score,
            }
        }
        for copies in families.values_mut() {
            // Largest score per unit of rate first.
            copies.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.total_cmp(&a.1)));
            let mut product = 1.0;
            for (_, s, r) in copies.iter() {
                total += s * product;
                product *= r;
            }
        }
        total + groups.values().sum::<f64>()
    }

    fn signature(c: &Candidate) -> String {
        let mut e: Vec<String> = c
            .effects
            .iter()
            .map(|e| format!("{}:{}", e.effect_id, e.curse))
            .collect();
        e.sort();
        format!("{}/{}/{}", c.colour, c.deep, e.join(","))
    }

    fn build_key(build: &Build, cands: &[Candidate]) -> String {
        let sig = |range: std::ops::Range<usize>| {
            let mut v: Vec<String> = range
                .filter_map(|i| build.slots[i].as_ref())
                .map(|p| signature(cands.iter().find(|c| c.ga_handle == p.ga_handle).unwrap()))
                .collect();
            v.sort();
            v.join("|")
        };
        format!("{}#{}", sig(0..3), sig(3..6))
    }

    fn colour_ok(slot_colour: i8, relic: &Candidate) -> bool {
        slot_colour == ANY_COLOUR || i16::from(slot_colour) == i16::from(relic.colour)
    }

    /// Every assignment of relics to slots, best distinct builds by
    /// `(score, filled)`.
    fn brute(cands: &[Candidate], vessels: &[VesselSlots], limit: usize) -> Vec<(f64, usize)> {
        fn rec(
            slot: usize,
            vessel: &VesselSlots,
            cands: &[Candidate],
            used: &mut Vec<usize>,
            placed: &mut Vec<Option<usize>>,
            best: &mut HashMap<String, (f64, usize)>,
        ) {
            if slot == 6 {
                let chosen: Vec<&Candidate> = placed.iter().flatten().map(|&i| &cands[i]).collect();
                if chosen.is_empty() {
                    return;
                }
                let sig = |range: std::ops::Range<usize>| {
                    let mut v: Vec<String> = range
                        .filter_map(|i| placed[i])
                        .map(|i| signature(&cands[i]))
                        .collect();
                    v.sort();
                    v.join("|")
                };
                let key = format!("{}#{}", sig(0..3), sig(3..6));
                best.insert(key, (reference_score(&chosen), chosen.len()));
                return;
            }
            placed.push(None);
            rec(slot + 1, vessel, cands, used, placed, best);
            placed.pop();
            for (i, c) in cands.iter().enumerate() {
                if used.contains(&i) || c.deep != (slot >= 3) || !colour_ok(vessel.colour(slot), c)
                {
                    continue;
                }
                used.push(i);
                placed.push(Some(i));
                rec(slot + 1, vessel, cands, used, placed, best);
                placed.pop();
                used.pop();
            }
        }
        let mut best = HashMap::new();
        for v in vessels {
            rec(0, v, cands, &mut Vec::new(), &mut Vec::new(), &mut best);
        }
        let mut all: Vec<(f64, usize)> = best.into_values().collect();
        all.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
        all.truncate(limit);
        all
    }

    fn check_build(build: &Build, cands: &[Candidate], vessels: &[VesselSlots]) {
        let vessel = vessels
            .iter()
            .find(|v| v.vessel_id == build.vessel_id)
            .expect("vessel exists");
        let mut seen = HashSet::new();
        let mut chosen = Vec::new();
        for (slot, placed) in build.slots.iter().enumerate() {
            let Some(p) = placed else { continue };
            assert!(seen.insert(p.ga_handle), "relic used twice");
            let c = cands.iter().find(|c| c.ga_handle == p.ga_handle).unwrap();
            assert_eq!(c.deep, slot >= 3, "deep flag vs slot half");
            assert!(colour_ok(vessel.colour(slot), c), "slot colour");
            chosen.push(c);
        }
        assert!(!chosen.is_empty());
        assert!((reference_score(&chosen) - build.score).abs() < 1e-9);
        let by_relic: f64 = build.slots.iter().flatten().map(|p| p.score).sum();
        assert!((by_relic - build.score).abs() < 1e-9);
    }

    #[test]
    fn matches_brute_force_on_random_inventories() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut nonempty = 0;
        for case in 0..300 {
            let (cands, vessels) = random_inventory(&mut rng);
            for limit in [1, TOP_N] {
                let got = best_builds(&cands, &vessels, limit);
                let want = brute(&cands, &vessels, limit);
                let scores: Vec<(f64, usize)> = got.iter().map(|b| (b.score, b.filled())).collect();
                assert_eq!(scores.len(), want.len(), "case {case} limit {limit}");
                for (g, w) in scores.iter().zip(&want) {
                    assert!(
                        (g.0 - w.0).abs() < 1e-9 && g.1 == w.1,
                        "case {case}: {scores:?} vs {want:?}"
                    );
                }
                let keys: HashSet<String> = got.iter().map(|b| build_key(b, &cands)).collect();
                assert_eq!(keys.len(), got.len(), "distinct");
                for b in &got {
                    check_build(b, &cands, &vessels);
                }
                nonempty += usize::from(!got.is_empty());
            }
            // Single vessels too.
            for v in &vessels {
                let got = best_builds(&cands, std::slice::from_ref(v), TOP_N);
                let want = brute(&cands, std::slice::from_ref(v), TOP_N);
                assert_eq!(got.len(), want.len(), "case {case} vessel {}", v.vessel_id);
                for (g, w) in got.iter().zip(&want) {
                    assert!((g.score - w.0).abs() < 1e-9 && g.filled() == w.1);
                }
            }
        }
        assert!(nonempty > 400, "generator produced too many empty cases");
    }

    /// The inventory with the scores of every deep relic rescaled, as a target
    /// does to the normal class (`Optimiser::with_deep_weights`): an effect id
    /// then scores differently on a normal and on a deep relic, also inside a
    /// stacking group.
    fn rescale_class(cands: &[Candidate], deep: bool, factor: f64) -> Vec<Candidate> {
        cands
            .iter()
            .cloned()
            .map(|mut c| {
                if c.deep == deep {
                    for e in &mut c.effects {
                        e.score *= factor;
                    }
                }
                c
            })
            .collect()
    }

    #[test]
    fn per_class_scores_keep_the_search_exact() {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03);
        let mut nonempty = 0;
        for case in 0..300 {
            let (cands, vessels) = random_inventory(&mut rng);
            // Exact in floating point: powers of two, a sign flip, zero.
            let factor = [2.0, 0.5, -1.0, 0.0][rng.below(4) as usize];
            let cands = rescale_class(&cands, rng.below(2) == 0, factor);
            for limit in [1, TOP_N] {
                let got = best_builds(&cands, &vessels, limit);
                let want = brute(&cands, &vessels, limit);
                assert_eq!(got.len(), want.len(), "case {case} limit {limit}");
                for (g, w) in got.iter().zip(&want) {
                    assert!(
                        (g.score - w.0).abs() < 1e-9 && g.filled() == w.1,
                        "case {case} factor {factor}"
                    );
                }
                for b in &got {
                    check_build(b, &cands, &vessels);
                }
                nonempty += usize::from(!got.is_empty());
            }
        }
        assert!(nonempty > 400);
    }

    /// Without a stacking group shared by the classes, the deep slots do not
    /// depend on the normal class' scores: rescaling it (a target) leaves the
    /// best deep part as good as before, and the build's score is the best
    /// normal part under the new scores plus that deep part.
    #[test]
    fn deep_part_ignores_the_normal_class_without_shared_groups() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        let mut checked = 0;
        for case in 0..300 {
            let (cands, vessels) = random_inventory(&mut rng);
            // Ungrouped effects only (ids 1 to 4 and 10 of the pool).
            let cands: Vec<Candidate> = cands
                .into_iter()
                .map(|mut c| {
                    c.effects.retain(|e| e.group.is_none());
                    c
                })
                .collect();
            let targeted = rescale_class(&cands, false, 2.0);
            for v in &vessels {
                let slots = std::slice::from_ref(v);
                let (Some(a), Some(b)) = (
                    best_builds(&cands, slots, 1).into_iter().next(),
                    best_builds(&targeted, slots, 1).into_iter().next(),
                ) else {
                    continue;
                };
                let part = |build: &Build, pool: &[Candidate], deep: bool| -> f64 {
                    let relics: Vec<&Candidate> = build
                        .slots
                        .iter()
                        .flatten()
                        .filter_map(|p| pool.iter().find(|c| c.ga_handle == p.ga_handle))
                        .filter(|c| c.deep == deep)
                        .collect();
                    score_relics(&relics)
                };
                // The best deep part is the same under both inventories.
                assert!(
                    (part(&a, &cands, true) - part(&b, &targeted, true)).abs() < 1e-9,
                    "case {case}"
                );
                // The normal part is the best under the rescaled class: twice
                // the untargeted optimum, normal scores being doubled.
                assert!(
                    (2.0 * part(&a, &cands, false) - part(&b, &targeted, false)).abs() < 1e-9,
                    "case {case}"
                );
                checked += 1;
            }
        }
        assert!(checked > 100, "checked {checked}");
    }

    /// Signature multiset of a build, sorted.
    fn build_sigs(build: &Build, cands: &[Candidate]) -> Vec<String> {
        let mut v: Vec<String> = build
            .slots
            .iter()
            .flatten()
            .map(|p| signature(cands.iter().find(|c| c.ga_handle == p.ga_handle).unwrap()))
            .collect();
        v.sort();
        v
    }

    /// Size of the multiset intersection of two sorted lists.
    fn shared(a: &[String], b: &[String]) -> usize {
        let (mut i, mut j, mut n) = (0, 0, 0);
        while i < a.len() && j < b.len() {
            match a[i].cmp(&b[j]) {
                std::cmp::Ordering::Less => i += 1,
                std::cmp::Ordering::Greater => j += 1,
                std::cmp::Ordering::Equal => {
                    n += 1;
                    i += 1;
                    j += 1;
                }
            }
        }
        n
    }

    /// Every `(vessel, key)` build: `(vessel, key, sigs, score, filled)`.
    type Cand = (u32, String, Vec<String>, f64, usize);

    fn all_builds(cands: &[Candidate], vessels: &[VesselSlots]) -> Vec<Cand> {
        fn rec(
            slot: usize,
            vessel: &VesselSlots,
            cands: &[Candidate],
            used: &mut Vec<usize>,
            placed: &mut Vec<Option<usize>>,
            out: &mut HashMap<(u32, String), Cand>,
        ) {
            if slot == 6 {
                let chosen: Vec<&Candidate> = placed.iter().flatten().map(|&i| &cands[i]).collect();
                if chosen.is_empty() {
                    return;
                }
                let half = |range: std::ops::Range<usize>| {
                    let mut v: Vec<String> = range
                        .filter_map(|i| placed[i])
                        .map(|i| signature(&cands[i]))
                        .collect();
                    v.sort();
                    v
                };
                let key = format!("{}#{}", half(0..3).join("|"), half(3..6).join("|"));
                let mut sigs: Vec<String> = chosen.iter().map(|c| signature(c)).collect();
                sigs.sort();
                out.insert(
                    (vessel.vessel_id, key.clone()),
                    (
                        vessel.vessel_id,
                        key,
                        sigs,
                        reference_score(&chosen),
                        chosen.len(),
                    ),
                );
                return;
            }
            placed.push(None);
            rec(slot + 1, vessel, cands, used, placed, out);
            placed.pop();
            for (i, c) in cands.iter().enumerate() {
                if used.contains(&i) || c.deep != (slot >= 3) || !colour_ok(vessel.colour(slot), c)
                {
                    continue;
                }
                used.push(i);
                placed.push(Some(i));
                rec(slot + 1, vessel, cands, used, placed, out);
                placed.pop();
                used.pop();
            }
        }
        let mut out = HashMap::new();
        for v in vessels {
            rec(0, v, cands, &mut Vec::new(), &mut Vec::new(), &mut out);
        }
        out.into_values().collect()
    }

    /// Every score sequence a greedy selection can produce (ties broken any
    /// way) under the diversity rule.
    fn greedy_sequences(
        all: &[Cand],
        picked: &mut Vec<usize>,
        limit: usize,
        max_shared: usize,
        seqs: &mut HashSet<Vec<(i64, usize)>>,
    ) {
        let ok = |i: usize| {
            let c = &all[i];
            picked.iter().all(|&p| {
                let q = &all[p];
                c.1 != q.1 && (c.0 != q.0 || shared(&c.2, &q.2) <= max_shared)
            })
        };
        let mut best: Option<(f64, usize)> = None;
        let mut ties = Vec::new();
        if picked.len() < limit {
            for i in (0..all.len()).filter(|&i| ok(i)) {
                let k = (all[i].3, all[i].4);
                match best {
                    Some(b) if (k.0 - b.0).abs() < 1e-9 && k.1 == b.1 => ties.push(i),
                    Some(b) if k.0 < b.0 - 1e-9 || ((k.0 - b.0).abs() < 1e-9 && k.1 < b.1) => {}
                    _ => {
                        best = Some(k);
                        ties = vec![i];
                    }
                }
            }
        }
        if ties.is_empty() {
            seqs.insert(
                picked
                    .iter()
                    .map(|&p| ((all[p].3 * 1e6).round() as i64, all[p].4))
                    .collect(),
            );
            return;
        }
        // Ties with the same (vessel-independent) effect are many; distinct
        // sigs/vessel combinations are enough.
        let mut seen = HashSet::new();
        for i in ties {
            if !seen.insert((all[i].0, all[i].2.clone())) {
                continue;
            }
            picked.push(i);
            greedy_sequences(all, picked, limit, max_shared, seqs);
            picked.pop();
        }
    }

    #[test]
    fn diverse_selection_matches_greedy_brute_force() {
        let mut rng = Rng(0x1234_5678_9ABC_DEF1);
        let mut multi = 0;
        for case in 0..150 {
            let (cands, vessels) = random_inventory(&mut rng);
            let all = all_builds(&cands, &vessels);
            for max_shared in [0, 1, 2, 4, 6] {
                let got = best_builds_diverse(&cands, &vessels, TOP_N, max_shared);
                let mut seqs = HashSet::new();
                greedy_sequences(&all, &mut Vec::new(), TOP_N, max_shared, &mut seqs);
                let seq: Vec<(i64, usize)> = got
                    .iter()
                    .map(|b| ((b.score * 1e6).round() as i64, b.filled()))
                    .collect();
                assert!(
                    seqs.contains(&seq),
                    "case {case} m {max_shared}: {seq:?} not in {seqs:?}"
                );
                // Build 1 is the exact optimum.
                let top = best_builds(&cands, &vessels, 1);
                assert_eq!(top.first().map(|b| b.score), got.first().map(|b| b.score));
                // The constraint holds on every returned pair.
                for (j, b) in got.iter().enumerate() {
                    check_build(b, &cands, &vessels);
                    let sb = build_sigs(b, &cands);
                    for a in &got[..j] {
                        assert_ne!(build_key(a, &cands), build_key(b, &cands));
                        assert!(
                            a.vessel_id != b.vessel_id
                                || shared(&build_sigs(a, &cands), &sb) <= max_shared,
                            "case {case} m {max_shared}: overlap"
                        );
                    }
                }
                multi += usize::from(got.len() > 1);
            }
        }
        assert!(multi > 200, "generator rarely gave several builds");
    }

    #[test]
    fn diversity_limit_replaces_one_relic_swaps() {
        // Four normal relics fit, best three share most relics without a limit.
        let v = VesselSlots {
            vessel_id: 1,
            normal: [4, 4, 4],
            deep: [4, 4, 4],
        };
        let cands = [
            relic(1, 0, false, &[1]),
            relic(2, 0, false, &[1]),
            relic(3, 0, false, &[1, 3]),
            relic(4, 0, false, &[2]),
            relic(5, 0, false, &[3]),
        ];
        let plain = best_builds_diverse(&cands, &[v], TOP_N, 6);
        let diverse = best_builds_diverse(&cands, &[v], TOP_N, 1);
        assert_eq!(plain[0].score, diverse[0].score);
        for (j, b) in diverse.iter().enumerate() {
            for a in &diverse[..j] {
                assert!(shared(&build_sigs(a, &cands), &build_sigs(b, &cands)) <= 1);
            }
        }
        let first = build_sigs(&plain[1], &cands);
        assert!(shared(&build_sigs(&plain[0], &cands), &first) >= 2);
    }

    fn relic(handle: u32, colour: u8, deep: bool, effects: &[u32]) -> Candidate {
        Candidate {
            ga_handle: handle,
            relic_type: 1,
            colour,
            deep,
            effects: effects.iter().map(|&e| pool_effect(e)).collect(),
        }
    }

    const VESSEL: VesselSlots = VesselSlots {
        vessel_id: 1,
        normal: [0, 1, 4],
        deep: [0, 0, 4],
    };

    #[test]
    fn score_relics_equals_the_build_score_and_ignores_arrangement() {
        let cands = vec![
            relic(1, 0, false, &[1, 5]),
            relic(2, 0, false, &[6, 2]),
            relic(3, 0, true, &[7, 3]),
            relic(4, 0, true, &[7, 4]),
        ];
        let vessel = VesselSlots {
            vessel_id: 1,
            normal: [4; 3],
            deep: [4; 3],
        };
        let build = &best_builds(&cands, &[vessel], 1)[0];
        let all: Vec<&Candidate> = cands.iter().collect();
        assert_eq!(score_relics(&all), build.score);
        let rev: Vec<&Candidate> = cands.iter().rev().collect();
        assert_eq!(score_relics(&rev), build.score);
        // Exclusive 5/6 count once (4), Single 7 once (2), plus 3 + 2 + 1.
        assert_eq!(build.score, 3.0 + 4.0 + 2.0 + 1.0 + 2.0);
        assert_eq!(score_relics(&[]), 0.0);
    }

    #[test]
    fn no_vessel_or_no_candidates_gives_nothing() {
        assert!(best_builds(&[relic(1, 0, false, &[1])], &[], TOP_N).is_empty());
        assert!(best_builds(&[], &[VESSEL], TOP_N).is_empty());
        assert!(best_builds(&[relic(1, 0, false, &[1])], &[VESSEL], 0).is_empty());
        // Only a deep relic of a colour no deep slot takes.
        assert!(
            best_builds(
                &[relic(1, 2, true, &[1])],
                &[VesselSlots {
                    deep: [0, 1, 3],
                    ..VESSEL
                }],
                TOP_N
            )
            .is_empty()
        );
    }

    #[test]
    fn partial_builds_use_what_exists() {
        let cands = [relic(1, 0, false, &[1]), relic(2, 3, true, &[2])];
        let builds = best_builds(&cands, &[VESSEL], TOP_N);
        // Best: both relics (deep one in the colour 4 slot), then each alone.
        assert_eq!(builds.len(), 3);
        assert_eq!(builds[0].filled(), 2);
        assert_eq!(builds[0].score, 5.0);
        assert_eq!(
            builds[0].handles(),
            [Some(1), None, None, None, None, Some(2)]
        );
        assert_eq!(builds[1].score, 3.0);
        assert_eq!(builds[2].score, 2.0);
    }

    #[test]
    fn exclusive_effects_count_once_and_negatives_always() {
        // 5 and 6 share an exclusivity group; 11 is a curse in a Single group.
        let cands = [
            relic(1, 0, false, &[5]),
            relic(2, 1, false, &[6]),
            relic(3, 0, true, &[1, 11]),
            relic(4, 0, true, &[2, 11]),
        ];
        let builds = best_builds(&cands, &[VESSEL], 1);
        let b = &builds[0];
        // Relic 2 adds nothing (same group) and relic 3 nets 0 (+3 -3), but both fill
        // a slot, which breaks the tie in favour of the fuller build.
        assert_eq!(b.score, 4.0);
        assert_eq!(b.filled(), 3);
        assert_eq!(b.handles(), [Some(1), Some(2), None, Some(3), None, None]);
        // Duplicates make the group visible in the contributions.
        let cands = [relic(1, 0, false, &[5]), relic(2, 1, false, &[6])];
        let b = &best_builds(&cands, &[VESSEL], 1)[0];
        assert_eq!(b.score, 4.0);
        assert_eq!(b.filled(), 2);
        let counted: Vec<f64> = b
            .slots
            .iter()
            .flatten()
            .map(|p| p.effects[0].counted)
            .collect();
        assert_eq!(counted, [4.0, 0.0]);
    }

    #[test]
    fn single_effects_count_once_but_other_effects_still_add() {
        // 7 does not stack with itself: copy two adds nothing. 8 is another
        // effect, 1 is ungrouped (copies add), 2 comes along on the same relics.
        let cands = [
            relic(1, 0, false, &[7]),
            relic(2, 1, false, &[7, 1]),
            relic(3, 0, true, &[8, 1]),
        ];
        let b = &best_builds(&cands, &[VESSEL], 1)[0];
        // 2 (once) + 3 + 3 (ungrouped 1 twice) + 5.
        assert_eq!(b.score, 13.0);
        assert_eq!(b.filled(), 3);
        let counted: Vec<f64> = b
            .slots
            .iter()
            .flatten()
            .flat_map(|p| p.effects.iter().map(|e| e.counted))
            .collect();
        assert_eq!(counted.iter().filter(|c| **c == 0.0).count(), 1);
    }

    #[test]
    fn duplicates_are_one_build_and_all_copies_usable() {
        let cands = [
            relic(7, 0, false, &[1]),
            relic(3, 0, false, &[1]),
            relic(5, 1, false, &[1]),
        ];
        let b = best_builds(&cands, &[VESSEL], TOP_N);
        // Best uses all three copies (colour 0 twice: slots 0 and 4, colour 1 once).
        assert_eq!(b[0].score, 9.0);
        let mut h: Vec<u32> = b[0].handles().into_iter().flatten().collect();
        h.sort();
        assert_eq!(h, [3, 5, 7]);
        // Lowest handle first among interchangeable copies.
        assert_eq!(b[0].handles()[0], Some(3));
    }

    #[test]
    fn curse_default_and_groups() {
        assert_eq!(effect_score(0.0, 1.0, true), DEFAULT_CURSE_WEIGHT);
        assert_eq!(effect_score(0.0, 2.0, true), -2.0);
        assert_eq!(effect_score(0.0, 1.0, false), 0.0);
        assert_eq!(effect_score(-3.0, 1.0, true), -3.0);
        let mut e = EffectParam {
            id: 1,
            passive_sp_effect_ids: [0; 3],
            compatibility_id: 100,
            exclusivity_id: -1,
            attach_text_id: 1,
            is_strongest_effect: false,
            is_lower_value_stronger: false,
            is_debuff: false,
            displayed_modifier_value: 0,
            permanent_sp_effect_id: 0,
            allow_heroes: [true; 10],
        };
        assert_eq!(StackGroup::of(&e, &StackTable::default()), None);
        // Sharing a compatibility id, or being flagged strongest, is not a rule.
        e.is_strongest_effect = true;
        assert_eq!(StackGroup::of(&e, &StackTable::default()), None);
        // Character-exclusive (one hero) and permanent counters count once.
        e.allow_heroes = [false; 10];
        e.allow_heroes[3] = true;
        assert_eq!(
            StackGroup::of(&e, &StackTable::default()),
            Some(StackGroup::Single(1))
        );
        e.allow_heroes = [true; 10];
        e.permanent_sp_effect_id = 7_000_001;
        assert_eq!(
            StackGroup::of(&e, &StackTable::default()),
            Some(StackGroup::Single(1))
        );
        e.allow_heroes[0] = false;
        e.permanent_sp_effect_id = -1;
        assert_eq!(StackGroup::of(&e, &StackTable::default()), None);
        // An exclusivity id wins over everything else.
        e.allow_heroes = [false; 10];
        e.allow_heroes[3] = true;
        e.exclusivity_id = 7;
        assert_eq!(
            StackGroup::of(&e, &StackTable::default()),
            Some(StackGroup::Exclusive(7))
        );
    }

    fn effect_row(id: i32) -> EffectParam {
        EffectParam {
            id,
            passive_sp_effect_ids: [0; 3],
            compatibility_id: 100,
            exclusivity_id: -1,
            attach_text_id: 1,
            is_strongest_effect: false,
            is_lower_value_stronger: false,
            is_debuff: false,
            displayed_modifier_value: 0,
            permanent_sp_effect_id: 0,
            allow_heroes: [true; 10],
        }
    }

    fn table(text: &str) -> StackTable {
        StackTable::load(&format!("version = 1\n[effects]\n{text}"), None).unwrap()
    }

    #[test]
    fn the_table_is_consulted_before_the_heuristic() {
        let once = table("1 = { mode = \"once\", source = \"t\" }\n");
        let add = table("1 = { mode = \"add\", source = \"t\" }\n");
        let multiply = table("1 = { mode = \"multiply\", source = \"t\" }\n");
        let none = StackTable::default();
        let rate = Rate {
            field: "physicsAttackRate",
            factor: 1.06,
        };
        // No entry: the heuristic. Ungrouped effects add.
        let mut e = effect_row(1);
        assert_eq!(StackGroup::of(&e, &none), None);
        // `once` groups an effect the heuristic leaves alone.
        assert_eq!(StackGroup::of(&e, &once), Some(StackGroup::Single(1)));
        // `add` beats exclusivity and single-hero / permanent-counter grouping.
        e.exclusivity_id = 7;
        assert_eq!(StackGroup::of(&e, &none), Some(StackGroup::Exclusive(7)));
        assert_eq!(StackGroup::of(&e, &add), None);
        e.exclusivity_id = -1;
        e.permanent_sp_effect_id = 5;
        assert_eq!(StackGroup::of(&e, &none), Some(StackGroup::Single(1)));
        assert_eq!(StackGroup::of(&e, &add), None);
        // `multiply` needs a usable rate; without one it adds up.
        let e = effect_row(1);
        assert_eq!(
            StackGroup::resolve(&e, &multiply, Some(rate)),
            Some(StackGroup::Multiply("physicsAttackRate", true))
        );
        let cut = Rate {
            field: "magicDamageCutRate",
            factor: 0.9,
        };
        assert_eq!(
            StackGroup::resolve(&e, &multiply, Some(cut)),
            Some(StackGroup::Multiply("magicDamageCutRate", false))
        );
        assert_eq!(StackGroup::resolve(&e, &multiply, None), None);
        let neutral = Rate {
            field: "physicsAttackRate",
            factor: 1.0,
        };
        assert_eq!(StackGroup::resolve(&e, &multiply, Some(neutral)), None);
        // A rate without a `multiply` entry changes nothing.
        assert_eq!(StackGroup::resolve(&e, &none, Some(rate)), None);
        assert_eq!(
            StackGroup::resolve(&e, &once, Some(rate)),
            Some(StackGroup::Single(1))
        );
    }

    fn mult_effect(id: u32, score: f64, rate: f64) -> ScoredEffect {
        ScoredEffect {
            effect_id: id,
            curse: false,
            score,
            group: Some(StackGroup::Multiply(
                if rate > 1.0 {
                    "physicsAttackRate"
                } else {
                    "magicDamageCutRate"
                },
                rate > 1.0,
            )),
            rate,
            inert: false,
        }
    }

    fn relic_with(handle: u32, effects: Vec<ScoredEffect>) -> Candidate {
        Candidate {
            ga_handle: handle,
            relic_type: 1,
            colour: 0,
            deep: false,
            effects,
        }
    }

    const ANY: VesselSlots = VesselSlots {
        vessel_id: 1,
        normal: [4, 4, 4],
        deep: [4, 4, 4],
    };

    fn best_score(cands: &[Candidate]) -> f64 {
        best_builds(cands, &[ANY], 1)[0].score
    }

    #[test]
    fn copies_of_a_multiplicative_effect_multiply() {
        // Score equals the fractional increase (value = f, weight = 1): the
        // score of n copies is 1.06^n - 1, one copy is unchanged, additive
        // would give 0.18 for three.
        let copy = |h| relic_with(h, vec![mult_effect(7001402, 0.06, 1.06)]);
        let one = best_score(&[copy(1)]);
        assert_eq!(one, 0.06);
        let two = best_score(&[copy(1), copy(2)]);
        assert!((two - (1.06f64.powi(2) - 1.0)).abs() < 1e-12, "{two}");
        let three = best_score(&[copy(1), copy(2), copy(3)]);
        assert!((three - (1.06f64.powi(3) - 1.0)).abs() < 1e-12, "{three}");
        assert!(three > 3.0 * 0.06);
        // The in-game numbers: 56 x 1.06^n rounds to 59 / 63 / 67.
        let attack = |n: i32| (56.0 * 1.06f64.powi(n)).round() as i32;
        assert_eq!([attack(1), attack(2), attack(3)], [59, 63, 67]);
        // Any other scale keeps the shape: score s per copy of rate f gives
        // s / f x (prod r - 1), one copy still scores s.
        let s = |h| relic_with(h, vec![mult_effect(7001402, 1.0, 1.06)]);
        assert_eq!(best_score(&[s(1)]), 1.0);
        let t = best_score(&[s(1), s(2), s(3)]);
        assert!((t - (1.06f64.powi(3) - 1.0) / 0.06).abs() < 1e-12, "{t}");
    }

    #[test]
    fn counted_scores_follow_the_application_order() {
        let cands = [
            relic_with(1, vec![mult_effect(1, 3.0, 1.1)]),
            relic_with(2, vec![mult_effect(2, 2.0, 1.05)]),
        ];
        let b = &best_builds(&cands, &[ANY], 1)[0];
        // u = 30 and 40: the second effect goes first.
        let counted: HashMap<u32, f64> = b
            .slots
            .iter()
            .flatten()
            .flat_map(|p| p.effects.iter().map(|e| (e.effect_id, e.counted)))
            .collect();
        assert_eq!(counted[&2], 2.0);
        assert!((counted[&1] - 3.0 * 1.05).abs() < 1e-12);
        assert!((b.score - 5.15).abs() < 1e-12);
        assert!(b.slots.iter().flatten().all(|p| {
            p.effects
                .iter()
                .all(|e| e.stack == Some(StackMode::Multiply))
        }));
    }

    #[test]
    fn damage_cuts_multiply_the_remaining_damage() {
        // Two 10 % cuts leave 0.9^2 of the damage: 1 - 0.81 in total.
        let cut = |h| relic_with(h, vec![mult_effect(7002600, 0.1, 0.9)]);
        let two = best_score(&[cut(1), cut(2)]);
        assert!((two - 0.19).abs() < 1e-12, "{two}");
        assert!(two < 0.2);
    }

    #[test]
    fn multiplicative_effects_of_other_families_and_curses_stay_apart() {
        let cands = [
            relic_with(1, vec![mult_effect(1, 3.0, 1.1)]),
            relic_with(2, vec![mult_effect(2, 2.0, 0.9)]),
            // A negative weight is additive and outside the product.
            relic_with(3, vec![mult_effect(3, -1.0, 1.1)]),
        ];
        assert_eq!(best_score(&cands), 5.0);
    }

    #[test]
    fn other_modes_are_not_multiplied() {
        let single = |h| relic_with(h, vec![pool_effect(7)]);
        let add = |h| relic_with(h, vec![pool_effect(1)]);
        assert_eq!(best_score(&[single(1), single(2)]), 2.0);
        assert_eq!(best_score(&[add(1), add(2), add(3)]), 9.0);
    }

    /// Placed relic handles, slot by slot.
    fn handles(b: &Build) -> [Option<u32>; RELIC_SLOTS] {
        b.handles()
    }

    #[test]
    fn the_best_exclusive_effect_goes_left_of_its_rivals() {
        // Relic 1 has the higher independent score, so the search places it
        // first, but relic 2 holds the group's best effect: it must lead.
        let one = Candidate {
            effects: vec![pool_effect(1), pool_effect(1), pool_effect(6)],
            ..relic_with(1, vec![])
        };
        let two = relic_with(2, vec![pool_effect(5)]);
        let b = &best_builds(&[one, two], &[ANY], 1)[0];
        assert_eq!(handles(b)[..2], [Some(2), Some(1)]);
        // 3 + 3 + the group's 4 (relic 2); the lesser effect counts 0.
        assert_eq!(b.score, 10.0);
        let first = b.slots[0].as_ref().unwrap();
        assert_eq!(first.effects[0].counted, 4.0);
        // The other half is independent: a deep pair is ordered too.
        let deep = |h, e: &[u32]| Candidate {
            deep: true,
            effects: e.iter().map(|&i| pool_effect(i)).collect(),
            ..relic_with(h, vec![])
        };
        let b = &best_builds(&[deep(1, &[1, 1, 6]), deep(2, &[5])], &[ANY], 1)[0];
        assert_eq!(handles(b)[3..5], [Some(2), Some(1)]);
    }

    #[test]
    fn left_most_ordering_never_breaks_slot_colours() {
        let x = |colour, h, e: &[u32]| Candidate {
            colour,
            effects: e.iter().map(|&i| pool_effect(i)).collect(),
            ..relic_with(h, vec![])
        };
        // Slots of colours 1, 2, 4: the colour 1 relic cannot take slot 1.
        let vessel = VesselSlots {
            vessel_id: 1,
            normal: [1, 2, 4],
            deep: [4, 4, 4],
        };
        let cands = [x(1, 1, &[1, 1, 6]), x(2, 2, &[5])];
        let b = &best_builds(&cands, &[vessel], 1)[0];
        assert_eq!(handles(b)[..2], [Some(1), Some(2)]);
        assert_eq!(b.score, 10.0);
        // A wildcard slot lets the best relic move left: slots 4, 2, 4 with a
        // colour 2 relic holding the best effect and a colour 1 relic that may
        // only stand in the wildcard slots.
        let vessel = VesselSlots {
            vessel_id: 1,
            normal: [2, 4, 4],
            deep: [4, 4, 4],
        };
        let cands = [x(1, 1, &[1, 1, 6]), x(2, 2, &[5])];
        let b = &best_builds(&cands, &[vessel], 1)[0];
        assert_eq!(handles(b)[..2], [Some(2), Some(1)]);
    }

    #[test]
    fn left_most_ordering_keeps_the_set_and_the_score() {
        let mut rng = Rng(0xC0FF_EE12_3456_789B);
        let mut reordered = 0;
        for _ in 0..200 {
            let (cands, vessels) = random_inventory(&mut rng);
            let got = best_builds(&cands, &vessels, TOP_N);
            for b in &got {
                check_build(b, &cands, &vessels);
                // Left-most rule, wherever the colours let a swap happen: no
                // lesser holder of a group stands left of a best holder in the
                // same half when swapping the two keeps both colours valid.
                let vessel = vessels.iter().find(|v| v.vessel_id == b.vessel_id).unwrap();
                for half in [0usize, 3] {
                    for l in half..half + 3 {
                        for r in l + 1..half + 3 {
                            let (Some(pl), Some(pr)) = (&b.slots[l], &b.slots[r]) else {
                                continue;
                            };
                            let cl = cands.iter().find(|c| c.ga_handle == pl.ga_handle).unwrap();
                            let cr = cands.iter().find(|c| c.ga_handle == pr.ga_handle).unwrap();
                            let group = |c: &Candidate, g: i32| {
                                c.effects
                                    .iter()
                                    .filter(|e| {
                                        e.score > 0.0 && e.group == Some(StackGroup::Exclusive(g))
                                    })
                                    .map(|e| e.score)
                                    .fold(f64::NAN, f64::max)
                            };
                            // Only two groups exist in the pool with positive scores: 1.
                            let (gl, gr) = (group(cl, 1), group(cr, 1));
                            let swappable =
                                colour_ok(vessel.colour(l), cr) && colour_ok(vessel.colour(r), cl);
                            if swappable && gl < gr {
                                panic!("left relic holds the lesser effect: {gl} < {gr}");
                            }
                            reordered += 1;
                        }
                    }
                }
            }
        }
        assert!(reordered > 100);
    }

    // ----- pinned relics -----

    fn handles_of(b: &Build) -> HashSet<u32> {
        b.slots.iter().flatten().map(|p| p.ga_handle).collect()
    }

    /// Brute force over every slot assignment keeping only builds that hold
    /// all `pins`; a pinned relic is distinct from an identical unpinned twin.
    fn brute_pinned(
        cands: &[Candidate],
        vessels: &[VesselSlots],
        pins: &HashSet<u32>,
        limit: usize,
    ) -> Vec<(f64, usize)> {
        fn rec(
            slot: usize,
            vessel: &VesselSlots,
            cands: &[Candidate],
            pins: &HashSet<u32>,
            used: &mut Vec<usize>,
            placed: &mut Vec<Option<usize>>,
            best: &mut HashMap<String, (f64, usize)>,
        ) {
            if slot == 6 {
                let chosen: Vec<&Candidate> = placed.iter().flatten().map(|&i| &cands[i]).collect();
                if !pins
                    .iter()
                    .all(|h| chosen.iter().any(|c| c.ga_handle == *h))
                {
                    return;
                }
                let sig = |range: std::ops::Range<usize>| {
                    let mut v: Vec<String> = range
                        .filter_map(|i| placed[i])
                        .map(|i| {
                            let c = &cands[i];
                            if pins.contains(&c.ga_handle) {
                                format!("{}!{}", signature(c), c.ga_handle)
                            } else {
                                signature(c)
                            }
                        })
                        .collect();
                    v.sort();
                    v.join("|")
                };
                let key = format!("{}#{}", sig(0..3), sig(3..6));
                best.insert(key, (reference_score(&chosen), chosen.len()));
                return;
            }
            placed.push(None);
            rec(slot + 1, vessel, cands, pins, used, placed, best);
            placed.pop();
            for (i, c) in cands.iter().enumerate() {
                if used.contains(&i) || c.deep != (slot >= 3) || !colour_ok(vessel.colour(slot), c)
                {
                    continue;
                }
                used.push(i);
                placed.push(Some(i));
                rec(slot + 1, vessel, cands, pins, used, placed, best);
                placed.pop();
                used.pop();
            }
        }
        let mut best = HashMap::new();
        for v in vessels {
            rec(
                0,
                v,
                cands,
                pins,
                &mut Vec::new(),
                &mut Vec::new(),
                &mut best,
            );
        }
        let mut all: Vec<(f64, usize)> = best.into_values().collect();
        // `reference_score` sums HashMap values, so equal scores can differ by an
        // ulp from run to run: rank by the score rounded like the optimiser's
        // tolerance, then by relics placed.
        let tick = |x: f64| (x * 1e6).round() as i64;
        all.sort_by(|a, b| tick(b.0).cmp(&tick(a.0)).then(b.1.cmp(&a.1)));
        all.truncate(limit);
        all
    }

    #[test]
    fn pinned_search_matches_brute_force_and_keeps_every_pin() {
        let mut rng = Rng(0x005E_ED0F_9117);
        let (mut checked, mut conflicts) = (0, 0);
        for case in 0..400 {
            let (cands, vessels) = random_inventory(&mut rng);
            let npins = 1 + rng.below(3) as usize;
            let mut pins = HashSet::new();
            for _ in 0..npins {
                pins.insert(cands[rng.below(cands.len() as u64) as usize].ga_handle);
            }
            let want = brute_pinned(&cands, &vessels, &pins, TOP_N);
            match best_builds_pinned(&cands, &vessels, TOP_N, RELIC_SLOTS, &pins) {
                Err(why) => {
                    assert!(want.is_empty(), "case {case}: conflict but builds exist");
                    assert!(!why.is_empty());
                    conflicts += 1;
                }
                Ok(got) => {
                    let got_scores: Vec<(f64, usize)> =
                        got.iter().map(|b| (b.score, b.filled())).collect();
                    assert_eq!(got_scores.len(), want.len(), "case {case}");
                    for (g, w) in got_scores.iter().zip(&want) {
                        assert!(
                            (g.0 - w.0).abs() < 1e-9 && g.1 == w.1,
                            "case {case}: {g:?} {w:?}"
                        );
                    }
                    for b in &got {
                        check_build(b, &cands, &vessels);
                        assert!(pins.is_subset(&handles_of(b)), "case {case}: pin missing");
                    }
                    checked += usize::from(!got.is_empty());
                }
            }
        }
        assert!(checked > 100 && conflicts > 5, "{checked} {conflicts}");
    }

    #[test]
    fn pinned_diverse_search_keeps_pins_and_the_overlap_rule_on_the_rest() {
        let mut rng = Rng(0xA11_CE5);
        let mut multi = 0;
        for case in 0..150 {
            let (cands, vessels) = random_inventory(&mut rng);
            let pins = HashSet::from([cands[rng.below(cands.len() as u64) as usize].ga_handle]);
            for max_shared in [0, 1, 2, 4] {
                let Ok(got) = best_builds_pinned(&cands, &vessels, TOP_N, max_shared, &pins) else {
                    continue;
                };
                for (j, b) in got.iter().enumerate() {
                    assert!(pins.is_subset(&handles_of(b)));
                    let free = |b: &Build| -> Vec<String> {
                        b.slots
                            .iter()
                            .flatten()
                            .filter(|p| !pins.contains(&p.ga_handle))
                            .map(|p| {
                                signature(
                                    cands.iter().find(|c| c.ga_handle == p.ga_handle).unwrap(),
                                )
                            })
                            .collect()
                    };
                    for a in &got[..j] {
                        assert!(
                            a.vessel_id != b.vessel_id || shared(&free(a), &free(b)) <= max_shared,
                            "case {case} m {max_shared}: free relics overlap"
                        );
                    }
                }
                multi += usize::from(got.len() > 1);
            }
        }
        assert!(multi > 100, "{multi}");
    }

    #[test]
    fn diversity_ignores_pinned_relics() {
        // Four pinned relics (3 normal, 1 deep) in a vessel that takes any
        // colour, six free deep relics for the two remaining deep slots.
        let v = VesselSlots {
            vessel_id: 1,
            normal: [4, 4, 4],
            deep: [4, 4, 4],
        };
        let mut cands = vec![
            relic(1, 0, false, &[1]),
            relic(2, 0, false, &[2]),
            relic(3, 0, false, &[3]),
            relic(4, 0, true, &[1]),
        ];
        for h in 0..6u32 {
            cands.push(relic(10 + h, 0, true, &[2, 1 + h % 3]));
        }
        let pins: HashSet<u32> = (1..=4).collect();
        // With max_shared 1, counting the 4 pins as shared would forbid every
        // build after the first.
        let got = best_builds_pinned(&cands, &[v], TOP_N, 1, &pins).unwrap();
        assert_eq!(got.len(), TOP_N);
        for (j, b) in got.iter().enumerate() {
            assert!(pins.is_subset(&handles_of(b)));
            for a in &got[..j] {
                let free = |x: &Build| -> HashSet<u32> {
                    handles_of(x).difference(&pins).copied().collect()
                };
                assert!(free(a).intersection(&free(b)).count() <= 1);
            }
        }
        // The same pins ranked as plain relics could not give five builds.
        let plain = best_builds_diverse(&cands, &[v], TOP_N, 1);
        assert!(plain.iter().all(|b| !pins.is_subset(&handles_of(b))) || plain.len() < TOP_N);
    }

    /// The candidate pool the optimiser sees once `excluded` handles are
    /// removed (what `Optimiser::with_excluded` does in `candidates_of`).
    fn pool_without(cands: &[Candidate], excluded: &HashSet<u32>) -> Vec<Candidate> {
        cands
            .iter()
            .filter(|c| !excluded.contains(&c.ga_handle))
            .cloned()
            .collect()
    }

    #[test]
    fn exclusions_and_pins_match_brute_force_and_no_excluded_relic_appears() {
        let mut rng = Rng(0x00E5_C1ED_0042);
        let (mut checked, mut partial) = (0, 0);
        for case in 0..400 {
            let (all, vessels) = random_inventory(&mut rng);
            let mut excluded = HashSet::new();
            for _ in 0..rng.below(6) {
                excluded.insert(all[rng.below(all.len() as u64) as usize].ga_handle);
            }
            let cands = pool_without(&all, &excluded);
            if cands.is_empty() {
                continue;
            }
            let mut pins = HashSet::new();
            for _ in 0..rng.below(3) {
                pins.insert(cands[rng.below(cands.len() as u64) as usize].ga_handle);
            }
            // The empty build is never proposed.
            let mut want = brute_pinned(&cands, &vessels, &pins, TOP_N + 1);
            want.retain(|w| w.1 > 0);
            want.truncate(TOP_N);
            match best_builds_pinned(&cands, &vessels, TOP_N, RELIC_SLOTS, &pins) {
                Err(_) => assert!(want.is_empty(), "case {case}: conflict but builds exist"),
                Ok(got) => {
                    assert_eq!(got.len(), want.len(), "case {case}");
                    for (g, w) in got.iter().zip(&want) {
                        assert!(
                            (g.score - w.0).abs() < 1e-9 && g.filled() == w.1,
                            "case {case}: {} {w:?}",
                            g.score
                        );
                    }
                    for b in &got {
                        check_build(b, &cands, &vessels);
                        assert!(handles_of(b).is_disjoint(&excluded), "case {case}");
                        assert!(pins.is_subset(&handles_of(b)));
                        partial += usize::from(b.filled() < RELIC_SLOTS);
                    }
                    checked += usize::from(!got.is_empty());
                }
            }
        }
        assert!(checked > 100, "only {checked} cases had builds");
        assert!(partial > 0, "no case exercised an exhausted pool");
    }

    #[test]
    fn without_pins_the_output_is_unchanged() {
        let mut rng = Rng(0xB17_1DE);
        for _ in 0..200 {
            let (cands, vessels) = random_inventory(&mut rng);
            for max_shared in [0, 2, 4, 6] {
                let a = best_builds_diverse(&cands, &vessels, TOP_N, max_shared);
                let b = best_builds_pinned(&cands, &vessels, TOP_N, max_shared, &HashSet::new())
                    .unwrap();
                assert_eq!(a.len(), b.len());
                for (x, y) in a.iter().zip(&b) {
                    assert_eq!(x.vessel_id, y.vessel_id);
                    assert_eq!(x.score.to_bits(), y.score.to_bits());
                    assert_eq!(x.handles(), y.handles());
                }
            }
        }
    }

    #[test]
    fn pin_conflicts_name_their_reason() {
        let reasons = |cands: &[Candidate], vessels: &[VesselSlots], pins: &[u32]| {
            best_builds_pinned(cands, vessels, TOP_N, 4, &pins.iter().copied().collect())
                .unwrap_err()
        };
        let vessel = |id, normal, deep| VesselSlots {
            vessel_id: id,
            normal,
            deep,
        };
        // Two deep colour-1 relics, one deep slot that takes colour 1.
        let cands = [
            relic(1, 1, true, &[1]),
            relic(2, 1, true, &[2]),
            relic(3, 0, true, &[3]),
        ];
        let why = reasons(&cands, &[vessel(7, [4, 4, 4], [1, 0, 0])], &[1, 2]);
        assert_eq!(why.len(), 1);
        assert_eq!(
            (why[0].code, why[0].vessel_ids.clone()),
            ("colour", vec![7])
        );
        assert_eq!(
            why[0].message,
            "2 locked deep Blue relics but the vessel has 1 deep slot that takes Blue"
        );
        // Four deep pins: a vessel has three deep slots.
        let many: Vec<Candidate> = (1..=4).map(|h| relic(h, 0, true, &[1])).collect();
        let why = reasons(&many, &[vessel(7, [4, 4, 4], [4, 4, 4])], &[1, 2, 3, 4]);
        assert_eq!(why[0].code, "too_many_deep");
        assert_eq!(
            why[0].message,
            "4 locked deep relics but the vessel has 3 deep slots"
        );
        // Each colour fits on its own, not together.
        let mix = [
            relic(1, 1, false, &[1]),
            relic(2, 1, false, &[1]),
            relic(3, 2, false, &[1]),
        ];
        let why = reasons(&mix, &[vessel(7, [0, 4, 4], [4, 4, 4])], &[1, 2, 3]);
        assert_eq!(why[0].code, "colour_mix");
        // A pin that is not a candidate.
        let why = reasons(&mix, &[vessel(7, [4, 4, 4], [4, 4, 4])], &[99]);
        assert_eq!(why[0].code, "pin_unavailable");
        // Only vessels that host every pin compete; identical reasons merge.
        let ok = vessel(9, [4, 4, 4], [4, 4, 4]);
        let bad = [
            vessel(7, [4, 4, 4], [1, 0, 0]),
            vessel(8, [4, 4, 4], [1, 0, 0]),
        ];
        let got = best_builds_pinned(
            &cands,
            &[bad[0], ok, bad[1]],
            TOP_N,
            4,
            &HashSet::from([1, 2]),
        )
        .unwrap();
        assert!(!got.is_empty() && got.iter().all(|b| b.vessel_id == 9));
        let why = reasons(&cands, &bad, &[1, 2]);
        assert_eq!(why.len(), 1);
        assert_eq!(why[0].vessel_ids, vec![7, 8]);
    }

    #[test]
    fn pinned_relic_beats_an_identical_unpinned_twin() {
        let v = VesselSlots {
            vessel_id: 1,
            normal: [4, 4, 4],
            deep: [4, 4, 4],
        };
        let cands = [
            relic(1, 0, false, &[1]),
            relic(2, 0, false, &[1]),
            relic(3, 0, false, &[2]),
        ];
        let got = best_builds_pinned(&cands, &[v], 1, 6, &HashSet::from([2])).unwrap();
        assert!(handles_of(&got[0]).contains(&2));
    }

    /// Pins taken from the first build keep appearing in all five builds, and
    /// a pinned run is not slower than an unpinned one. Prints timings
    /// (`--nocapture`).
    #[test]
    fn real_data_pinned_runs() {
        let Some((reg, profile, _)) = real_inputs() else {
            eprintln!("NR_SAVE / NR_GAME_DIR not set, skipping");
            return;
        };
        let (weights, _) = WeightProfile::builtin(None).unwrap();
        let opt = Optimiser::new(&profile, &reg, &weights);
        for hero in Hero::ALL {
            let t = Instant::now();
            let plain = opt.optimise(hero, Objective::Damage);
            let plain_time = t.elapsed();
            let Some(first) = plain.first() else { continue };
            let all: Vec<u32> = handles_of(first).into_iter().collect();
            for n in [1, 2, 5.min(all.len())] {
                let pins: HashSet<u32> = all.iter().copied().take(n).collect();
                let pinned_opt = Optimiser::new(&profile, &reg, &weights).with_pinned(pins.clone());
                let t = Instant::now();
                let got = pinned_opt.optimise(hero, Objective::Damage);
                let took = t.elapsed();
                assert!(!got.is_empty(), "{hero:?} {n} pins");
                for b in &got {
                    assert!(pins.is_subset(&handles_of(b)), "{hero:?} {n}: pin missing");
                }
                // The first build holds its own relics, so it stays optimal.
                assert!((got[0].score - first.score).abs() < 1e-9);
                eprintln!(
                    "{hero:?}: {n} pins {took:?} ({} builds), plain {plain_time:?}",
                    got.len()
                );
            }
        }
    }

    /// Excluding the unlocked relics of the best build and re-running replaces
    /// them, round after round, and keeps the pins; no exclusion is identical.
    #[test]
    fn real_data_exclusions_replace_the_unlocked_relics() {
        let Some((reg, profile, _)) = real_inputs() else {
            eprintln!("NR_SAVE / NR_GAME_DIR not set, skipping");
            return;
        };
        let (weights, _) = WeightProfile::builtin(None).unwrap();
        let plain = Optimiser::new(&profile, &reg, &weights);
        let empty = Optimiser::new(&profile, &reg, &weights).with_excluded(HashSet::new());
        for hero in Hero::ALL {
            let a = plain.optimise(hero, Objective::Damage);
            let b = empty.optimise(hero, Objective::Damage);
            assert_eq!(a.len(), b.len());
            for (x, y) in a.iter().zip(&b) {
                assert_eq!(x.score.to_bits(), y.score.to_bits());
                assert_eq!(x.handles(), y.handles());
            }
            let Some(first) = a.first() else { continue };
            let shown: Vec<u32> = first.handles().iter().flatten().copied().collect();
            let pins: HashSet<u32> = shown.iter().copied().take(2).collect();
            let mut excluded: HashSet<u32> = HashSet::new();
            let mut current = shown;
            for _ in 0..2 {
                excluded.extend(current.iter().filter(|h| !pins.contains(h)));
                let opt = Optimiser::new(&profile, &reg, &weights)
                    .with_pinned(pins.clone())
                    .with_excluded(excluded.clone())
                    .with_limit(1);
                let got = opt.optimise(hero, Objective::Damage);
                let Some(build) = got.first() else { break };
                current = build.handles().iter().flatten().copied().collect();
                let set: HashSet<u32> = current.iter().copied().collect();
                assert!(pins.is_subset(&set), "{hero:?}: pin lost");
                assert!(set.is_disjoint(&excluded), "{hero:?}: excluded relic back");
            }
        }
    }

    fn real_inputs() -> Option<(Regulation, Profile, PathBuf)> {
        let save = std::env::var_os("NR_SAVE")?;
        let game = std::env::var_os("NR_GAME_DIR")?;
        let reg = Regulation::open(Path::new(&game).join("regulation.bin")).unwrap();
        let container =
            crate::save::container::Container::from_bytes(std::fs::read(&save).unwrap()).unwrap();
        let profile = Profile::parse(container.entry(0).unwrap()).unwrap();
        Some((reg, profile, PathBuf::from(save)))
    }

    #[test]
    fn real_data_all_heroes_and_objectives() {
        let Some((reg, profile, path)) = real_inputs() else {
            eprintln!("NR_SAVE / NR_GAME_DIR not set, skipping");
            return;
        };
        let (weights, _) = WeightProfile::builtin(None).unwrap();
        let opt = Optimiser::new(&profile, &reg, &weights);
        let started = Instant::now();
        let mut results = 0;
        for hero in Hero::ALL {
            let candidates = opt.candidates(hero, Objective::Damage);
            let vessels = opt.vessels(hero);
            assert!(!vessels.is_empty(), "{hero:?} has vessels");
            assert!(vessels.iter().all(|v| {
                reg.vessel(v.vessel_id as i32).is_some_and(|p| {
                    p.hero_type == hero.hero_type() as i8 || !(1..=10).contains(&p.hero_type)
                })
            }));
            for (objective, builds) in opt.optimise_all(hero) {
                let t = Instant::now();
                let again = opt.optimise(hero, objective);
                assert_eq!(builds, again, "deterministic");
                assert!(!builds.is_empty(), "{hero:?} {objective:?} no builds");
                assert!(builds.len() <= TOP_N);
                assert!(builds.windows(2).all(|w| w[0].score >= w[1].score - 1e-9));
                for b in &builds {
                    let vessel = vessels.iter().find(|v| v.vessel_id == b.vessel_id).unwrap();
                    let mut seen = HashSet::new();
                    for (slot, p) in b.slots.iter().enumerate() {
                        let Some(p) = p else { continue };
                        assert!(seen.insert(p.ga_handle));
                        let r = profile.relic(p.ga_handle).unwrap();
                        assert_eq!(r.is_deep, slot >= 3);
                        let colour = reg.relic(r.real_item_id as i32).unwrap().color;
                        assert!(colour_ok(
                            vessel.colour(slot),
                            &Candidate {
                                ga_handle: 0,
                                relic_type: 0,
                                colour,
                                deep: false,
                                effects: vec![]
                            }
                        ));
                        for e in &p.effects {
                            assert_eq!(
                                e.inert,
                                !reg.effect(e.effect_id as i32)
                                    .unwrap()
                                    .allows_hero(hero.hero_type())
                            );
                            assert!(!e.inert || (e.base == 0.0 && e.counted == 0.0));
                        }
                    }
                }
                results += 1;
                eprintln!(
                    "{hero:?} {objective:?}: {} candidates, {} vessels, best {:.2} ({} relics, vessel {}) in {:?}",
                    candidates.len(),
                    vessels.len(),
                    builds[0].score,
                    builds[0].filled(),
                    builds[0].vessel_id,
                    t.elapsed()
                );
            }
        }
        assert_eq!(results, 40);
        let ids: HashSet<u32> = profile
            .relics
            .iter()
            .flat_map(|r| r.effects.iter().chain(&r.curses).flatten().copied())
            .collect();
        let unweighted = ids
            .iter()
            .filter(|&&id| {
                Hero::ALL
                    .iter()
                    .all(|&h| OBJECTIVES.iter().all(|&o| weights.weight(h, o, id) == 0.0))
            })
            .count();
        eprintln!(
            "{unweighted} of {} effect ids on relics have weight 0 everywhere",
            ids.len()
        );
        eprintln!(
            "{}: all heroes x objectives (twice) in {:?}",
            path.display(),
            started.elapsed()
        );
    }

    /// Strict rule: a subset pool without inert effects; relaxing never lowers
    /// the best score and every inert effect scores 0.
    /// The table's ids exist in the regulation, every `multiply` entry has a
    /// rate field, and the new model's top builds are compared with the
    /// previous one (no table, no rates): prints how many scores changed.
    #[test]
    fn real_data_stacking_table_against_previous_model() {
        let Some((reg, profile, _)) = real_inputs() else {
            eprintln!("NR_SAVE / NR_GAME_DIR not set, skipping");
            return;
        };
        let table = StackTable::builtin();
        let values = crate::gamedata::speffect::EffectValues::build(&reg);
        for (id, entry) in table.entries() {
            assert!(
                reg.effect(id as i32).is_some(),
                "table id {id} not in the regulation"
            );
            if entry.mode == StackMode::Multiply {
                let rate = values
                    .rate(id)
                    .unwrap_or_else(|| panic!("{id}: no rate field"));
                assert!(usable_rate(rate.factor), "{id}: {rate:?}");
            }
        }
        let (weights, _) = WeightProfile::builtin(None).unwrap();
        let previous_table = StackTable::default();
        let old = Optimiser::new(&profile, &reg, &weights)
            .with_values(values.as_fn())
            .with_stacking(&previous_table);
        let new = Optimiser::new(&profile, &reg, &weights)
            .with_values(values.as_fn())
            .with_rates(values.rate_fn());
        let (mut total, mut changed) = (0, 0);
        let mut examples = Vec::new();
        for hero in Hero::ALL {
            for objective in OBJECTIVES {
                let before = old.optimise(hero, objective);
                let after = new.optimise(hero, objective);
                for (rank, pair) in before.iter().zip(&after).enumerate() {
                    total += 1;
                    if (pair.0.score - pair.1.score).abs() > 1e-9 {
                        changed += 1;
                        let ids = |b: &Build| {
                            b.slots
                                .iter()
                                .flatten()
                                .flat_map(|p| &p.effects)
                                .filter(|e| table.mode(e.effect_id as i32).is_some())
                                .map(|e| e.effect_id)
                                .collect::<Vec<_>>()
                        };
                        examples.push(format!(
                            "{hero:?} {objective:?} #{}: {:.3} -> {:.3}, table ids in the new build {:?}",
                            rank + 1,
                            pair.0.score,
                            pair.1.score,
                            ids(pair.1)
                        ));
                    }
                }
            }
        }
        eprintln!("stacking table: {changed} of {total} top-build scores changed");
        for line in examples.iter().take(12) {
            eprintln!("  {line}");
        }
    }

    #[test]
    fn real_data_strict_against_inert_allowed() {
        let Some((reg, profile, _)) = real_inputs() else {
            eprintln!("NR_SAVE / NR_GAME_DIR not set, skipping");
            return;
        };
        let (weights, _) = WeightProfile::builtin(None).unwrap();
        let relaxed = Optimiser::new(&profile, &reg, &weights);
        let strict = Optimiser::new(&profile, &reg, &weights).with_allow_inert_effects(false);
        for hero in Hero::ALL {
            let pool = strict.candidates(hero, Objective::Damage);
            let all = relaxed.candidates(hero, Objective::Damage);
            assert!(pool.len() <= all.len());
            assert!(pool.iter().flat_map(|c| &c.effects).all(|e| !e.inert));
            assert!(
                all.iter()
                    .flat_map(|c| &c.effects)
                    .all(|e| !e.inert || (e.score == 0.0 && e.group.is_none()))
            );
            for objective in OBJECTIVES {
                let s = strict.optimise(hero, objective);
                let r = relaxed.optimise(hero, objective);
                assert!(r[0].score >= s[0].score - 1e-9, "{hero:?} {objective:?}");
                assert!(
                    s.iter()
                        .flat_map(|b| b.slots.iter().flatten())
                        .all(|p| p.effects.iter().all(|e| !e.inert))
                );
            }
        }
    }

    /// A mix of one objective at 100 scores bit for bit like that objective
    /// (all heroes), and two different mixes of one hero give their top-5
    /// (ids and scores printed with `--nocapture`).
    #[test]
    fn real_data_mix_scoring() {
        use crate::mix::{CARRIER, Mix};
        let Some((reg, profile, _)) = real_inputs() else {
            eprintln!("NR_SAVE / NR_GAME_DIR not set, skipping");
            return;
        };
        let weights = WeightProfile::builtin(None).unwrap().0;
        for hero in Hero::ALL {
            for objective in OBJECTIVES {
                let direct = Optimiser::new(&profile, &reg, &weights).optimise(hero, objective);
                let mixed = weights.mixed(hero, &Mix::single(objective));
                let via_mix = Optimiser::new(&profile, &reg, &mixed).optimise(hero, CARRIER);
                assert_eq!(direct.len(), via_mix.len(), "{hero:?} {objective:?}");
                for (a, b) in direct.iter().zip(&via_mix) {
                    assert_eq!(
                        a.score.to_bits(),
                        b.score.to_bits(),
                        "{hero:?} {objective:?}"
                    );
                    assert_eq!(a.handles(), b.handles(), "{hero:?} {objective:?}");
                    assert_eq!(a.vessel_id, b.vessel_id);
                }
                // The separate score of the best build equals its own score.
                let own =
                    Optimiser::new(&profile, &reg, &weights).score_builds(hero, objective, &direct);
                for (b, s) in direct.iter().zip(own) {
                    let s = s.expect("candidates of the hero");
                    assert!(
                        (s - b.score).abs() < 1e-6,
                        "{hero:?} {objective:?}: {s} vs {}",
                        b.score
                    );
                }
            }
        }
        let hero = Hero::ALL
            .into_iter()
            .find(|h| profile.hero(h.hero_type()).is_some())
            .unwrap_or(Hero::Wylder);
        for text in [
            "damage:40,survivability:20,support:20,exploration:20",
            "survivability:70,exploration:30",
        ] {
            let mix = Mix::parse(text).unwrap();
            let opt = Optimiser::new(&profile, &reg, &weights);
            let mixed = weights.mixed(hero, &mix);
            let builds = Optimiser::new(&profile, &reg, &mixed).optimise(hero, CARRIER);
            eprintln!("{hero:?} mix {text}:");
            for (i, b) in builds.iter().enumerate() {
                let parts: Vec<String> = mix
                    .active()
                    .iter()
                    .map(|&(o, _)| {
                        let s = opt.score_builds(hero, o, std::slice::from_ref(b))[0].unwrap();
                        format!("{o:?} {s:.2}")
                    })
                    .collect();
                eprintln!(
                    "  #{} vessel {} score {:.2} handles {:?} [{}]",
                    i + 1,
                    b.vessel_id,
                    b.score,
                    b.handles(),
                    parts.join(" | ")
                );
            }
            assert!(builds.len() <= TOP_N);
        }
    }

    /// Three diverse builds per objective for three heroes: relic type names,
    /// shared counts and timings.
    /// Every effect id the profile weighs for Exploration exists in the
    /// regulation, and the Exploration builds differ from the Damage builds
    /// and contain Exploration-category effects. Prints ids, scores and
    /// categories (`--nocapture`).
    #[test]
    fn real_data_exploration_objective() {
        let Some((reg, profile, _)) = real_inputs() else {
            eprintln!("NR_SAVE / NR_GAME_DIR not set, skipping");
            return;
        };
        let known: std::collections::HashSet<u32> = reg
            .effect_table_rows()
            .filter_map(|r| u32::try_from(r.attach_effect_id).ok())
            .collect();
        let (weights, warnings) = WeightProfile::builtin(Some(&known)).unwrap();
        assert!(
            warnings.is_empty(),
            "ids missing from the regulation: {warnings:?}"
        );
        for id in weights.effects_of_category("evergaol") {
            assert!(
                reg.effect(id as i32).is_some(),
                "{id} not in the regulation"
            );
        }
        let opt = Optimiser::new(&profile, &reg, &weights);
        let mut differing = 0;
        for hero in Hero::ALL {
            let explore = opt.optimise(hero, Objective::Exploration);
            let damage = opt.optimise(hero, Objective::Damage);
            assert!(!explore.is_empty(), "{hero:?} no exploration build");
            let best = &explore[0];
            let weighted: Vec<(u32, &str, f64)> = best
                .slots
                .iter()
                .flatten()
                .flat_map(|r| &r.effects)
                .filter(|e| e.counted > 0.0)
                .map(|e| {
                    (
                        e.effect_id,
                        weights.category_of(e.effect_id).unwrap_or("?"),
                        e.counted,
                    )
                })
                .collect();
            eprintln!(
                "{hero:?} exploration {:.2} vs damage {:.2}: {weighted:?}",
                best.score, damage[0].score
            );
            assert!(best.score > 0.0, "{hero:?} scores nothing");
            assert!(
                !weighted.is_empty(),
                "{hero:?}: no Exploration-weighted effect in the top build"
            );
            if best.handles() != damage[0].handles() {
                differing += 1;
            }
        }
        assert!(differing > 0, "Exploration never differs from Damage");
    }

    #[test]
    fn real_data_diverse_builds_report() {
        let Some((reg, profile, _)) = real_inputs() else {
            eprintln!("NR_SAVE / NR_GAME_DIR not set, skipping");
            return;
        };
        let (weights, _) = WeightProfile::builtin(None).unwrap();
        let opt = Optimiser::new(&profile, &reg, &weights);
        let game = std::env::var_os("NR_GAME_DIR").unwrap();
        let texts = crate::gamedata::texts::Texts::load(Path::new(&game)).unwrap();
        let name_of = |ga: u32| {
            let id = profile.relic(ga).unwrap().real_item_id;
            texts
                .relic_name(id as i32)
                .map_or_else(|| id.to_string(), str::to_owned)
        };
        let started = Instant::now();
        let mut runs = 0;
        for hero in Hero::ALL.into_iter().take(3) {
            for objective in OBJECTIVES {
                let cands = opt.candidates(hero, objective);
                let t = Instant::now();
                let builds = opt.optimise(hero, objective);
                let elapsed = t.elapsed();
                assert!(!builds.is_empty());
                let sig_of = |b: &Build| {
                    let mut v: Vec<String> = b
                        .slots
                        .iter()
                        .flatten()
                        .map(|p| {
                            signature(cands.iter().find(|c| c.ga_handle == p.ga_handle).unwrap())
                        })
                        .collect();
                    v.sort();
                    v
                };
                eprintln!("{hero:?} {objective:?} ({elapsed:?}):");
                for (j, b) in builds.iter().enumerate() {
                    let sb = sig_of(b);
                    let shares: Vec<usize> = builds[..j]
                        .iter()
                        .map(|a| shared(&sig_of(a), &sb))
                        .collect();
                    for (a, n) in builds[..j].iter().zip(&shares) {
                        assert!(
                            a.vessel_id != b.vessel_id || *n <= DEFAULT_MAX_SHARED,
                            "overlap {n} in one vessel"
                        );
                    }
                    let names: Vec<String> = b
                        .slots
                        .iter()
                        .flatten()
                        .map(|p| name_of(p.ga_handle))
                        .collect();
                    eprintln!(
                        "  #{} vessel {} score {:.2} shared with earlier {:?} relic types {}",
                        j + 1,
                        b.vessel_id,
                        b.score,
                        shares,
                        names.join(",")
                    );
                }
                runs += 1;
            }
        }
        assert_eq!(runs, 12);
        eprintln!("diverse report: {:?}", started.elapsed());
    }

    /// Stress with a dense synthetic weight profile (every effect of the
    /// regulation weighs 1 to 3), where the bound is far less forgiving than
    /// with the mostly-zero base weights.
    #[test]
    fn real_data_dense_weights_stress() {
        let Some((reg, profile, _)) = real_inputs() else {
            return;
        };
        let mut toml = String::from("version = 1\n[default.damage.effects]\n");
        for e in reg.effects() {
            toml.push_str(&format!("{} = {}\n", e.id, 1 + e.id % 3));
        }
        let (dense, _) = WeightProfile::load(crate::weights::BASE_TOML, Some(&toml), None).unwrap();
        let opt =
            Optimiser::new(&profile, &reg, &dense).with_values(|id| 1.0 + f64::from(id % 5) / 4.0);
        let t = Instant::now();
        for hero in Hero::ALL {
            let builds = opt.optimise(hero, Objective::Damage);
            assert!(!builds.is_empty());
        }
        eprintln!("dense weights, 10 heroes damage: {:?}", t.elapsed());
    }
}
