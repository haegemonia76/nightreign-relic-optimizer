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
//!   ticket #11 plugs real magnitudes in here. The optimiser treats larger as
//!   better, so a source of values for `is_lower_value_stronger` effects must
//!   already return "larger = stronger".
//!
//! # Stacking
//!
//! Evidence and status of every rule: `docs/adr/0006-effect-stacking-rules.md`
//! (evidence tool: `core/examples/stacking_report.rs`).
//!
//! An effect belongs to at most one [`StackGroup`]:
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
//! The exclusive group keeps the best-scoring effect. The game keeps the one
//! on the left-most relic (clashing effects get a red exclamation mark), so a
//! build whose best exclusive relic is not placed first can score lower in the
//! game than here; for single-effect groups, the bulk of them, this is moot.
//! Whether duplicates of triggered or conditional effects stack is not
//! readable from the params and is left at "adds up" (ADR 0006, UNKNOWN).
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
//! The plain top 3 under the ranking above tends to be three near-copies (one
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
//! 3. Depth-first over runs. The independent score of a class (every effect
//!    counted, no stacking) is an upper bound of its marginal contribution,
//!    because stacking only removes positive score. The bound of a node is its
//!    exact score so far (stacking tracked incrementally) plus, per remaining
//!    run, the sum of the best remaining positive independent scores. A node is
//!    pruned when its `(score, filled)` bound cannot beat the current
//!    `limit`-th best. Candidate lists are sorted by independent score, so the
//!    scan of a list stops at the first pruned candidate.
//!
//! Worst case exponential, in practice the bound is tight: a full-size
//! inventory (about 550 relics, 11 vessels, 3 objectives) takes well under a
//! second in release. Dominated relics are not removed beyond the duplicate
//! merge; the bound already discards them.

use std::collections::{HashMap, HashSet};

use crate::gamedata::regulation::{EffectParam, Regulation};
use crate::save::profile::{Profile, RELIC_SLOTS};
use crate::weights::{Hero, Objective, WeightProfile};

/// Number of builds returned per objective.
pub const TOP_N: usize = 3;

/// Default limit of relics a returned build may share with a better returned
/// build of the same vessel; see the module docs.
pub const DEFAULT_MAX_SHARED: usize = 4;

/// Weight used for a curse whose weight in the profile is exactly `0.0`.
pub const DEFAULT_CURSE_WEIGHT: f64 = -1.0;

/// Slot colour that accepts a relic of any colour.
pub const ANY_COLOUR: i8 = 4;

/// The three objectives, in display order.
pub const OBJECTIVES: [Objective; 3] = [
    Objective::Damage,
    Objective::Survivability,
    Objective::Support,
];

const NONE: u32 = u32::MAX;

/// Stacking group of an effect; see the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StackGroup {
    /// Shared `exclusivity_id`: one effect per build.
    Exclusive(i32),
    /// The effect id of an effect that does not stack with a copy of itself.
    Single(i32),
}

