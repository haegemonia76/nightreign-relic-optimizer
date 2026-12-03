//! Weight profiles: weight of an effect per hero and objective, loaded from a
//! versioned base TOML with an optional user override merged on top.
//!
//! Format (see `CONTEXT.md`, "Weight profile", and `data/weights/base.toml`):
//! `[effects]` maps effect id to category; `[default.<objective>]` and
//! `[heroes.<hero>.<objective>]` hold `effects` (id -> weight) and
//! `categories` (name -> weight) tables. An optional `[scale]` table maps an
//! effect id to a factor (its tier) applied to weights found through the
//! effect's category.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Deserialize;

/// Base profile shipped with the application.
pub const BASE_TOML: &str = include_str!("../data/weights/base.toml");

/// What a build is optimised for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Objective {
    /// Maximise damage output.
    Damage,
    /// Maximise survivability.
    Survivability,
    /// Maximise support value.
    Support,
}

/// A playable Nightfarer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Hero {
    /// `hero_type` 1.
    Wylder,
    /// `hero_type` 2.
    Guardian,
    /// `hero_type` 3.
    Ironeye,
    /// `hero_type` 4.
    Duchess,
    /// `hero_type` 5.
    Raider,
    /// `hero_type` 6.
    Revenant,
    /// `hero_type` 7.
    Recluse,
    /// `hero_type` 8.
    Executor,
    /// `hero_type` 9.
    Scholar,
    /// `hero_type` 10.
    Undertaker,
}

impl Hero {
    /// All heroes in `hero_type` order.
    pub const ALL: [Hero; 10] = [
        Hero::Wylder,
        Hero::Guardian,
        Hero::Ironeye,
        Hero::Duchess,
        Hero::Raider,
        Hero::Revenant,
        Hero::Recluse,
        Hero::Executor,
        Hero::Scholar,
        Hero::Undertaker,
    ];

    /// The `hero_type` id stored in saves (1-10).
    pub fn hero_type(self) -> u8 {
        self as u8 + 1
    }

    /// Hero for a save `hero_type` id, if in 1-10.
    pub fn from_hero_type(id: u8) -> Option<Hero> {
        Self::ALL.get(usize::from(id).checked_sub(1)?).copied()
    }
}

/// Non-fatal problem found while loading a profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// An effect id is not in the set of ids known to the game data.
    UnknownEffect {
        /// Which input mentioned it ("base" or "override").
        source: &'static str,
        /// The effect id.
        id: u32,
    },
    /// A key that should be an effect id (u32) is not; the entry is ignored.
    InvalidEffectId {
        /// Which input contained it.
        source: &'static str,
        /// The offending key.
        key: String,
    },
}

/// Fatal problem loading a profile.
#[derive(Debug, thiserror::Error)]
pub enum WeightsError {
    /// TOML syntax or schema error, with 1-based location.
    #[error("{source_name}:{line}:{column}: {message}")]
    Parse {
        /// Which input failed ("base" or "override").
        source_name: &'static str,
        /// 1-based line.
        line: usize,
        /// 1-based column.
        column: usize,
        /// Parser message.
        message: String,
    },
    /// `version` is not supported.
    #[error("{source_name}: unsupported weight profile version {found}")]
    Version {
        /// Which input failed.
        source_name: &'static str,
        /// Version found.
        found: u32,
    },
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSet {
    #[serde(default)]
    effects: BTreeMap<String, f64>,
    #[serde(default)]
    categories: BTreeMap<String, f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    version: Option<u32>,
    #[serde(default)]
    effects: BTreeMap<String, String>,
    #[serde(default)]
    scale: BTreeMap<String, f64>,
    #[serde(default)]
    default: BTreeMap<Objective, RawSet>,
    #[serde(default)]
    heroes: BTreeMap<Hero, BTreeMap<Objective, RawSet>>,
}

const SUPPORTED_VERSION: u32 = 1;

#[derive(Debug, Default, Clone)]
struct Table {
    effects: HashMap<u32, f64>,
    categories: HashMap<String, f64>,
}

/// Weights per (hero, objective), merged from base and override files.
#[derive(Debug, Default, Clone)]
pub struct WeightProfile {
    category_of: HashMap<u32, String>,
    scale: HashMap<u32, f64>,
    default: HashMap<Objective, Table>,
    heroes: HashMap<(Hero, Objective), Table>,
}

fn parse(text: &str, source_name: &'static str) -> Result<RawFile, WeightsError> {
    let raw: RawFile = toml::from_str(text).map_err(|e| {
        let offset = e.span().map_or(0, |s| s.start).min(text.len());
        let before = &text[..offset];
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
        WeightsError::Parse {
            source_name,
            line,
            column,
            message: e.message().to_string(),
        }
    })?;
    if let Some(found) = raw.version.filter(|v| *v != SUPPORTED_VERSION) {
        return Err(WeightsError::Version { source_name, found });
    }
    Ok(raw)
}

fn parse_id(
    key: &str,
    source: &'static str,
    known: Option<&HashSet<u32>>,
    warnings: &mut Vec<Warning>,
) -> Option<u32> {
    let Ok(id) = key.parse::<u32>() else {
        warnings.push(Warning::InvalidEffectId {
            source,
            key: key.to_string(),
        });
        return None;
    };
    if known.is_some_and(|k| !k.contains(&id)) {
        warnings.push(Warning::UnknownEffect { source, id });
    }
    Some(id)
}

impl WeightProfile {
    /// Load the shipped base profile.
    pub fn builtin(known: Option<&HashSet<u32>>) -> Result<(Self, Vec<Warning>), WeightsError> {
        Self::load(BASE_TOML, None, known)
    }

