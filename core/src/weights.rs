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

use crate::mix::{CARRIER, Mix};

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
    /// Maximise exploration value: Evergaol and great-enemy rewards, runes and
    /// loot, stamina and poise while exploring, starting items (ADR 0013).
    Exploration,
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
    /// Per-objective multipliers of the final weight of an effect, see
    /// [`WeightProfile::with_factors`]. Empty for every profile that was not
    /// derived from a target.
    factors: HashMap<Objective, HashMap<u32, f64>>,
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
        let weight = self.table_weight(hero, objective, effect_id);
        match self.factors.get(&objective).and_then(|f| f.get(&effect_id)) {
            Some(factor) => weight * factor,
            None => weight,
        }
    }

    fn table_weight(&self, hero: Hero, objective: Objective, effect_id: u32) -> f64 {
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

impl WeightProfile {
    /// A copy whose [`weight`](Self::weight) for `objective` is multiplied by
    /// `factors[effect id]` (an effect without an entry keeps its weight).
    /// Factors given earlier for the same effect and objective are replaced.
    /// [`origin`](Self::origin) and [`category_weight`](Self::category_weight)
    /// still report the unscaled tables.
    pub fn with_factors(&self, objective: Objective, factors: HashMap<u32, f64>) -> WeightProfile {
        let mut copy = self.clone();
        copy.factors.insert(objective, factors);
        copy
    }

    /// Effect ids the profile assigns to `category`, ascending.
    pub fn effects_of_category(&self, category: &str) -> Vec<u32> {
        let mut ids: Vec<u32> = self
            .category_of
            .iter()
            .filter(|(_, c)| c.as_str() == category)
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        ids
    }
}

impl WeightProfile {
    /// A profile for `hero` whose weights, under [`CARRIER`], are the linear
    /// combination of the active objectives' weights by their shares. Every
    /// factor already attached to `self` (a Nightlord target, see
    /// `target::TargetSet::scale`) is applied before mixing. Only `hero`'s
    /// weights are filled in; a mix of one objective at share 1 gives exactly
    /// that objective's weights.
    pub fn mixed(&self, hero: Hero, mix: &Mix) -> WeightProfile {
        let active = mix.active();
        let mut ids: HashSet<u32> = self.category_of.keys().copied().collect();
        for table in self.default.values() {
            ids.extend(table.effects.keys());
        }
        for ((h, _), table) in &self.heroes {
            if *h == hero {
                ids.extend(table.effects.keys());
            }
        }
        let mut table = Table::default();
        for id in ids {
            let mut combined = 0.0;
            for &(objective, share) in &active {
                combined += share * self.weight(hero, objective, id);
            }
            if combined != 0.0 {
                table.effects.insert(id, combined);
            }
        }
        let mut out = WeightProfile::default();
        out.heroes.insert((hero, CARRIER), table);
        out
    }
}

/// Where the weight of an effect comes from, see [`WeightProfile::origin`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// A per-effect weight (hero or default table) decides.
    Effect,
    /// The weight of this category decides (hero or default table).
    Category(String),
    /// Nothing weights it: it counts 0. Carries its category, when it has one.
    Unweighted(Option<String>),
}

/// Which table of the weight file an edit targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WeightKind {
    /// `categories`: key is a category name.
    Category,
    /// `effects`: key is an effect id.
    Effect,
}

impl WeightKind {
    fn table(self) -> &'static str {
        match self {
            WeightKind::Category => "categories",
            WeightKind::Effect => "effects",
        }
    }
}

impl WeightProfile {
    /// Category of an effect, if the profile assigns one.
    pub fn category_of(&self, effect_id: u32) -> Option<&str> {
        self.category_of.get(&effect_id).map(String::as_str)
    }

    /// Whether `name` is a category the profile knows (assigned to an effect or
    /// weighted in a table).
    pub fn has_category(&self, name: &str) -> bool {
        self.category_of.values().any(|c| c == name)
            || self
                .default
                .values()
                .chain(self.heroes.values())
                .any(|t| t.categories.contains_key(name))
    }

    /// Weight of a category for `hero` and `objective`: the hero table, then
    /// the default table, then 0. Effect scale factors are not applied.
    pub fn category_weight(&self, hero: Hero, objective: Objective, category: &str) -> f64 {
        [
            self.heroes.get(&(hero, objective)),
            self.default.get(&objective),
        ]
        .into_iter()
        .flatten()
        .find_map(|t| t.categories.get(category))
        .copied()
        .unwrap_or(0.0)
    }

    /// Which entry decides the weight of `effect_id`, mirroring the lookup
    /// order of [`WeightProfile::weight`].
    pub fn origin(&self, hero: Hero, objective: Objective, effect_id: u32) -> Origin {
        let category = self.category_of.get(&effect_id);
        let tables = [
            self.heroes.get(&(hero, objective)),
            self.default.get(&objective),
        ];
        for table in tables.into_iter().flatten() {
            if table.effects.contains_key(&effect_id) {
                return Origin::Effect;
            }
            if let Some(c) = category.filter(|c| table.categories.contains_key(*c)) {
                return Origin::Category(c.clone());
            }
        }
        Origin::Unweighted(category.cloned())
    }
}