impl StackGroup {
    /// Stacking group of an effect row, `None` when it always adds up.
    pub fn of(effect: &EffectParam) -> Option<StackGroup> {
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
    /// Score counted in this build (`0` when a stacking rule hides it).
    pub counted: f64,
    /// The effect is not allowed for the hero and scores `0`.
    pub inert: bool,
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
    deep: bool,
    colour: u8,
    effects: Vec<ScoredEffect>,
    /// Sum of effect scores, stacking ignored.
    score: f64,
}

fn build_classes(candidates: &[Candidate]) -> Vec<Class> {
    type Sig = (u8, bool, Vec<(u32, bool, u64, Option<StackGroup>)>);
    let mut index: HashMap<Sig, usize> = HashMap::new();
    let mut classes: Vec<Class> = Vec::new();
    for c in candidates {
        let mut effects = c.effects.clone();
        effects.sort_by(|a, b| {
            (a.curse, a.effect_id)
                .cmp(&(b.curse, b.effect_id))
                .then(a.score.total_cmp(&b.score))
        });
        let sig: Sig = (
            c.colour,
            c.deep,
            effects
                .iter()
                .map(|e| (e.effect_id, e.curse, e.score.to_bits(), e.group))
                .collect(),
        );
        let at = *index.entry(sig).or_insert_with(|| {
            classes.push(Class {
                members: Vec::new(),
                deep: c.deep,
                colour: c.colour,
                score: effects.iter().map(|e| e.score).sum(),
                effects,
            });
            classes.len() - 1
        });
        classes[at].members.push((c.ga_handle, c.relic_type));
    }
    for c in &mut classes {
        c.members.sort_unstable();
    }
    classes
}

/// Same-colour slots of one half, searched together.
struct Run {
    /// Vessel slot indices, ascending.
    slots: Vec<usize>,
    /// Class indices, best independent score first, each class repeated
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

fn build_runs(classes: &[Class], vessel: &VesselSlots) -> Vec<Run> {
    let mut runs = Vec::new();
    for half in 0..2usize {
        let mut colours: Vec<i8> = Vec::new();
        for slot in half * 3..half * 3 + 3 {
            let colour = vessel.colour(slot);
            if !colours.contains(&colour) {
                colours.push(colour);
            }
        }
        for colour in colours {
            let slots: Vec<usize> = (half * 3..half * 3 + 3)
                .filter(|&s| vessel.colour(s) == colour)
                .collect();
            let mut eligible: Vec<u32> = (0..classes.len() as u32)
                .filter(|&i| {
                    let c = &classes[i as usize];
                    c.deep == (half == 1)
                        && (colour == ANY_COLOUR
                            || (0..ANY_COLOUR).contains(&colour) && c.colour == colour as u8)
                })
                .collect();
            eligible.sort_by(|&a, &b| {
                classes[b as usize]
                    .score
                    .total_cmp(&classes[a as usize].score)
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
                prefix.push(last + classes[i as usize].score.max(0.0));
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

/// Incremental stacking state: the best positive score per group.
#[derive(Default)]
struct Stack {
    groups: Vec<(StackGroup, f64)>,
    /// `(index, previous best)`; `NaN` marks a pushed group.
    trail: Vec<(usize, f64)>,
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
            match self.groups.iter().position(|(g, _)| *g == group) {
                Some(i) => {
                    let best = self.groups[i].1;
                    if e.score > best {
                        delta += e.score - best;
                        self.trail.push((i, best));
                        self.groups[i].1 = e.score;
                    }
                }
                None => {
                    delta += e.score;
                    self.trail.push((self.groups.len(), f64::NAN));
                    self.groups.push((group, e.score));
                }
            }
        }
        delta
    }

    fn mark(&self) -> usize {
        self.trail.len()
    }

    fn undo(&mut self, mark: usize) {
        while self.trail.len() > mark {
            let Some((i, old)) = self.trail.pop() else {
                break;
            };
            if old.is_nan() {
                self.groups.pop();
            } else {
                self.groups[i].1 = old;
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
    top: &'a mut Top,
}

impl<'a> Search<'a> {
    fn new(
        classes: &'a [Class],
        vessel: VesselSlots,
        selected: &[Entry],
        max_shared: usize,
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
        let runs = build_runs(classes, &vessel);
        let mut suffix_gain = vec![0.0; runs.len() + 1];
        let mut suffix_fill = vec![0; runs.len() + 1];
        for i in (0..runs.len()).rev() {
            suffix_gain[i] = suffix_gain[i + 1] + runs[i].gain(0, runs[i].slots.len());
            suffix_fill[i] = suffix_fill[i + 1] + runs[i].fill(0, runs[i].slots.len());
        }
        Search {
            classes,
            vessel,
            runs,
            suffix_gain,
            suffix_fill,
            stack: Stack::default(),
            chosen: [NONE; RELIC_SLOTS],
            used: vec![0; classes.len()],
            shared: vec![0; limits.len()],
            limits,
            max_shared,
            top,
        }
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
                score + self.classes[item].score + self.runs[run].gain(idx + 1, r - 1) + tail_gain;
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
    // Best positive score per group, awarded to its first holder in slot order.
    let mut best: HashMap<StackGroup, f64> = HashMap::new();
    for &(class, _, _) in picked.iter().flatten() {
        for e in &classes[class].effects {
            if let Some(g) = e.group.filter(|_| e.score > 0.0) {
                let b = best.entry(g).or_insert(e.score);
                if e.score > *b {
                    *b = e.score;
                }
            }
        }
    }
    let mut awarded: HashSet<StackGroup> = HashSet::new();
    let mut total = 0.0;
    let slots = std::array::from_fn(|slot| {
        let (class, ga_handle, relic_type) = picked[slot]?;
        let mut effects = Vec::new();
        let mut score = 0.0;
        for e in &classes[class].effects {
            let counted = match e.group.filter(|_| e.score > 0.0) {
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
    if limit == 0 {
        return Vec::new();
    }
    let classes = build_classes(candidates);
    let mut selected: Vec<Entry> = Vec::new();
    for _ in 0..limit {
        let mut top = Top {
            limit: 1,
            entries: Vec::new(),
            forbidden: selected.iter().map(|e| e.key).collect(),
        };
        for &vessel in vessels {
            Search::new(&classes, vessel, &selected, max_shared, &mut top).dfs(0, 0, 0, 0.0, 0);
        }
        match top.entries.pop() {
            Some(entry) => selected.push(entry),
            None => break,
        }
    }
    selected.iter().map(|e| materialise(&classes, e)).collect()
}

// ---------------------------------------------------------------------------
// Game data resolution
// ---------------------------------------------------------------------------

/// Optimiser for one profile, regulation and weight profile.
pub struct Optimiser<'a> {
    profile: &'a Profile,
    regulation: &'a Regulation,
    weights: &'a WeightProfile,
    value: Box<dyn Fn(u32) -> f64 + 'a>,
    owned_vessels: Option<HashSet<u32>>,
    max_shared: usize,
    allow_inert: bool,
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
            value: Box::new(|_| 1.0),
            owned_vessels: None,
            max_shared: DEFAULT_MAX_SHARED,
            allow_inert: true,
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

    /// Replaces the value of an effect (default 1.0); see the module docs.
    pub fn with_values(mut self, value: impl Fn(u32) -> f64 + 'a) -> Self {
        self.value = Box::new(value);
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

    /// Relics that may be used by `hero`, scored for `objective`.
    pub fn candidates(&self, hero: Hero, objective: Objective) -> Vec<Candidate> {
        let hero_type = hero.hero_type();
        let mut out = Vec::new();
        'relics: for relic in &self.profile.relics {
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
                let weight = self.weights.weight(hero, objective, id);
                effects.push(ScoredEffect {
                    effect_id: id,
                    curse,
                    score: if inert {
                        0.0
                    } else {
                        effect_score(weight, (self.value)(id), curse)
                    },
                    group: if inert { None } else { StackGroup::of(effect) },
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

    /// Top [`TOP_N`] builds for one objective over all usable vessels, selected
    /// under the diversity rule.
    pub fn optimise(&self, hero: Hero, objective: Objective) -> Vec<Build> {
        best_builds_diverse(
            &self.candidates(hero, objective),
            &self.vessels(hero),
            TOP_N,
            self.max_shared,
        )
    }

    /// Top [`TOP_N`] builds of a single vessel (empty if the hero cannot use it).
    pub fn optimise_vessel(&self, hero: Hero, objective: Objective, vessel_id: u32) -> Vec<Build> {
        let vessels: Vec<VesselSlots> = self
            .vessels(hero)
            .into_iter()
            .filter(|v| v.vessel_id == vessel_id)
            .collect();
        best_builds_diverse(
            &self.candidates(hero, objective),
            &vessels,
            TOP_N,
            self.max_shared,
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
        let (score, group) = match id {
            1 => (3.0, None),
            2 => (2.0, None),
            3 => (1.0, None),
            4 => (0.0, None),
            5 => (4.0, Some(StackGroup::Exclusive(1))),
            6 => (3.0, Some(StackGroup::Exclusive(1))),
            7 => (2.0, Some(StackGroup::Single(7))),
            8 => (5.0, Some(StackGroup::Single(8))),
            9 => (-1.0, Some(StackGroup::Exclusive(2))),
            10 => (-2.0, None),
            12 => (0.0, None),
            _ => (-3.0, Some(StackGroup::Single(11))),
        };
        ScoredEffect {
            effect_id: id,
            curse: (9..=11).contains(&id),
            score,
            group,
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
        let mut total = 0.0;
        for e in relics.iter().flat_map(|r| &r.effects) {
            match e.group {
                Some(g) if e.score > 0.0 => {
                    let b = groups.entry(g).or_insert(0.0);
                    *b = b.max(e.score);
                }
                _ => total += e.score,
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
                    .map(|&p| ((all[p].3 * 1000.0).round() as i64, all[p].4))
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
                    .map(|b| ((b.score * 1000.0).round() as i64, b.filled()))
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
        assert_eq!(StackGroup::of(&e), None);
        // Sharing a compatibility id, or being flagged strongest, is not a rule.
        e.is_strongest_effect = true;
        assert_eq!(StackGroup::of(&e), None);
        // Character-exclusive (one hero) and permanent counters count once.
        e.allow_heroes = [false; 10];
        e.allow_heroes[3] = true;
        assert_eq!(StackGroup::of(&e), Some(StackGroup::Single(1)));
        e.allow_heroes = [true; 10];
        e.permanent_sp_effect_id = 7_000_001;
        assert_eq!(StackGroup::of(&e), Some(StackGroup::Single(1)));
        e.allow_heroes[0] = false;
        e.permanent_sp_effect_id = -1;
        assert_eq!(StackGroup::of(&e), None);
        // An exclusivity id wins over everything else.
        e.allow_heroes = [false; 10];
        e.allow_heroes[3] = true;
        e.exclusivity_id = 7;
        assert_eq!(StackGroup::of(&e), Some(StackGroup::Exclusive(7)));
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
        assert_eq!(results, 30);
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

    /// Three diverse builds per objective for three heroes: relic type names,
    /// shared counts and timings.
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
        assert_eq!(runs, 9);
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
