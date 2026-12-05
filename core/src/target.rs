//! Nightlord targets (issue #41, ADR 0012): damage-taken modifiers and status
//! resistances of a boss, and the pure function that re-scores the Damage
//! weight profile against them.
//!
//! The data lives in `data/targets.toml` (numbers from a community chart, the
//! mapping from damage types to weight categories and from statuses to effect
//! ids). [`TargetSet::scale`] returns a modified copy of a [`WeightProfile`];
//! the optimiser is untouched and sees only another profile.
//!
//! Scaling, all first guesses (see the data file and ADR 0012):
//!
//! * a damage group multiplies the weight of every effect in its categories and
//!   its listed effect ids by `clamp((1 + mean(modifier of its types) / 100) ^
//!   exponent, floor, cap)`. The base is the damage multiplier the boss applies
//!   (`+35 %` -> `1.35`, `-50 %` -> `0.5`, neutral -> `1` exactly); the
//!   `[scaling]` exponent (4) amplifies it, because a typed effect has to
//!   outweigh the generic and physical effects that dominate the weights, and
//!   floor / cap bound it. A group whose mean is at or below `avoid_from` gets
//!   the negative `avoid_factor` instead: a relic that only carries a resisted
//!   type is worth less than an empty one;
//! * a status multiplies the weight of its effects by the factor of the
//!   boss' resistance level (immune, high, medium, low);
//! * `mix_gain` raises every positive factor to `1 + mix_gain * (1 - damage
//!   share)`: the other objectives of a mix do not know the target, so without
//!   it a typed effect is diluted by the Damage share;
//! * only the NORMAL relics follow the target: the boss of a Depth of Night run
//!   is random, so the deep relics are scored with the untargeted profile
//!   (`Optimiser::with_deep_weights`; a relic's contribution uses the weights
//!   of its own class, ADR 0012, update 2026-12-05 (deep relics));
//! * every objective is scaled: what a boss takes or resists is true whatever
//!   the build is for (the chart has nothing on what the boss deals, so no
//!   objective is tuned beyond typed attack and status effects);
//! * [`TargetSet::fits`] and [`relic_fit`] report what the target means for an
//!   effect or a relic (weak, resisted, low status resistance, resisted
//!   status), for the badge on a relic card; they do not influence the score.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use serde::Deserialize;

use crate::weights::{Objective, WeightProfile};

/// Targets shipped with the application.
pub const BASE_TOML: &str = include_str!("../data/targets.toml");

const SUPPORTED_VERSION: u32 = 1;

/// A damage type of the chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DamageType {
    /// Standard (neutral) physical damage.
    Standard,
    /// Slash.
    Slash,
    /// Strike.
    Strike,
    /// Pierce.
    Pierce,
    /// Magic.
    Magic,
    /// Fire.
    Fire,
    /// Lightning.
    Lightning,
    /// Holy.
    Holy,
}

impl DamageType {
    /// Every type, in the chart's column order.
    pub const ALL: [DamageType; 8] = [
        DamageType::Standard,
        DamageType::Slash,
        DamageType::Strike,
        DamageType::Pierce,
        DamageType::Magic,
        DamageType::Fire,
        DamageType::Lightning,
        DamageType::Holy,
    ];

    /// Lower-case key, as in the data file and the API.
    pub fn key(self) -> &'static str {
        match self {
            DamageType::Standard => "standard",
            DamageType::Slash => "slash",
            DamageType::Strike => "strike",
            DamageType::Pierce => "pierce",
            DamageType::Magic => "magic",
            DamageType::Fire => "fire",
            DamageType::Lightning => "lightning",
            DamageType::Holy => "holy",
        }
    }
}

/// A status ailment of the chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Poison.
    Poison,
    /// Scarlet rot.
    Rot,
    /// Blood loss.
    Bleed,
    /// Frostbite.
    Frostbite,
    /// Sleep.
    Sleep,
    /// Madness.
    Madness,
}

impl Status {
    /// Every status, in the chart's column order.
    pub const ALL: [Status; 6] = [
        Status::Poison,
        Status::Rot,
        Status::Bleed,
        Status::Frostbite,
        Status::Sleep,
        Status::Madness,
    ];

    /// Lower-case key, as in the data file and the API.
    pub fn key(self) -> &'static str {
        match self {
            Status::Poison => "poison",
            Status::Rot => "rot",
            Status::Bleed => "bleed",
            Status::Frostbite => "frostbite",
            Status::Sleep => "sleep",
            Status::Madness => "madness",
        }
    }
}

/// How well a boss resists a status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusLevel {
    /// Cannot be inflicted (resistance `0`).
    Immune,
    /// High resistance.
    High,
    /// Medium resistance.
    Medium,
    /// Low resistance.
    Low,
}

impl StatusLevel {
    /// Lower-case key, as in the API.
    pub fn key(self) -> &'static str {
        match self {
            StatusLevel::Immune => "immune",
            StatusLevel::High => "high",
            StatusLevel::Medium => "medium",
            StatusLevel::Low => "low",
        }
    }
}