/// The user override document: parsed TOML that edits touch entry by entry,
/// so unrelated entries survive. Comments and formatting are not preserved;
/// output is deterministic (sorted keys, `version = 1` first).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserOverrides {
    root: toml::Table,
}

impl UserOverrides {
    /// Parses an existing override file (`None` or empty text: no entries).
    /// Validates it as a weight file, so a broken one is an error and is never
    /// silently rewritten.
    pub fn parse(text: Option<&str>) -> Result<Self, WeightsError> {
        let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
            return Ok(Self::default());
        };
        parse(text, "override")?;
        let root = text
            .parse::<toml::Table>()
            .expect("a file that parsed as a weight file is valid TOML");
        Ok(UserOverrides { root })
    }

    fn table(&self, hero: Hero, objective: Objective, kind: WeightKind) -> Option<&toml::Table> {
        self.root
            .get("heroes")?
            .get(hero_key(hero))?
            .get(objective_key(objective))?
            .get(kind.table())?
            .as_table()
    }

    /// The overridden weight of `key` for `hero` and `objective`, if any.
    pub fn get(
        &self,
        hero: Hero,
        objective: Objective,
        kind: WeightKind,
        key: &str,
    ) -> Option<f64> {
        match self.table(hero, objective, kind)?.get(key)? {
            toml::Value::Float(f) => Some(*f),
            toml::Value::Integer(i) => Some(*i as f64),
            _ => None,
        }
    }

    /// Every entry for `hero` and `objective`, categories first, keys sorted.
    pub fn entries(&self, hero: Hero, objective: Objective) -> Vec<(WeightKind, String, f64)> {
        [WeightKind::Category, WeightKind::Effect]
            .into_iter()
            .flat_map(|kind| {
                self.table(hero, objective, kind)
                    .into_iter()
                    .flatten()
                    .filter_map(move |(k, v)| {
                        let w = v.as_float().or_else(|| v.as_integer().map(|i| i as f64))?;
                        Some((kind, k.clone(), w))
                    })
            })
            .collect()
    }

    /// Sets (`Some`) or removes (`None`) the entry under
    /// `[heroes.<hero>.<objective>.<kind>]`, pruning tables that become empty.
    pub fn set(
        &mut self,
        hero: Hero,
        objective: Objective,
        kind: WeightKind,
        key: &str,
        weight: Option<f64>,
    ) {
        fn child<'a>(t: &'a mut toml::Table, name: &str) -> &'a mut toml::Table {
            let v = t
                .entry(name.to_owned())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if !v.is_table() {
                *v = toml::Value::Table(toml::Table::new());
            }
            v.as_table_mut().expect("just made a table")
        }
        let path = [
            "heroes",
            &hero_key(hero),
            &objective_key(objective),
            kind.table(),
        ];
        match weight {
            Some(w) => {
                let mut t = &mut self.root;
                for name in path {
                    t = child(t, name);
                }
                t.insert(key.to_owned(), toml::Value::Float(w));
            }
            None => {
                fn remove(t: &mut toml::Table, path: &[&str], key: &str) {
                    let Some((head, rest)) = path.split_first() else {
                        t.remove(key);
                        return;
                    };
                    let Some(sub) = t.get_mut(*head).and_then(toml::Value::as_table_mut) else {
                        return;
                    };
                    remove(sub, rest, key);
                    if sub.is_empty() {
                        t.remove(*head);
                    }
                }
                remove(&mut self.root, &path, key);
            }
        }
    }

    /// Serialises the document: `version = 1`, then every entry with sorted keys.
    pub fn to_toml(&self) -> String {
        let mut root = self.root.clone();
        root.insert("version".into(), toml::Value::Integer(1));
        toml::to_string(&root).expect("a TOML table serialises")
    }
}

fn hero_key(hero: Hero) -> String {
    format!("{hero:?}").to_ascii_lowercase()
}