    /// Load `base` and merge `user_override` on top (override wins per key).
    ///
    /// `known` is the set of effect ids present in the game data; ids outside
    /// it yield [`Warning::UnknownEffect`] but are kept. `None` skips that check.
    pub fn load(
        base: &str,
        user_override: Option<&str>,
        known: Option<&HashSet<u32>>,
    ) -> Result<(Self, Vec<Warning>), WeightsError> {
        let mut warnings = Vec::new();
        let mut profile = Self::default();
        let raw = parse(base, "base")?;
        profile.merge(raw, "base", known, &mut warnings);
        if let Some(text) = user_override {
            let raw = parse(text, "override")?;
            profile.merge(raw, "override", known, &mut warnings);
        }
        Ok((profile, warnings))
    }

    fn merge(
        &mut self,
        raw: RawFile,
        source: &'static str,
        known: Option<&HashSet<u32>>,
        warnings: &mut Vec<Warning>,
    ) {
        for (key, category) in raw.effects {
            if let Some(id) = parse_id(&key, source, known, warnings) {
                self.category_of.insert(id, category);
            }
        }
        for (key, factor) in raw.scale {
            if let Some(id) = parse_id(&key, source, known, warnings) {
                self.scale.insert(id, factor);
            }
        }
        let mut merge_table = |table: &mut Table, set: RawSet| {
            for (key, w) in set.effects {
                if let Some(id) = parse_id(&key, source, known, warnings) {
                    table.effects.insert(id, w);
                }
            }
            table.categories.extend(set.categories);
        };
        for (objective, set) in raw.default {
            merge_table(self.default.entry(objective).or_default(), set);
        }
        for (hero, objectives) in raw.heroes {
            for (objective, set) in objectives {
                merge_table(self.heroes.entry((hero, objective)).or_default(), set);
            }
        }
    }

