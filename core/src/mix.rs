//! Build mix (ADR 0017): how much of a build should serve each objective.
//!
//! A [`Mix`] holds normalised shares (they sum to 1) over the four
//! objectives. [`WeightProfile::mixed`] turns a profile and a mix into a plain
//! profile whose weights are the linear combination
//! `sum_i share_i x weight_i(effect, hero)`; the optimiser needs no change, it
//! scores that profile under [`CARRIER`]. Stacking acts per effect on the
//! combined weight, unchanged.

use crate::weights::Objective;

/// The objectives, in display order (also the order shares are summed in).
pub const OBJECTIVES: [Objective; 4] = [
    Objective::Damage,
    Objective::Survivability,
    Objective::Support,
    Objective::Exploration,
];

/// The objective under which [`WeightProfile::mixed`] stores the combined
/// weights; pass it to the optimiser together with the mixed profile.
pub const CARRIER: Objective = Objective::Damage;

/// Lower-case key of an objective (`"damage"`).
pub fn objective_key(objective: Objective) -> &'static str {
    match objective {
        Objective::Damage => "damage",
        Objective::Survivability => "survivability",
        Objective::Support => "support",
        Objective::Exploration => "exploration",
    }
}

/// Objective for a key, case-insensitive.
pub fn objective_from_key(key: &str) -> Option<Objective> {
    OBJECTIVES
        .into_iter()
        .find(|&o| objective_key(o).eq_ignore_ascii_case(key))
}

/// Why a mix was rejected.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum MixError {
    /// The text is not `objective:percent,...`.
    #[error("`{0}` is not `objective:percent`")]
    Syntax(String),
    /// An objective name that is not one of the four.
    #[error("`{0}` is not an objective (damage, survivability, support, exploration)")]
    UnknownObjective(String),
    /// An objective listed twice.
    #[error("objective `{0}` is listed twice")]
    Duplicate(&'static str),
    /// A percentage outside 0..=100 or not a number.
    #[error("the percentage of `{0}` must be a number from 0 to 100")]
    Range(&'static str),
    /// Every objective is 0 or absent.
    #[error("at least one objective must be above 0")]
    Empty,
}

/// Normalised shares of the four objectives, in [`OBJECTIVES`] order. They are
/// non-negative, at least one is positive and they sum to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mix {
    shares: [f64; 4],
}

impl Mix {
    /// A mix of one objective only (share exactly 1).
    pub fn single(objective: Objective) -> Mix {
        let mut shares = [0.0; 4];
        shares[index(objective)] = 1.0;
        Mix { shares }
    }

    /// A mix from percentages (any scale: they are divided by their sum).
    /// Each must be finite and within 0..=100, at least one above 0.
    pub fn from_percentages(entries: &[(Objective, f64)]) -> Result<Mix, MixError> {
        let mut raw = [None::<f64>; 4];
        for &(objective, v) in entries {
            let name = objective_key(objective);
            if !(v.is_finite() && (0.0..=100.0).contains(&v)) {
                return Err(MixError::Range(name));
            }
            if raw[index(objective)].replace(v).is_some() {
                return Err(MixError::Duplicate(name));
            }
        }
        let sum: f64 = raw.iter().flatten().sum();
        if sum <= 0.0 {
            return Err(MixError::Empty);
        }
        let mut shares = [0.0; 4];
        for (share, v) in shares.iter_mut().zip(raw) {
            *share = v.unwrap_or(0.0) / sum;
        }
        Ok(Mix { shares })
    }

    /// Parses `damage:40,survivability:20,support:20,exploration:20`.
    pub fn parse(text: &str) -> Result<Mix, MixError> {
        let mut entries = Vec::new();
        for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (name, value) = part
                .split_once(':')
                .ok_or_else(|| MixError::Syntax(part.to_owned()))?;
            let objective = objective_from_key(name.trim())
                .ok_or_else(|| MixError::UnknownObjective(name.trim().to_owned()))?;
            let value: f64 = value
                .trim()
                .parse()
                .map_err(|_| MixError::Range(objective_key(objective)))?;
            entries.push((objective, value));
        }
        Mix::from_percentages(&entries)
    }

    /// Share of `objective`, 0 when off.
    pub fn share(&self, objective: Objective) -> f64 {
        self.shares[index(objective)]
    }

    /// The objectives with a positive share, in [`OBJECTIVES`] order.
    pub fn active(&self) -> Vec<(Objective, f64)> {
        OBJECTIVES
            .into_iter()
            .map(|o| (o, self.share(o)))
            .filter(|&(_, s)| s > 0.0)
            .collect()
    }

    /// The only active objective, if there is exactly one.
    pub fn only(&self) -> Option<Objective> {
        match self.active().as_slice() {
            [(o, _)] => Some(*o),
            _ => None,
        }
    }

    /// Hashable identity of the normalised shares.
    pub fn key(&self) -> [u64; 4] {
        self.shares.map(f64::to_bits)
    }
}