fn objective_key(objective: Objective) -> String {
    format!("{objective:?}").to_ascii_lowercase()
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
                Objective::Exploration,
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

    /// Exploration is a profile of its own: Evergaol counters weigh most, and
    /// the fighting objectives keep weighing them as before.
    #[test]
    fn builtin_exploration_profile() {
        let (p, _) = WeightProfile::builtin(None).unwrap();
        assert_eq!(p.category_of(7060000), Some("evergaol"));
        for hero in Hero::ALL {
            let evergaol = p.category_weight(hero, Objective::Exploration, "evergaol");
            assert_eq!(evergaol, 1.0, "{hero:?}");
            for cat in [
                "economy",
                "stamina_recovery",
                "poise",
                "start_item",
                "max_hp",
            ] {
                let w = p.category_weight(hero, Objective::Exploration, cat);
                assert!(w > 0.0 && w < evergaol, "{hero:?} {cat} = {w}");
            }
            // Pure fighting categories do not count while exploring.
            assert_eq!(
                p.category_weight(hero, Objective::Exploration, "attack_generic"),
                0.0
            );
            // The counter keeps its fighting weight (it was `condition_attack`).
            assert!(p.weight(hero, Objective::Damage, 7060000) > 0.3);
            assert!(p.weight(hero, Objective::Exploration, 7060000) > 0.9);
        }
        assert_eq!(objective_key(Objective::Exploration), "exploration");
        let parsed: Objective = toml::Value::String("exploration".into())
            .try_into()
            .unwrap();
        assert_eq!(parsed, Objective::Exploration);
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
                    Objective::Exploration,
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
                    Objective::Exploration,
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

    #[test]
    fn origin_follows_lookup_order() {
        let p = load(None);
        let d = Objective::Damage;
        assert_eq!(
            p.origin(Hero::Wylder, d, 100),
            Origin::Category("atk".into())
        );
        assert_eq!(p.origin(Hero::Wylder, d, 200), Origin::Effect);
        assert_eq!(p.origin(Hero::Wylder, d, 999), Origin::Unweighted(None));
        assert_eq!(
            p.origin(Hero::Wylder, Objective::Support, 100),
            Origin::Unweighted(Some("atk".into()))
        );
        assert_eq!(p.category_of(100), Some("atk"));
        assert!(p.has_category("atk") && !p.has_category("nope"));
        assert_eq!(p.category_weight(Hero::Raider, d, "atk"), 1.0);
        assert_eq!(p.category_weight(Hero::Wylder, d, "atk"), 2.0);
        assert_eq!(p.category_weight(Hero::Wylder, d, "def"), 0.0);
    }

    #[test]
    fn overrides_round_trip_and_keep_unrelated_entries() {
        let existing = "version = 1\n[effects]\n300 = \"atk\"\n[default.damage.effects]\n100 = 5\n";
        let mut o = UserOverrides::parse(Some(existing)).unwrap();
        let (h, d) = (Hero::Wylder, Objective::Damage);
        o.set(h, d, WeightKind::Category, "atk", Some(3.5));
        o.set(h, d, WeightKind::Effect, "200", Some(-1.0));
        o.set(
            Hero::Raider,
            Objective::Support,
            WeightKind::Effect,
            "7",
            Some(2.0),
        );
        let text = o.to_toml();
        assert!(text.starts_with("version = 1\n"), "{text}");
        assert_eq!(text, UserOverrides::parse(Some(&text)).unwrap().to_toml());
        let p = WeightProfile::load(BASE, Some(&text), None).unwrap().0;
        assert_eq!(p.weight(h, d, 100), 3.5); // new hero category beats default effect
        assert_eq!(p.weight(h, d, 200), -1.0);
        assert_eq!(p.weight(Hero::Raider, d, 100), 5.0); // unrelated entry kept
        assert_eq!(p.category_of(300), Some("atk")); // unrelated table kept
        assert_eq!(o.get(h, d, WeightKind::Category, "atk"), Some(3.5));
        assert_eq!(
            o.entries(h, d),
            [
                (WeightKind::Category, "atk".to_owned(), 3.5),
                (WeightKind::Effect, "200".to_owned(), -1.0)
            ]
        );
        // Removal prunes empty tables and leaves the rest alone.
        o.set(
            Hero::Raider,
            Objective::Support,
            WeightKind::Effect,
            "7",
            None,
        );
        o.set(h, d, WeightKind::Effect, "200", None);
        o.set(h, d, WeightKind::Category, "atk", None);
        assert_eq!(
            o.to_toml(),
            UserOverrides::parse(Some(existing)).unwrap().to_toml()
        );
        assert!(!o.to_toml().contains("heroes"));
    }

    #[test]
    fn overrides_output_is_sorted_and_broken_files_are_refused() {
        let mut a = UserOverrides::default();
        let mut b = UserOverrides::default();
        for k in ["9", "10", "2"] {
            a.set(
                Hero::Wylder,
                Objective::Damage,
                WeightKind::Effect,
                k,
                Some(1.0),
            );
        }
        for k in ["2", "10", "9"] {
            b.set(
                Hero::Wylder,
                Objective::Damage,
                WeightKind::Effect,
                k,
                Some(1.0),
            );
        }
        assert_eq!(a.to_toml(), b.to_toml());
        let text = a.to_toml();
        let at = |k: &str| text.find(&format!("\n{k} = 1.0")).unwrap();
        assert!(at("10") < at("2") && at("2") < at("9"), "{text}");
        assert!(UserOverrides::parse(Some("[default.damage")).is_err());
        assert!(UserOverrides::parse(Some("version = 7")).is_err());
        assert_eq!(
            UserOverrides::parse(Some("  ")).unwrap(),
            UserOverrides::default()
        );
    }
}