    /// Weight of `effect_id` for `hero` and `objective`.
    ///
    /// First hit wins: hero effect, hero category, default effect, default
    /// category, then 0. A weight found through a category is multiplied by the
    /// effect's `[scale]` factor (1 when absent); a per-effect weight is not.
    pub fn weight(&self, hero: Hero, objective: Objective, effect_id: u32) -> f64 {
        let category = self.category_of.get(&effect_id);
        let tables = [
            self.heroes.get(&(hero, objective)),
            self.default.get(&objective),
        ];
        for table in tables.into_iter().flatten() {
            if let Some(w) = table.effects.get(&effect_id) {
                return *w;
            }
            if let Some(w) = category.and_then(|c| table.categories.get(c)) {
                return *w * self.scale.get(&effect_id).copied().unwrap_or(1.0);
            }
        }
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
version = 1
[effects]
100 = "atk"
200 = "def"
[default.damage.categories]
atk = 1.0
[default.damage.effects]
200 = 0.25
[heroes.wylder.damage.categories]
atk = 2.0
"#;

    fn load(over: Option<&str>) -> WeightProfile {
        WeightProfile::load(BASE, over, None).unwrap().0
    }

    #[test]
    fn hero_type_ids() {
        assert_eq!(Hero::Wylder.hero_type(), 1);
        assert_eq!(Hero::Undertaker.hero_type(), 10);
        assert_eq!(Hero::from_hero_type(4), Some(Hero::Duchess));
        assert_eq!(Hero::from_hero_type(0), None);
        assert_eq!(Hero::from_hero_type(11), None);
    }

    #[test]
    fn fallback_order() {
        let p = load(None);
        let d = Objective::Damage;
        assert_eq!(p.weight(Hero::Wylder, d, 100), 2.0); // hero category
        assert_eq!(p.weight(Hero::Raider, d, 100), 1.0); // default category
        assert_eq!(p.weight(Hero::Wylder, d, 200), 0.25); // default effect
        assert_eq!(p.weight(Hero::Wylder, d, 999), 0.0); // nothing
        assert_eq!(p.weight(Hero::Wylder, Objective::Support, 100), 0.0);
    }

    #[test]
    fn override_beats_base() {
        let p = load(Some(
            r#"
[default.damage.effects]
100 = 5.0
[heroes.wylder.damage.effects]
200 = -1.0
[heroes.wylder.damage.categories]
atk = 3.0
"#,
        ));
        let d = Objective::Damage;
        assert_eq!(p.weight(Hero::Raider, d, 100), 5.0);
        assert_eq!(p.weight(Hero::Wylder, d, 200), -1.0);
        // hero effect (none for 100) -> hero category overridden to 3.0
        assert_eq!(p.weight(Hero::Wylder, d, 100), 3.0);
        // untouched base entries survive the merge
        assert_eq!(p.weight(Hero::Raider, d, 200), 0.25);
    }

    #[test]
    fn override_can_recategorise() {
        let p = load(Some("[effects]\n200 = \"atk\"\n[default.damage.effects]\n"));
        // explicit default effect weight for 200 still wins over category
        assert_eq!(p.weight(Hero::Raider, Objective::Damage, 200), 0.25);
    }

    #[test]
    fn unknown_ids_warn() {
        let known: HashSet<u32> = [100].into();
        let (p, w) = WeightProfile::load(
            BASE,
            Some("[default.damage.effects]\n300 = 1.0\nabc = 1.0\n"),
            Some(&known),
        )
        .unwrap();
        assert!(w.contains(&Warning::UnknownEffect {
            source: "base",
            id: 200
        }));
        assert!(w.contains(&Warning::UnknownEffect {
            source: "override",
            id: 300
        }));
        assert!(w.contains(&Warning::InvalidEffectId {
            source: "override",
            key: "abc".into()
        }));
        // unknown ids are kept
        assert_eq!(p.weight(Hero::Raider, Objective::Damage, 300), 1.0);
    }

    #[test]
    fn parse_error_has_location() {
        let err =
            WeightProfile::load(BASE, Some("version = 1\n\n[default.damage\n"), None).unwrap_err();
        match err {
            WeightsError::Parse {
                source_name,
                line,
                column,
                ..
            } => {
                assert_eq!(source_name, "override");
                assert_eq!(line, 3);
                assert!(column >= 1);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn schema_error_has_location() {
        let err = WeightProfile::load(BASE, Some("[heroes.nobody.damage]\n"), None).unwrap_err();
        match err {
            WeightsError::Parse { line, .. } => assert_eq!(line, 1),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn rejects_unknown_version() {
        let err = WeightProfile::load("version = 2\n", None, None).unwrap_err();
        assert!(matches!(err, WeightsError::Version { found: 2, .. }));
    }

    #[test]
    fn scale_multiplies_category_weights_only() {
        let text = r#"
version = 1
[effects]
1 = "atk"
2 = "atk"
[scale]
1 = 3
2 = 3
[default.damage.categories]
atk = 0.5
[heroes.wylder.damage.effects]
2 = 0.25
"#;
        let (p, _) = WeightProfile::load(text, None, None).unwrap();
        assert_eq!(p.weight(Hero::Raider, Objective::Damage, 1), 1.5);
        assert_eq!(p.weight(Hero::Wylder, Objective::Damage, 1), 1.5);
        assert_eq!(p.weight(Hero::Wylder, Objective::Damage, 2), 0.25);
        let (p, _) = WeightProfile::load(text, Some("[scale]\n1 = 2\n"), None).unwrap();
        assert_eq!(p.weight(Hero::Raider, Objective::Damage, 1), 1.0);
    }

    #[test]
    fn builtin_loads_clean() {
        let (p, w) = WeightProfile::builtin(None).unwrap();
        assert!(w.is_empty());
        assert!(!p.category_of.is_empty());
    }

    #[test]
    fn builtin_weights_every_hero_and_objective() {
        let (p, _) = WeightProfile::builtin(None).unwrap();
        for hero in Hero::ALL {
            for objective in [
                Objective::Damage,
                Objective::Survivability,
                Objective::Support,
            ] {
                let positive = p
                    .category_of
                    .keys()
                    .filter(|&&id| p.weight(hero, objective, id) > 0.0)
                    .count();
                assert!(
                    positive > 0,
                    "{hero:?} {objective:?} has no weighted effect"
                );
            }
        }
    }

    /// Normal effects of the game data score >= 0 and curses (debuffs) < 0
    /// for every hero and objective, so no curse falls back to the default.
    #[test]
    fn builtin_curse_categories_are_negative() {
        let (p, _) = WeightProfile::builtin(None).unwrap();
        for (&id, cat) in &p.category_of {
            for hero in Hero::ALL {
                for objective in [
                    Objective::Damage,
                    Objective::Survivability,
                    Objective::Support,
                ] {
                    let w = p.weight(hero, objective, id);
                    if cat.starts_with("curse_") {
                        assert!(w < 0.0, "{id} {cat} {hero:?} {objective:?} = {w}");
                    } else if !cat.starts_with("hero_stat") {
                        assert!(w >= 0.0, "{id} {cat} {hero:?} {objective:?} = {w}");
                    }
                }
            }
        }
    }

    /// Real-data report (skipped unless `NR_SAVE` and `NR_GAME_DIR` are set):
    /// run with `--nocapture` to read the best builds and the coverage.
    #[test]
    fn real_data_report() {
        use crate::gamedata::{regulation::Regulation, texts::Texts};
        use crate::optimise::Optimiser;
        use crate::save::{container::Container, profile::Profile};
        use std::path::Path;

        let (Some(save), Some(game)) =
            (std::env::var_os("NR_SAVE"), std::env::var_os("NR_GAME_DIR"))
        else {
            eprintln!("NR_SAVE / NR_GAME_DIR not set, skipping");
            return;
        };
        let reg = Regulation::open(Path::new(&game).join("regulation.bin")).unwrap();
        let texts = Texts::load(Path::new(&game)).unwrap();
        let container = Container::from_bytes(std::fs::read(&save).unwrap()).unwrap();
        let profile = Profile::parse(container.entry(0).unwrap()).unwrap();
        let (weights, _) = WeightProfile::builtin(None).unwrap();

        let ids: HashSet<u32> = profile
            .relics
            .iter()
            .flat_map(|r| r.effects.iter().chain(&r.curses).flatten().copied())
            .collect();
        let is_weighted = |id: u32| {
            Hero::ALL.iter().any(|&h| {
                [
                    Objective::Damage,
                    Objective::Survivability,
                    Objective::Support,
                ]
                .iter()
                .any(|&o| weights.weight(h, o, id) != 0.0)
            })
        };
        let weighted = ids.iter().filter(|&&id| is_weighted(id)).count();
        for &id in ids.iter().filter(|&&id| !is_weighted(id)) {
            let name = reg
                .effect(id as i32)
                .and_then(|e| texts.effect_name(e.attach_text_id))
                .unwrap_or("?");
            eprintln!(
                "unweighted: {id} {}",
                name.split_whitespace().collect::<Vec<_>>().join(" ")
            );
        }
        let other = ids
            .iter()
            .filter(|id| weights.category_of.get(id).is_none_or(|c| c == "other"))
            .count();
        eprintln!(
            "coverage: {weighted}/{} distinct effect ids weighted, {other} in `other`/unlisted",
            ids.len()
        );
        assert!(weighted * 10 >= ids.len() * 9, "coverage below 90%");

        let opt = Optimiser::new(&profile, &reg, &weights);
        for hero in Hero::ALL {
            for (objective, builds) in opt.optimise_all(hero) {
                let Some(best) = builds.first() else { continue };
                eprintln!(
                    "{hero:?} {objective:?}: vessel {} score {:.2}",
                    best.vessel_id, best.score
                );
                for placed in best.slots.iter().flatten() {
                    let names: Vec<String> = placed
                        .effects
                        .iter()
                        .map(|c| {
                            let name = reg
                                .effect(c.effect_id as i32)
                                .and_then(|e| texts.effect_name(e.attach_text_id))
                                .unwrap_or("?");
                            let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
                            format!("{}{name}", if c.curse { "[curse] " } else { "" })
                        })
                        .collect();
                    eprintln!("    {}", names.join("; "));
                }
            }
        }
    }
}
