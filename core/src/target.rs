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
//!   `[scaling]` exponent (2) amplifies it, because a typed effect has to
//!   outweigh the generic and physical effects that dominate the weights
//!   (`+35 %` -> `1.82`, `-50 %` -> `0.25`), and floor / cap bound it;
//! * a status multiplies the weight of its buildup effects by the factor of the
//!   boss' resistance level (immune, high, medium, low);
//! * only [`Objective::Damage`] is scaled: the chart has nothing on what the
//!   boss deals, so Survivability and Support (and Exploration) stay general
//!   purpose.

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
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDamageGroup {
    types: Vec<DamageType>,
    categories: Vec<String>,
    #[serde(default)]
    effects: Vec<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStatusGroup {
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

/// A damage type group of the data file.
#[derive(Debug, Clone, PartialEq)]
pub struct DamageGroup {
    /// Group name (`physical`, `magic`, ...).
    pub name: String,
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
    /// Damage type groups, in file order of their names.
    pub damage_groups: Vec<DamageGroup>,
    /// Effect ids per status.
    pub status_effects: BTreeMap<Status, Vec<u32>>,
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
        if factors.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err(TargetError::Range(
                "status_factors must be finite and >= 0".into(),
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
            damage_groups: raw
                .damage
                .into_iter()
                .map(|(name, g)| DamageGroup {
                    name,
                    types: g.types,
                    categories: g.categories,
                    effects: g.effects,
                })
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

    /// Multiplier of every effect id the target changes, against `weights`
    /// (which supplies the effect ids of the damage categories). Effects with
    /// a factor of exactly 1 are included; others are absent.
    pub fn factors(&self, weights: &WeightProfile, target: &Target) -> HashMap<u32, f64> {
        let mut out = HashMap::new();
        for group in &self.damage_groups {
            let factor = self.damage_factor(group, target);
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
            let factor = self.status_factor(self.level(resistance));
            for id in ids {
                out.insert(*id, factor);
            }
        }
        out
    }

    /// `weights` re-scored against `target`: a modified copy, the input is
    /// untouched. Only the Damage objective changes.
    pub fn scale(&self, weights: &WeightProfile, target: &Target) -> WeightProfile {
        weights.with_factors(Objective::Damage, self.factors(weights, target))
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
        let scaled = s.scale(&w, tri);
        let holy = id_of(&w, "holy_attack");
        let fire = id_of(&w, "fire_attack");
        let magic = id_of(&w, "magic_attack");
        let h = Hero::Raider;
        let base = |id| w.weight(h, Objective::Damage, id);
        let now = |id| scaled.weight(h, Objective::Damage, id);
        // Curve: clamp((1 + m / 100) ^ exponent, floor, cap).
        let curve = |m: f64| (1.0 + m / 100.0).powf(s.exponent).clamp(s.floor, s.cap);
        assert_eq!(now(holy), base(holy) * curve(35.0));
        assert_eq!(now(fire), base(fire) * s.floor, "-50 % hits the floor");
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
            let scaled = s.scale(&w, s.get(id).unwrap());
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
        let scaled = s.scale(&w, s.get("tricephalos").unwrap());
        let h = Hero::Raider;
        let f = |id| scaled.weight(h, Objective::Damage, id) / w.weight(h, Objective::Damage, id);
        // Add Holy / Fire to the weapon, starting armament, charge-attack follow-ups.
        assert!(f(8111000) > 1.0 && f(7120300) > 1.0 && f(8610600) > 1.0);
        assert!(f(8110700) < 1.0 && f(7120100) < 1.0 && f(8610400) < 1.0);
        assert!((f(8110800) - 1.0).abs() < 1e-12, "magic is neutral");
    }

    #[test]
    fn other_objectives_and_the_input_profile_are_untouched() {
        let s = set();
        let w = weights();
        let scaled = s.scale(&w, s.get("sentient-pest").unwrap());
        let holy = id_of(&w, "holy_attack");
        for h in Hero::ALL {
            for o in [Objective::Survivability, Objective::Support] {
                for id in [holy, id_of(&w, "fire_attack"), 8110000] {
                    assert_eq!(
                        scaled.weight(h, o, id).to_bits(),
                        w.weight(h, o, id).to_bits()
                    );
                }
            }
        }
        assert_eq!(
            w.weight(Hero::Wylder, Objective::Damage, holy).to_bits(),
            weights()
                .weight(Hero::Wylder, Objective::Damage, holy)
                .to_bits()
        );
    }

    #[test]
    fn immune_statuses_weigh_nothing_and_levels_pick_the_factor() {
        let s = set();
        let w = weights();
        let h = Hero::Wylder;
        let (poison, madness, bleed, frost) = (8110000, 8690100, 8110100, 8110500);
        assert!(w.weight(h, Objective::Damage, poison) > 0.0);
        let tri = s.scale(&w, s.get("tricephalos").unwrap());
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
        let jaw = s.scale(&w, s.get("gaping-jaw").unwrap());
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
        let scaled = s.scale(&w, s.get("flat").unwrap());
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
            let tri = top(&s.scale(&base, s.get("tricephalos").unwrap()), hero);
            let jaw = top(&s.scale(&base, s.get("gaping-jaw").unwrap()), hero);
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
        assert!(
            bad(&BASE_TOML.replace("immune = 0.0", "immune = -1.0")).contains("status_factors")
        );
        assert!(bad(&BASE_TOML.replace("exponent = 4.0", "exponent = 0.0")).contains("exponent"));
        assert!(bad(&BASE_TOML.replace("floor = 0.2", "floor = 1.5")).contains("floor"));
        assert!(bad(&BASE_TOML.replace("cap = 3.5", "cap = 0.5")).contains("cap"));
        assert!(bad(&BASE_TOML.replace("rot = 252, bleed = 252", "bleed = 252")).contains("Rot"));
    }
}