fn index(objective: Objective) -> usize {
    OBJECTIVES
        .iter()
        .position(|&o| o == objective)
        .expect("every objective is listed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::TargetSet;
    use crate::weights::{Hero, WeightProfile};

    const BASE: &str = r#"
version = 1
[effects]
1 = "atk"
2 = "atk"
3 = "hp"
[scale]
2 = 2.0
[default.damage]
categories = { atk = 4.0 }
effects = { 9 = 1.5 }
[default.survivability]
categories = { hp = 6.0, atk = 1.0 }
[default.support]
effects = { 1 = 3.0 }
[heroes.wylder.damage]
effects = { 3 = -2.0 }
"#;

    fn profile() -> WeightProfile {
        WeightProfile::load(BASE, None, None).unwrap().0
    }

    #[test]
    fn parses_and_normalises() {
        let m = Mix::parse("damage:40,survivability:20,support:20,exploration:20").unwrap();
        assert_eq!(m.share(Objective::Damage), 0.4);
        assert!((OBJECTIVES.iter().map(|&o| m.share(o)).sum::<f64>() - 1.0).abs() < 1e-12);
        // Any scale gives the same shares; zero and absent are off.
        let a = Mix::parse("damage:2,support:3").unwrap();
        let b = Mix::parse("support:60,damage:40,exploration:0").unwrap();
        assert_eq!(a.key(), b.key());
        assert_eq!(a.active().len(), 2);
        assert_eq!(
            Mix::parse("damage:100").unwrap().only(),
            Some(Objective::Damage)
        );
        assert_eq!(
            Mix::parse("damage:100").unwrap(),
            Mix::single(Objective::Damage)
        );
        assert_eq!(a.only(), None);
    }

    #[test]
    fn rejects_invalid_mixes() {
        for bad in [
            "",
            "damage:0",
            "damage:0,support:0",
            "damage",
            "tank:50",
            "damage:101",
            "damage:-1",
            "damage:x",
            "damage:NaN",
            "damage:inf",
            "damage:10,damage:20",
        ] {
            assert!(Mix::parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(Mix::parse("damage:0"), Err(MixError::Empty));
        assert_eq!(
            Mix::parse("damage:10,damage:20"),
            Err(MixError::Duplicate("damage"))
        );
    }

    #[test]
    fn a_single_objective_gives_its_exact_weights() {
        let p = profile();
        for hero in Hero::ALL {
            for objective in OBJECTIVES {
                let m = p.mixed(hero, &Mix::single(objective));
                for id in [1, 2, 3, 9, 77] {
                    assert_eq!(
                        m.weight(hero, CARRIER, id).to_bits(),
                        p.weight(hero, objective, id).to_bits(),
                        "{hero:?} {objective:?} {id}"
                    );
                }
            }
        }
    }

    #[test]
    fn two_objectives_are_the_linear_combination() {
        let p = profile();
        let mix = Mix::parse("damage:25,survivability:75").unwrap();
        let m = p.mixed(Hero::Wylder, &mix);
        for id in [1, 2, 3, 9] {
            let want = 0.25 * p.weight(Hero::Wylder, Objective::Damage, id)
                + 0.75 * p.weight(Hero::Wylder, Objective::Survivability, id);
            assert_eq!(m.weight(Hero::Wylder, CARRIER, id), want, "{id}");
        }
        // Effect 2 reaches both objectives through the `atk` category, scaled x2.
        assert_eq!(m.weight(Hero::Wylder, CARRIER, 2), 0.25 * 8.0 + 0.75 * 2.0);
        // Another hero's own entry is not mixed in.
        assert_eq!(m.weight(Hero::Guardian, CARRIER, 3), 0.0);
        assert_eq!(m.weight(Hero::Wylder, CARRIER, 3), 0.25 * -2.0 + 0.75 * 6.0);
    }

    #[test]
    fn the_target_scales_every_component_of_the_mix() {
        let base = WeightProfile::builtin(None).unwrap().0;
        let set = TargetSet::builtin();
        let mix = Mix::parse("damage:50,survivability:50").unwrap();
        let hero = Hero::Wylder;
        let m_plain = base.mixed(hero, &mix);
        let mut changed = 0;
        for target in &set.targets {
            let scaled = set.scale(&base, target, mix.share(Objective::Damage));
            let m_scaled = scaled.mixed(hero, &mix);
            for group in &set.damage_groups {
                for id in group
                    .categories
                    .iter()
                    .flat_map(|c| base.effects_of_category(c))
                {
                    let d0 = base.weight(hero, Objective::Damage, id);
                    let d1 = scaled.weight(hero, Objective::Damage, id);
                    let s0 = base.weight(hero, Objective::Survivability, id);
                    let s1 = scaled.weight(hero, Objective::Survivability, id);
                    assert_eq!(m_plain.weight(hero, CARRIER, id), 0.5 * d0 + 0.5 * s0);
                    assert_eq!(m_scaled.weight(hero, CARRIER, id), 0.5 * d1 + 0.5 * s1);
                    // One factor for both objectives: a boss resists whatever
                    // the build is for.
                    if d0 != 0.0 && s0 != 0.0 {
                        assert!((d1 / d0 - s1 / s0).abs() < 1e-12);
                    }
                    changed += usize::from(d0 != d1);
                }
            }
        }
        assert!(changed > 0, "some target changes some damage weight");
    }
}