/// One boss (or one phase of a boss).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    /// Stable id, used by the API.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Display subtitle.
    pub subtitle: String,
    /// Entries sharing a group are phases of one boss; defaults to the id.
    #[serde(default)]
    pub group: Option<String>,
    /// Phase number inside a group.
    #[serde(default)]
    pub phase: Option<u8>,
    /// Weakness chip text of the design.
    pub weakness: Vec<String>,
    /// Damage-taken modifier in percent; a missing type is neutral.
    #[serde(default)]
    pub damage: BTreeMap<DamageType, f64>,
    /// Status resistance number of the chart; `0` is immune.
    pub status: BTreeMap<Status, u32>,
}

impl Target {
    /// Modifier of `damage_type` in percent (`0` when neutral).
    pub fn modifier(&self, damage_type: DamageType) -> f64 {
        self.damage.get(&damage_type).copied().unwrap_or(0.0)
    }

    /// Group key: the `group` field, else the id.
    pub fn group_key(&self) -> &str {
        self.group.as_deref().unwrap_or(&self.id)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLevels {
    medium: u32,
    high: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFactors {
    immune: f64,
    high: f64,
    medium: f64,
    low: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawScaling {
    exponent: f64,
    floor: f64,
    cap: f64,
    fit_threshold: f64,
    mix_gain: f64,
    avoid_from: f64,
    avoid_factor: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDamageGroup {
    label: String,
    types: Vec<DamageType>,
    categories: Vec<String>,
    #[serde(default)]
    effects: Vec<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStatusGroup {
    label: String,
    effects: Vec<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    version: u32,
    source: String,
    status_levels: RawLevels,
    status_factors: RawFactors,
    scaling: RawScaling,
    damage: BTreeMap<String, RawDamageGroup>,
    status: BTreeMap<Status, RawStatusGroup>,
    targets: Vec<Target>,
}

/// Fatal problem loading the target data.
#[derive(Debug, thiserror::Error)]
pub enum TargetError {
    /// TOML syntax or schema error.
    #[error("targets: {0}")]
    Parse(String),
    /// `version` is not supported.
    #[error("targets: unsupported version {0}")]
    Version(u32),
    /// Two targets share an id.
    #[error("targets: duplicate id `{0}`")]
    DuplicateId(String),
    /// A target lacks a status.
    #[error("targets: `{id}` has no resistance for {status:?}")]
    MissingStatus {
        /// Target id.
        id: String,
        /// The status without a value.
        status: Status,
    },
    /// A number is out of range (a factor below 0, thresholds out of order).
    #[error("targets: {0}")]
    Range(String),
}

/// How a target's numbers relate to one effect (the badge of a relic card).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FitKind {
    /// A damage type the boss takes extra damage from.
    Weak,
    /// A damage type the boss resists.
    Resisted,
    /// A status the boss resists poorly (low resistance).
    StatusLow,
    /// A status the boss resists strongly or is immune to.
    StatusResisted,
    /// Nothing the target has a number for.
    Neutral,
}

impl FitKind {
    /// Lower-case key, as in the API.
    pub fn key(self) -> &'static str {
        match self {
            FitKind::Weak => "weak",
            FitKind::Resisted => "resisted",
            FitKind::StatusLow => "status_low",
            FitKind::StatusResisted => "status_resisted",
            FitKind::Neutral => "neutral",
        }
    }
}

/// What a target means for one effect id: its kind, the UI label of the
/// damage group or status and the weight factor behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct Fit {
    /// Kind (never [`FitKind::Neutral`]: neutral effects are absent).
    pub kind: FitKind,
    /// UI label (`Holy`, `Scarlet Rot`, ...).
    pub label: String,
    /// Weight factor of the curve (`1` is neutral), without the mix share or
    /// the avoid rule: how far the relic is from neutral.
    pub factor: f64,
}

/// What a target means for a relic: the strongest effect's kind with the
/// labels of every effect of that kind, and the other kinds it also touches.
#[derive(Debug, Clone, PartialEq)]
pub struct RelicFit {
    /// Strongest kind ([`FitKind::Neutral`] when no effect is touched).
    pub kind: FitKind,
    /// Distinct labels of the effects of `kind`, strongest first.
    pub labels: Vec<String>,
    /// Other touched `(kind, label)` pairs, strongest first.
    pub others: Vec<(FitKind, String)>,
}

/// A damage type group of the data file.
#[derive(Debug, Clone, PartialEq)]
pub struct DamageGroup {
    /// Group name (`physical`, `magic`, ...).
    pub name: String,
    /// UI label (`Physical`, `Holy`, ...).
    pub label: String,
    /// Chart types averaged for the group.
    pub types: Vec<DamageType>,
    /// Weight categories whose effects are scaled.
    pub categories: Vec<String>,
    /// Further effect ids scaled with the group (typed effects that sit in a
    /// generic category, such as "add fire to the weapon").
    pub effects: Vec<u32>,
}

/// The targets and the rules that map them onto weights.
#[derive(Debug, Clone, PartialEq)]
pub struct TargetSet {
    /// Citation of the chart.
    pub source: String,
    /// Chart number from which a resistance is medium.
    pub medium_from: u32,
    /// Chart number from which a resistance is high.
    pub high_from: u32,
    /// Factor per level: immune, high, medium, low.
    pub status_factors: [f64; 4],
    /// Exponent applied to the damage multiplier of a type group.
    pub exponent: f64,
    /// Lowest damage factor (a resisted type never drops below it).
    pub floor: f64,
    /// Highest damage factor.
    pub cap: f64,
    /// Mean modifier (percent, absolute value) from which a damage group counts
    /// as weak or resisted in [`Fit`]; below it the group is neutral.
    pub fit_threshold: f64,
    /// Strength of the share compensation: with a Damage share `s` every
    /// factor is raised to `1 + mix_gain * (1 - s)`.
    pub mix_gain: f64,
    /// Mean modifier (percent) at or below which a damage group is avoided:
    /// its effects get the factor `avoid_factor` whatever the curve says.
    pub avoid_from: f64,
    /// Factor of an avoided damage group (zero or negative: such a relic is
    /// worth no more than a relic with nothing).
    pub avoid_factor: f64,
    /// Damage type groups, in file order of their names.
    pub damage_groups: Vec<DamageGroup>,
    /// Effect ids per status.
    pub status_effects: BTreeMap<Status, Vec<u32>>,
    /// UI label per status.
    pub status_labels: BTreeMap<Status, String>,
    /// Every target, in file order.
    pub targets: Vec<Target>,
}

impl TargetSet {
    /// The shipped data, parsed once.
    ///
    /// # Panics
    /// Never in a released build: the file is checked by the unit tests.
    pub fn builtin() -> &'static TargetSet {
        static SET: LazyLock<TargetSet> =
            LazyLock::new(|| TargetSet::load(BASE_TOML).expect("the shipped targets are valid"));
        &SET
    }

    /// Parses and validates a data file.
    pub fn load(text: &str) -> Result<Self, TargetError> {
        let raw: RawFile = toml::from_str(text).map_err(|e| TargetError::Parse(e.to_string()))?;
        if raw.version != SUPPORTED_VERSION {
            return Err(TargetError::Version(raw.version));
        }
        if raw.status_levels.medium > raw.status_levels.high {
            return Err(TargetError::Range("status_levels: medium > high".into()));
        }
        let f = &raw.status_factors;
        let factors = [f.immune, f.high, f.medium, f.low];
        if factors.iter().any(|v| !v.is_finite()) || factors[1..].iter().any(|v| *v < 0.0) {
            return Err(TargetError::Range(
                "status_factors must be finite, and >= 0 except `immune`".into(),
            ));
        }
        if !(raw.scaling.mix_gain.is_finite()
            && raw.scaling.mix_gain >= 0.0
            && raw.scaling.avoid_factor.is_finite()
            && raw.scaling.avoid_factor <= 0.0
            && raw.scaling.avoid_from.is_finite())
        {
            return Err(TargetError::Range(
                "scaling: need mix_gain >= 0 and avoid_factor <= 0".into(),
            ));
        }
        let sc = &raw.scaling;
        if !(sc.exponent.is_finite() && sc.exponent > 0.0) {
            return Err(TargetError::Range("scaling: exponent must be > 0".into()));
        }
        if !(sc.floor.is_finite()
            && sc.cap.is_finite()
            && 0.0 <= sc.floor
            && sc.floor <= 1.0
            && 1.0 <= sc.cap)
        {
            return Err(TargetError::Range(
                "scaling: need 0 <= floor <= 1 <= cap".into(),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for t in &raw.targets {
            if !seen.insert(t.id.as_str()) {
                return Err(TargetError::DuplicateId(t.id.clone()));
            }
            if let Some(status) = Status::ALL.into_iter().find(|s| !t.status.contains_key(s)) {
                return Err(TargetError::MissingStatus {
                    id: t.id.clone(),
                    status,
                });
            }
        }
        Ok(TargetSet {
            source: raw.source,
            medium_from: raw.status_levels.medium,
            high_from: raw.status_levels.high,
            status_factors: factors,
            exponent: raw.scaling.exponent,
            floor: raw.scaling.floor,
            cap: raw.scaling.cap,
            fit_threshold: raw.scaling.fit_threshold,
            mix_gain: raw.scaling.mix_gain,
            avoid_from: raw.scaling.avoid_from,
            avoid_factor: raw.scaling.avoid_factor,
            damage_groups: raw
                .damage
                .into_iter()
                .map(|(name, g)| DamageGroup {
                    name,
                    label: g.label,
                    types: g.types,
                    categories: g.categories,
                    effects: g.effects,
                })
                .collect(),
            status_labels: raw
                .status
                .iter()
                .map(|(s, g)| (*s, g.label.clone()))
                .collect(),
            status_effects: raw
                .status
                .into_iter()
                .map(|(s, g)| (s, g.effects))
                .collect(),
            targets: raw.targets,
        })
    }

    /// The target with this id.
    pub fn get(&self, id: &str) -> Option<&Target> {
        self.targets.iter().find(|t| t.id == id)
    }

    /// Resistance level of a chart number.
    pub fn level(&self, resistance: u32) -> StatusLevel {
        if resistance == 0 {
            StatusLevel::Immune
        } else if resistance >= self.high_from {
            StatusLevel::High
        } else if resistance >= self.medium_from {
            StatusLevel::Medium
        } else {
            StatusLevel::Low
        }
    }

    /// Weight factor of a resistance level.
    pub fn status_factor(&self, level: StatusLevel) -> f64 {
        let [immune, high, medium, low] = self.status_factors;
        match level {
            StatusLevel::Immune => immune,
            StatusLevel::High => high,
            StatusLevel::Medium => medium,
            StatusLevel::Low => low,
        }
    }

    /// Weight factor of a damage group against `target`:
    /// `clamp((1 + mean(modifier) / 100) ^ exponent, floor, cap)`. A neutral
    /// group gives exactly 1.
    pub fn damage_factor(&self, group: &DamageGroup, target: &Target) -> f64 {
        let n = group.types.len().max(1) as f64;
        let mean = group.types.iter().map(|t| target.modifier(*t)).sum::<f64>() / n;
        (1.0 + mean / 100.0)
            .max(0.0)
            .powf(self.exponent)
            .clamp(self.floor, self.cap)
    }

    /// `factor` shaped for a mix with Damage share `damage_share` (0 to 1):
    /// a positive factor is raised to `1 + mix_gain * (1 - share)`, so a target
    /// is not diluted by the objectives that ignore it; 1 and the non-positive
    /// factors (zero, an avoided effect) stay as they are.
    pub fn shaped(&self, factor: f64, damage_share: f64) -> f64 {
        if factor <= 0.0 || self.mix_gain == 0.0 {
            return factor;
        }
        factor.powf(1.0 + self.mix_gain * (1.0 - damage_share.clamp(0.0, 1.0)))
    }

    /// Multiplier of every effect id the target changes, against `weights`
    /// (which supplies the effect ids of the damage categories), for a mix with
    /// Damage share `damage_share`. Effects with a factor of exactly 1 are
    /// included; others are absent.
    pub fn factors(
        &self,
        weights: &WeightProfile,
        target: &Target,
        damage_share: f64,
    ) -> HashMap<u32, f64> {
        let mut out = HashMap::new();
        for group in &self.damage_groups {
            let n = group.types.len().max(1) as f64;
            let mean = group.types.iter().map(|t| target.modifier(*t)).sum::<f64>() / n;
            let factor = if mean <= self.avoid_from {
                self.avoid_factor
            } else {
                self.shaped(self.damage_factor(group, target), damage_share)
            };
            for category in &group.categories {
                for id in weights.effects_of_category(category) {
                    out.insert(id, factor);
                }
            }
            for id in &group.effects {
                out.insert(*id, factor);
            }
        }
        for (status, ids) in &self.status_effects {
            let resistance = target.status.get(status).copied().unwrap_or(0);
            let factor = self.shaped(self.status_factor(self.level(resistance)), damage_share);
            for id in ids {
                out.insert(*id, factor);
            }
        }
        out
    }

    /// The effects a target touches in a way a player should see: every
    /// damage-group effect whose group mean modifier is at least
    /// `fit_threshold` away from 0, every status effect of a low resistance
    /// (weak) or a high / immune one (resisted). `weights` supplies the ids of
    /// the damage categories.
    pub fn fits(&self, weights: &WeightProfile, target: &Target) -> HashMap<u32, Fit> {
        let mut out = HashMap::new();
        for group in &self.damage_groups {
            let n = group.types.len().max(1) as f64;
            let mean = group.types.iter().map(|t| target.modifier(*t)).sum::<f64>() / n;
            let kind = if mean >= self.fit_threshold {
                FitKind::Weak
            } else if mean <= -self.fit_threshold {
                FitKind::Resisted
            } else {
                continue;
            };
            let fit = Fit {
                kind,
                label: group.label.clone(),
                factor: self.damage_factor(group, target),
            };
            let ids = group
                .categories
                .iter()
                .flat_map(|c| weights.effects_of_category(c))
                .chain(group.effects.iter().copied());
            for id in ids {
                out.insert(id, fit.clone());
            }
        }
        for (status, ids) in &self.status_effects {
            let level = self.level(target.status.get(status).copied().unwrap_or(0));
            let kind = match level {
                StatusLevel::Low => FitKind::StatusLow,
                StatusLevel::High | StatusLevel::Immune => FitKind::StatusResisted,
                StatusLevel::Medium => continue,
            };
            let fit = Fit {
                kind,
                label: self.status_labels.get(status).cloned().unwrap_or_default(),
                factor: self.status_factor(level),
            };
            for id in ids {
                out.insert(*id, fit.clone());
            }
        }
        out
    }

    /// `weights` re-scored against `target` for a mix with Damage share
    /// `damage_share`: a modified copy, the input is untouched. Every
    /// objective changes: what a boss takes or resists is true whatever the
    /// build is for, and the other objectives weigh typed effects too.
    pub fn scale(
        &self,
        weights: &WeightProfile,
        target: &Target,
        damage_share: f64,
    ) -> WeightProfile {
        let factors = self.factors(weights, target, damage_share);
        [
            Objective::Damage,
            Objective::Survivability,
            Objective::Support,
            Objective::Exploration,
        ]
        .into_iter()
        .fold(weights.clone(), |w, o| w.with_factors(o, factors.clone()))
    }
}

/// The fit of a relic from the [`Fit`]s of its (non-curse) effects: the
/// effect farthest from a factor of 1 sets the kind, so a +35 %
/// weakness outranks a -20 % resistance on the same relic.
pub fn relic_fit<'a>(
    fits: &HashMap<u32, Fit>,
    effect_ids: impl IntoIterator<Item = &'a u32>,
) -> RelicFit {
    let mut touched: Vec<&Fit> = effect_ids
        .into_iter()
        .filter_map(|id| fits.get(id))
        .collect();
    let strength = |f: &Fit| (f.factor.max(0.0) - 1.0).abs();
    touched.sort_by(|a, b| strength(b).total_cmp(&strength(a)));
    let Some(first) = touched.first() else {
        return RelicFit {
            kind: FitKind::Neutral,
            labels: Vec::new(),
            others: Vec::new(),
        };
    };
    let kind = first.kind;
    let mut labels: Vec<String> = Vec::new();
    let mut others: Vec<(FitKind, String)> = Vec::new();
    for f in &touched {
        if f.kind == kind {
            if !labels.contains(&f.label) {
                labels.push(f.label.clone());
            }
        } else if !others.iter().any(|(k, l)| *k == f.kind && *l == f.label) {
            others.push((f.kind, f.label.clone()));
        }
    }
    RelicFit {
        kind,
        labels,
        others,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::weights::Hero;

    fn set() -> &'static TargetSet {
        TargetSet::builtin()
    }

    fn weights() -> WeightProfile {
        WeightProfile::builtin(None).unwrap().0
    }

    fn id_of(profile: &WeightProfile, category: &str) -> u32 {
        profile.effects_of_category(category)[0]
    }

    #[test]
    fn shipped_data_is_valid_and_complete() {
        let s = set();
        assert_eq!(s.targets.len(), 9);
        let groups: std::collections::HashSet<_> =
            s.targets.iter().map(|t| t.group_key()).collect();
        assert_eq!(groups.len(), 8, "eight cards, one of them with two phases");
        let w = weights();
        for g in &s.damage_groups {
            for c in &g.categories {
                assert!(w.has_category(c), "category {c}");
                assert!(
                    !w.effects_of_category(c).is_empty(),
                    "category {c} has effects"
                );
            }
        }
        assert_eq!(s.status_effects.len(), Status::ALL.len());
    }

    #[test]
    fn damage_modifiers_scale_the_matching_category() {
        let s = set();
        let w = weights();
        let tri = s.get("tricephalos").unwrap();
        let scaled = s.scale(&w, tri, 1.0);
        let holy = id_of(&w, "holy_attack");
        let fire = id_of(&w, "fire_attack");
        let magic = id_of(&w, "magic_attack");
        let h = Hero::Raider;
        let base = |id| w.weight(h, Objective::Damage, id);
        let now = |id| scaled.weight(h, Objective::Damage, id);
        // Curve: clamp((1 + m / 100) ^ exponent, floor, cap).
        let curve = |m: f64| (1.0 + m / 100.0).powf(s.exponent).clamp(s.floor, s.cap);
        assert_eq!(now(holy), base(holy) * curve(35.0));
        assert_eq!(
            now(fire),
            base(fire) * s.avoid_factor,
            "-50 % is an avoided type: a negative weight, not the floor"
        );
        assert_eq!(now(magic), base(magic), "neutral stays bit for bit");
        // Pierce +10 only: physical is the mean of four types.
        let phys = id_of(&w, "physical_attack");
        assert!((now(phys) - base(phys) * curve(2.5)).abs() < 1e-12);
    }

    #[test]
    fn the_curve_is_monotonic_bounded_and_neutral_at_zero() {
        let s = set();
        let group = |m: f64| {
            let mut t = s.get("tricephalos").unwrap().clone();
            t.damage = BTreeMap::from([(DamageType::Holy, m)]);
            let g = s.damage_groups.iter().find(|g| g.name == "holy").unwrap();
            s.damage_factor(g, &t)
        };
        assert_eq!(group(0.0).to_bits(), 1.0f64.to_bits());
        let mut last = 0.0;
        for m in (-100..=100).step_by(5) {
            let f = group(f64::from(m));
            assert!(f >= last, "monotonic at {m}");
            assert!((s.floor..=s.cap).contains(&f), "bounded at {m}");
            last = f;
        }
        assert_eq!(group(-100.0), s.floor);
        assert_eq!(group(100.0), s.cap);
        assert!(s.floor < 0.3 && s.cap > 2.0, "documented range");
    }

    /// A weak type weighs more and a resisted one less than without target,
    /// for every hero, summed over the effects of the type's group (profile
    /// data, not a save).
    #[test]
    fn weak_types_gain_weight_and_resisted_types_lose_it() {
        let s = set();
        let w = weights();
        let total = |p: &WeightProfile, h: Hero, ids: &[u32]| -> f64 {
            ids.iter()
                .map(|id| p.weight(h, Objective::Damage, *id))
                .sum()
        };
        let ids_of = |name: &str| -> Vec<u32> {
            let g = s.damage_groups.iter().find(|g| g.name == name).unwrap();
            let mut ids = g.effects.clone();
            for c in &g.categories {
                ids.extend(w.effects_of_category(c));
            }
            ids
        };
        // (target, weak group, resisted group)
        for (id, weak, resisted) in [
            ("tricephalos", "holy", "fire"),
            ("augur", "lightning", "fire"),
            ("sentient-pest", "fire", "magic"),
            ("fissure-in-the-fog", "fire", "magic"),
            ("gaping-jaw", "", "lightning"),
        ] {
            let scaled = s.scale(&w, s.get(id).unwrap(), 1.0);
            for h in Hero::ALL {
                if !weak.is_empty() {
                    let ids = ids_of(weak);
                    assert!(
                        total(&scaled, h, &ids) > total(&w, h, &ids),
                        "{id} {h:?} weak {weak}"
                    );
                }
                let ids = ids_of(resisted);
                assert!(
                    total(&scaled, h, &ids) < total(&w, h, &ids),
                    "{id} {h:?} resisted {resisted}"
                );
            }
        }
    }

    #[test]
    fn typed_effects_outside_the_attack_categories_follow_their_element() {
        let s = set();
        let w = weights();
        let scaled = s.scale(&w, s.get("tricephalos").unwrap(), 1.0);
        let h = Hero::Raider;
        let f = |id| scaled.weight(h, Objective::Damage, id) / w.weight(h, Objective::Damage, id);
        // Add Holy / Fire to the weapon, starting armament, charge-attack follow-ups.
        assert!(f(8111000) > 1.0 && f(7120300) > 1.0 && f(8610600) > 1.0);
        assert!(f(8110700) < 1.0 && f(7120100) < 1.0 && f(8610400) < 1.0);
        assert!((f(8110800) - 1.0).abs() < 1e-12, "magic is neutral");
    }

    #[test]
    fn every_objective_follows_the_boss_and_the_input_profile_is_untouched() {
        let s = set();
        let w = weights();
        let pest = s.get("sentient-pest").unwrap();
        let scaled = s.scale(&w, pest, 1.0);
        let fire = id_of(&w, "fire_attack");
        for h in Hero::ALL {
            for o in [
                Objective::Damage,
                Objective::Survivability,
                Objective::Support,
                Objective::Exploration,
            ] {
                let base = w.weight(h, o, fire);
                if base != 0.0 {
                    assert!(
                        scaled.weight(h, o, fire) > base,
                        "{h:?} {o:?}: fire is +40 % against the pest"
                    );
                }
            }
        }
        let holy = id_of(&w, "holy_attack");
        assert_eq!(
            w.weight(Hero::Wylder, Objective::Damage, holy).to_bits(),
            weights()
                .weight(Hero::Wylder, Objective::Damage, holy)
                .to_bits()
        );
    }

    /// A smaller Damage share raises every positive factor to
    /// `1 + mix_gain * (1 - share)`; 1, 0 and an avoided type's negative factor
    /// are left alone; share 1 is the plain curve.
    #[test]
    fn a_smaller_damage_share_strengthens_the_target() {
        let s = set();
        assert!(s.mix_gain > 0.0);
        let w = weights();
        let tri = s.get("tricephalos").unwrap();
        let holy = id_of(&w, "holy_attack");
        let at = |share: f64| {
            s.scale(&w, tri, share)
                .weight(Hero::Raider, Objective::Damage, holy)
        };
        let base = w.weight(Hero::Raider, Objective::Damage, holy);
        let g = s.damage_factor(
            s.damage_groups.iter().find(|g| g.name == "holy").unwrap(),
            tri,
        );
        assert_eq!(at(1.0), base * g);
        assert!((at(0.4) - base * g.powf(1.0 + s.mix_gain * 0.6)).abs() < 1e-12);
        assert!(at(0.4) > at(0.7) && at(0.7) > at(1.0));
        assert_eq!(s.shaped(1.0, 0.1), 1.0);
        assert_eq!(s.shaped(0.0, 0.1), 0.0);
        assert_eq!(s.shaped(-0.25, 0.1), -0.25);
        // The fire group of Tricephalos (-50 %) is avoided at any share.
        let fire = id_of(&w, "fire_attack");
        for share in [1.0, 0.4] {
            let f = s
                .scale(&w, tri, share)
                .weight(Hero::Raider, Objective::Damage, fire)
                / w.weight(Hero::Raider, Objective::Damage, fire);
            assert!((f - s.avoid_factor).abs() < 1e-12);
        }
    }

    /// `fits` marks the weak / resisted damage groups and the low / high
    /// status levels, `relic_fit` picks the strongest effect of a relic.
    #[test]
    fn fits_name_what_the_boss_takes_and_resists() {
        let s = set();
        let w = weights();
        let tri = s.get("tricephalos").unwrap();
        let fits = s.fits(&w, tri);
        let holy = id_of(&w, "holy_attack");
        let fire = id_of(&w, "fire_attack");
        let magic = id_of(&w, "magic_attack");
        assert_eq!(fits[&holy].kind, FitKind::Weak);
        assert_eq!(fits[&holy].label, "Holy");
        assert_eq!(fits[&fire].kind, FitKind::Resisted);
        assert!(!fits.contains_key(&magic), "neutral is absent");
        // Pierce +10 alone moves the physical mean by 2.5: below the threshold.
        assert!(!fits.contains_key(&id_of(&w, "physical_attack")));
        // Poison 541 high, bleed 252 medium (absent), sleep 154 low, madness immune.
        assert_eq!(fits[&8110000].kind, FitKind::StatusResisted);
        assert!(!fits.contains_key(&8110100));
        assert_eq!(fits[&8110200].kind, FitKind::StatusLow);
        assert_eq!(fits[&8110200].label, "Sleep");
        assert_eq!(fits[&8690100].kind, FitKind::StatusResisted);
        // The extra element effects follow their group.
        assert_eq!(fits[&8111000].kind, FitKind::Weak);

        let none = relic_fit(&fits, &[magic, 1]);
        assert_eq!(none.kind, FitKind::Neutral);
        assert!(none.labels.is_empty() && none.others.is_empty());
        // Holy +35 % (factor 3.3) outranks fire -50 % and sleep low on one relic.
        let mixed = relic_fit(&fits, &[fire, holy, 8110200, 8111000]);
        assert_eq!(mixed.kind, FitKind::Weak);
        assert_eq!(mixed.labels, ["Holy"]);
        assert!(mixed.others.contains(&(FitKind::Resisted, "Fire".into())));
        assert!(mixed.others.contains(&(FitKind::StatusLow, "Sleep".into())));
        // Alone, the resisted effect names the relic.
        let r = relic_fit(&fits, &[fire]);
        assert_eq!(
            (r.kind, r.labels.as_slice()),
            (FitKind::Resisted, ["Fire".to_string()].as_slice())
        );
    }

    #[test]
    fn immune_statuses_weigh_nothing_and_levels_pick_the_factor() {
        let s = set();
        let w = weights();
        let h = Hero::Wylder;
        let (poison, madness, bleed, frost) = (8110000, 8690100, 8110100, 8110500);
        assert!(w.weight(h, Objective::Damage, poison) > 0.0);
        let tri = s.scale(&w, s.get("tricephalos").unwrap(), 1.0);
        // Poison 541 (high), Bleed 252 (medium), Frostbite 541, Madness immune.
        let f = |sc: &WeightProfile, id| {
            sc.weight(h, Objective::Damage, id) / w.weight(h, Objective::Damage, id)
        };
        let [immune, high, medium, low] = s.status_factors;
        assert_eq!(immune, 0.0);
        assert!((f(&tri, poison) - high).abs() < 1e-12);
        assert!((f(&tri, bleed) - medium).abs() < 1e-12);
        assert!((f(&tri, frost) - high).abs() < 1e-12);
        assert_eq!(tri.weight(h, Objective::Damage, madness), 0.0);
        // The attack bonus that needs a poisoned enemy is dead against a
        // poison-resistant boss and at full value against a weak one.
        let facing_poison = 7260000;
        assert!((f(&tri, facing_poison) - high).abs() < 1e-12);
        let jaw = s.scale(&w, s.get("gaping-jaw").unwrap(), 1.0);
        assert!((f(&jaw, facing_poison) - low).abs() < 1e-12);
        assert!((f(&jaw, poison) - low).abs() < 1e-12, "154 is low");
        assert!((f(&jaw, bleed) - high).abs() < 1e-12, "541 is high");
        assert!(immune < high && high < medium && medium < 1.0 && 1.0 < low);
        assert_eq!(s.level(0), StatusLevel::Immune);
        assert_eq!(s.level(154), StatusLevel::Low);
        assert_eq!(s.level(252), StatusLevel::Medium);
        assert_eq!(s.level(541), StatusLevel::High);
        assert_eq!(s.level(542), StatusLevel::High);
    }

    #[test]
    fn a_neutral_target_changes_no_weight_bit() {
        let mut data = BASE_TOML.to_owned();
        data.push_str(
            "\n[[targets]]\nid = \"flat\"\nname = \"Flat\"\nsubtitle = \"\"\nweakness = []\n\
             status = { poison = 154, rot = 154, bleed = 154, frostbite = 154, sleep = 154, madness = 154 }\n",
        );
        let s = TargetSet::load(&data).unwrap();
        let w = weights();
        let scaled = s.scale(&w, s.get("flat").unwrap(), 1.0);
        for h in Hero::ALL {
            for o in [
                Objective::Damage,
                Objective::Survivability,
                Objective::Support,
            ] {
                // Status effects are left out: 154 is a low resistance, which
                // the status factors reward.
                for id in w
                    .effects_of_category("holy_attack")
                    .into_iter()
                    .chain([8111000, 7120300])
                {
                    assert_eq!(
                        scaled.weight(h, o, id).to_bits(),
                        w.weight(h, o, id).to_bits()
                    );
                }
            }
        }
    }

    /// `NR_SAVE=... NR_GAME_DIR=... cargo test -p nr-core target::tests::real_data -- --nocapture`
    #[test]
    fn real_data_top_damage_build_per_target() {
        use crate::gamedata::regulation::Regulation;
        use crate::gamedata::speffect::EffectValues;
        use crate::optimise::{Build, Optimiser};
        use crate::save::container::Container;
        use crate::save::profile::Profile;
        let (Some(save), Some(game)) =
            (std::env::var_os("NR_SAVE"), std::env::var_os("NR_GAME_DIR"))
        else {
            eprintln!("NR_SAVE / NR_GAME_DIR not set, skipping");
            return;
        };
        let reg = Regulation::open(std::path::Path::new(&game).join("regulation.bin")).unwrap();
        let container = Container::from_bytes(std::fs::read(&save).unwrap()).unwrap();
        let profile = Profile::parse(container.entry(0).unwrap()).unwrap();
        let values = EffectValues::build(&reg);
        let s = set();
        let base = weights();
        let top = |w: &WeightProfile, hero: Hero| -> Build {
            Optimiser::new(&profile, &reg, w)
                .with_values(values.as_fn())
                .with_rates(values.rate_fn())
                .optimise(hero, Objective::Damage)
                .remove(0)
        };
        let describe = |b: &Build| {
            let relics: Vec<u32> = b.slots.iter().flatten().map(|p| p.relic_type).collect();
            format!(
                "vessel {} score {:.3} relic types {relics:?}",
                b.vessel_id, b.score
            )
        };
        let mut differing = 0;
        for hero in Hero::ALL {
            let none = top(&base, hero);
            let tri = top(&s.scale(&base, s.get("tricephalos").unwrap(), 1.0), hero);
            let jaw = top(&s.scale(&base, s.get("gaping-jaw").unwrap(), 1.0), hero);
            eprintln!(
                "{hero:?}\n  none        {}\n  tricephalos {}\n  gaping-jaw  {}",
                describe(&none),
                describe(&tri),
                describe(&jaw)
            );
            if tri.handles() != jaw.handles() || (tri.score - jaw.score).abs() > 1e-9 {
                differing += 1;
            }
            // A target never makes the unscaled optimiser output change.
            assert_eq!(none, top(&base, hero));
        }
        assert!(
            differing > 0,
            "two opposite targets give the same top build for every hero"
        );
    }

    #[test]
    fn rejects_bad_files() {
        let bad = |text: &str| TargetSet::load(text).unwrap_err().to_string();
        assert!(bad(&BASE_TOML.replace("version = 1", "version = 2")).contains("version"));
        let dup = format!(
            "{BASE_TOML}\n{}",
            &BASE_TOML[BASE_TOML.find("[[targets]]").unwrap()..]
        );
        assert!(bad(&dup).contains("duplicate"));
        assert!(bad(&BASE_TOML.replace("high = 0.15", "high = -1.0")).contains("status_factors"));
        assert!(bad(&BASE_TOML.replace("exponent = 4.0", "exponent = 0.0")).contains("exponent"));
        assert!(bad(&BASE_TOML.replace("floor = 0.2", "floor = 1.5")).contains("floor"));
        assert!(bad(&BASE_TOML.replace("cap = 3.5", "cap = 0.5")).contains("cap"));
        assert!(
            bad(&BASE_TOML.replace("avoid_factor = -0.25", "avoid_factor = 0.5"))
                .contains("avoid_factor")
        );
        assert!(bad(&BASE_TOML.replace("rot = 252, bleed = 252", "bleed = 252")).contains("Rot"));
    }
}
