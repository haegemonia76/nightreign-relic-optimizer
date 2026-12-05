//! Weight tuning: which categories and effects drive the shown builds, and
//! edits of the user override file (`weights.toml`) with a live reload.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use nr_core::mix::Mix;
use nr_core::optimise::Build;
use nr_core::weights::{
    BASE_TOML, Hero, Objective, Origin, UserOverrides, WeightKind, WeightProfile, WeightsError,
};
use serde_json::{Value, json};

use crate::api::{
    ApiError, AppState, DEFAULT_COUNT, GameData, hero_key, mix_json, objective_key, parse_hero,
    parse_objective,
};

/// Largest accepted weight magnitude.
pub const MAX_WEIGHT: f64 = 1000.0;

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::new(400, "bad_request", message)
}

fn kind_key(kind: WeightKind) -> &'static str {
    match kind {
        WeightKind::Category => "category",
        WeightKind::Effect => "effect",
    }
}

/// Writes `text` to `path` through a temp file in the same directory and a
/// rename, creating missing directories. The temp file is removed on failure.
fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    if let Some(dir) = dir {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = Path::new(&tmp);
    let result = (|| {
        let mut file = fs::File::create(tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[derive(Default)]
struct Row {
    contribution: f64,
    uses: usize,
    effects: BTreeMap<u32, String>,
}

/// Rows for the categories and category-less effects behind `builds`, biggest
/// absolute contribution first. A row is a category when the weight of its
/// effects is decided by (or can be set through) a category, else an effect.
#[allow(clippy::too_many_arguments)]
fn contribution_rows(
    builds: &[Build],
    weights: &WeightProfile,
    base: &WeightProfile,
    overrides: &UserOverrides,
    hero: Hero,
    objective: Objective,
    name: &dyn Fn(u32) -> String,
) -> Vec<Value> {
    let mut rows: BTreeMap<(WeightKind, String), Row> = BTreeMap::new();
    let effects = builds
        .iter()
        .flat_map(|b| b.slots.iter().flatten())
        .flat_map(|r| &r.effects);
    for e in effects {
        let id = e.effect_id;
        let target = match weights.origin(hero, objective, id) {
            Origin::Category(c) | Origin::Unweighted(Some(c)) => (WeightKind::Category, c),
            Origin::Effect | Origin::Unweighted(None) => (WeightKind::Effect, id.to_string()),
        };
        let row = rows.entry(target).or_default();
        row.contribution += e.counted;
        row.uses += 1;
        row.effects.entry(id).or_insert_with(|| name(id));
    }
    // Overridden entries stay listed, even when no shown build uses them any
    // more (a category set to 0 would otherwise vanish and could not be reset).
    for (kind, key, _) in overrides.entries(hero, objective) {
        let Some(id) = (match kind {
            WeightKind::Category => Some(0),
            WeightKind::Effect => key.parse::<u32>().ok(),
        }) else {
            continue;
        };
        let row = rows.entry((kind, key)).or_default();
        if kind == WeightKind::Effect {
            row.effects.entry(id).or_insert_with(|| name(id));
        }
    }
    let mut out: Vec<_> = rows.into_iter().collect();
    out.sort_by(|a, b| {
        b.1.contribution
            .abs()
            .total_cmp(&a.1.contribution.abs())
            .then_with(|| a.0.cmp(&b.0))
    });
    out.into_iter()
        .map(|((kind, key), row)| {
            let (weight, base_weight, label) = match kind {
                WeightKind::Category => (
                    weights.category_weight(hero, objective, &key),
                    base.category_weight(hero, objective, &key),
                    key.clone(),
                ),
                WeightKind::Effect => {
                    let id: u32 = key.parse().expect("effect keys are ids");
                    (
                        weights.weight(hero, objective, id),
                        base.weight(hero, objective, id),
                        row.effects.get(&id).cloned().unwrap_or_default(),
                    )
                }
            };
            let effects: Vec<Value> = row
                .effects
                .iter()
                .map(|(id, name)| json!({"effect_id": id, "name": name}))
                .collect();
            json!({
                "kind": kind_key(kind),
                "key": key,
                "label": label,
                "weight": weight,
                "base_weight": base_weight,
                "overridden": overrides.get(hero, objective, kind, &key).is_some(),
                "contribution": row.contribution,
                "uses": row.uses,
                "effects": effects,
            })
        })
        .collect()
}

fn weights_error(path: &Path, e: &WeightsError) -> ApiError {
    ApiError::new(
        409,
        "weights_file_invalid",
        format!("{} cannot be edited until it is fixed: {e}", path.display()),
    )
}

impl AppState {
    fn override_path(&self) -> Result<&Path, ApiError> {
        self.weights_info.path.as_deref().ok_or_else(|| {
            ApiError::new(
                409,
                "no_weights_path",
                "no config directory was found, so there is no override file; start with --weights FILE",
            )
        })
    }

    /// Reads and parses the override file; a missing file has no entries.
    fn read_overrides(&self) -> Result<UserOverrides, ApiError> {
        let path = self.override_path()?;
        let text = match fs::read_to_string(path) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(ApiError::new(
                    500,
                    "weights_unreadable",
                    format!("cannot read {}: {e}", path.display()),
                ));
            }
        };
        UserOverrides::parse(text.as_deref()).map_err(|e| weights_error(path, &e))
    }

    fn weights_json(&self) -> Value {
        json!({
            "path": self.weights_info.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "user_file_loaded": self.weights_info.user_file_loaded,
            "error": self.weights_info.error,
            "warnings": self.weights_info.warnings,
        })
    }

    /// `GET /api/weights/contributions`: the categories and category-less
    /// effects behind the currently shown builds of `hero` for the build
    /// `mix` (computed when not cached), with the effective and base weight
    /// of the chosen `objective` (the objective whose weights are edited),
    /// whether the user file overrides them, and their total counted score in
    /// the mix.
    pub fn weight_contributions(
        &mut self,
        profile: usize,
        hero: Hero,
        objective: Objective,
        mix: &Mix,
    ) -> Result<Value, ApiError> {
        self.builds(profile, hero, mix)?;
        let overrides = self.read_overrides().or_else(|e| {
            // Without a usable file there is simply nothing overridden yet.
            if e.code == "no_weights_path" {
                Ok(UserOverrides::default())
            } else {
                Err(e)
            }
        })?;
        let (base, _) =
            WeightProfile::load(BASE_TOML, None, None).expect("the shipped base weights are valid");
        let data = self.data.as_ref().expect("builds() succeeded");
        let name = |id: u32| effect_label(data, id);
        let builds = &self.loaded.as_ref().expect("builds() succeeded").cache[&(
            profile,
            hero,
            mix.key(),
            None,
            None,
            DEFAULT_COUNT,
            Vec::new(),
            Vec::new(),
        )]
            .builds;
        let rows = contribution_rows(
            builds,
            &self.weights,
            &base,
            &overrides,
            hero,
            objective,
            &name,
        );
        Ok(json!({
            "profile": profile,
            "hero": hero_key(hero),
            "objective": objective_key(objective),
            "mix": mix_json(mix),
            "builds": builds.len(),
            "editable": self.weights_info.path.is_some(),
            "weights": self.weights_json(),
            "rows": rows,
        }))
    }

    /// `POST /api/weights/override`: sets (`weight` a number) or removes
    /// (`weight` null) one entry of the user override file for a hero and
    /// objective, writes the file atomically, reloads the weight profile and
    /// drops every cached build.
    ///
    /// Body: `{hero, objective, kind: "category"|"effect", key, weight|null}`.
    pub fn set_weight_override(&mut self, body: &Value) -> Result<Value, ApiError> {
        let hero = match body.get("hero") {
            Some(Value::String(s)) => parse_hero(s),
            Some(Value::Number(n)) => n
                .as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .and_then(Hero::from_hero_type),
            _ => None,
        }
        .ok_or_else(|| bad("`hero` must be a hero key or a hero_type from 1 to 10"))?;
        let objective = body
            .get("objective")
            .and_then(Value::as_str)
            .and_then(parse_objective)
            .ok_or_else(|| {
                bad("`objective` must be damage, survivability, support or exploration")
            })?;
        let kind = match body.get("kind").and_then(Value::as_str) {
            Some("category") => WeightKind::Category,
            Some("effect") => WeightKind::Effect,
            _ => return Err(bad("`kind` must be \"category\" or \"effect\"")),
        };
        let key = body
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .ok_or_else(|| bad("missing string field `key`"))?;
        let weight = match body.get("weight") {
            Some(Value::Null) => None,
            Some(Value::Number(n)) => {
                let w = n.as_f64().filter(|w| w.is_finite());
                match w {
                    Some(w) if w.abs() <= MAX_WEIGHT => Some(w),
                    Some(_) => {
                        return Err(bad(format!(
                            "`weight` must be between -{MAX_WEIGHT} and {MAX_WEIGHT}"
                        )));
                    }
                    None => return Err(bad("`weight` must be a finite number")),
                }
            }
            _ => {
                return Err(bad(
                    "`weight` must be a number, or null to remove the override",
                ));
            }
        };
        match kind {
            WeightKind::Effect => {
                let id: u32 = key
                    .parse()
                    .map_err(|_| bad("an effect `key` must be an effect id (a number)"))?;
                if let Ok(data) = &self.data
                    && data.regulation.effect(id as i32).is_none()
                {
                    return Err(bad(format!("effect {id} does not exist in the game data")));
                }
            }
            WeightKind::Category => {
                if weight.is_some() && !self.weights.has_category(key) {
                    return Err(bad(format!("`{key}` is not a known weight category")));
                }
            }
        }

        let mut overrides = self.read_overrides()?;
        overrides.set(hero, objective, kind, key, weight);
        let text = overrides.to_toml();
        let known = self.data.as_ref().ok().map(GameData::effect_ids);
        let (profile, warnings) = WeightProfile::load(BASE_TOML, Some(&text), known.as_ref())
            .map_err(|e| ApiError::new(500, "weights_invalid", e.to_string()))?;
        let path = self.override_path()?.to_owned();
        write_atomic(&path, &text).map_err(|e| {
            ApiError::new(
                500,
                "weights_unwritable",
                format!("cannot write {}: {e}", path.display()),
            )
        })?;
        self.weights = profile;
        self.weights_info.user_file_loaded = true;
        self.weights_info.error = None;
        self.weights_info.warnings = warnings.len();
        if let Some(loaded) = self.loaded.as_mut() {
            loaded.cache.clear();
        }

        let effective = match kind {
            WeightKind::Category => self.weights.category_weight(hero, objective, key),
            WeightKind::Effect => self
                .weights
                .weight(hero, objective, key.parse().unwrap_or(0)),
        };
        Ok(json!({
            "hero": hero_key(hero),
            "objective": objective_key(objective),
            "kind": kind_key(kind),
            "key": key,
            "weight": effective,
            "overridden": weight.is_some(),
            "weights": self.weights_json(),
        }))
    }
}

/// Name of an effect from the game texts, or `Effect <id>` when it has none.
fn effect_label(data: &GameData, id: u32) -> String {
    data.regulation
        .effect(id as i32)
        .and_then(|e| data.texts.effect_name(e.attach_text_id))
        .filter(|n| !n.trim().is_empty())
        .map_or_else(|| format!("Effect {id}"), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{LoadedSave, WeightsInfo};
    use nr_core::locate::{Located, SaveKind};
    use nr_core::optimise::{EffectContribution, PlacedRelic};
    use std::path::PathBuf;

    fn state(path: Option<PathBuf>) -> AppState {
        let (weights, _) = WeightProfile::builtin(None).unwrap();
        AppState::new(
            Located::default(),
            Err("no game data".into()),
            weights,
            WeightsInfo {
                path,
                ..Default::default()
            },
            Box::new(|| false),
        )
    }

    fn a_category() -> (String, u32) {
        // A category weighted for wylder/damage in the shipped base, with one of its effects.
        let (base, _) = WeightProfile::builtin(None).unwrap();
        (1..8_000_000u32)
            .find_map(|id| {
                let c = base.category_of(id)?;
                (matches!(
                    base.origin(Hero::Wylder, Objective::Damage, id),
                    Origin::Category(_)
                ) && base.category_weight(Hero::Wylder, Objective::Damage, c) > 0.0)
                    .then(|| (c.to_owned(), id))
            })
            .expect("the base weights something for wylder damage")
    }

    fn req(hero: &str, kind: &str, key: &str, weight: Value) -> Value {
        json!({"hero": hero, "objective": "damage", "kind": kind, "key": key, "weight": weight})
    }

    fn dir_path() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("weights.toml");
        (dir, path)
    }

    #[test]
    fn override_round_trip_changes_weight_and_clears_cache() {
        let (_dir, path) = dir_path();
        let mut st = state(Some(path.clone()));
        let (cat, id) = a_category();
        let before = st.weights.weight(Hero::Wylder, Objective::Damage, id);
        let mut loaded =
            LoadedSave::new(PathBuf::from("x.co2"), SaveKind::Co2, None, vec![], vec![]);
        loaded.cache.insert(
            (
                0,
                Hero::Wylder,
                nr_core::mix::Mix::single(Objective::Damage).key(),
                None,
                None,
                5,
                Vec::new(),
                Vec::new(),
            ),
            crate::api::CachedBuilds {
                builds: vec![],
                objective_scores: vec![],
            },
        );
        st.loaded = Some(loaded);

        let out = st
            .set_weight_override(&req("wylder", "category", &cat, json!(123.5)))
            .unwrap();
        assert_eq!(
            (out["weight"].as_f64(), out["overridden"].as_bool()),
            (Some(123.5), Some(true))
        );
        assert!(st.loaded.as_ref().unwrap().cache.is_empty());
        let after = st.weights.weight(Hero::Wylder, Objective::Damage, id);
        assert_ne!(before, after);
        // Other heroes are untouched.
        assert_ne!(
            st.weights.weight(Hero::Raider, Objective::Damage, id),
            after
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("[heroes.wylder.damage.categories]") && text.contains("123.5"));
        assert!(st.weights_info.user_file_loaded);
        assert!(!path.with_extension("toml.tmp").exists());
    }

    #[test]
    fn null_removes_the_entry_and_restores_the_base_weight() {
        let (_dir, path) = dir_path();
        let mut st = state(Some(path.clone()));
        let (cat, id) = a_category();
        let before = st.weights.weight(Hero::Wylder, Objective::Damage, id);
        st.set_weight_override(&req("wylder", "category", &cat, json!(9.0)))
            .unwrap();
        st.set_weight_override(&req("wylder", "effect", "42", json!(1.0)))
            .unwrap();
        let out = st
            .set_weight_override(&req("wylder", "category", &cat, Value::Null))
            .unwrap();
        assert_eq!(out["overridden"], false);
        assert_eq!(
            st.weights.weight(Hero::Wylder, Objective::Damage, id),
            before
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&cat) && text.contains("42 = 1.0"), "{text}");
        // Removing something that is not there is fine.
        st.set_weight_override(&req("wylder", "effect", "77", Value::Null))
            .unwrap();
    }

    #[test]
    fn invalid_input_is_rejected_without_touching_the_file() {
        let (_dir, path) = dir_path();
        let mut st = state(Some(path.clone()));
        let (cat, _) = a_category();
        let cases = [
            req("nobody", "category", &cat, json!(1.0)),
            json!({"hero": "wylder", "objective": "tank", "kind": "category", "key": cat, "weight": 1}),
            json!({"hero": "wylder", "objective": "all", "kind": "category", "key": cat, "weight": 1}),
            req("wylder", "vessel", &cat, json!(1.0)),
            req("wylder", "category", "", json!(1.0)),
            req("wylder", "category", "no_such_category", json!(1.0)),
            req("wylder", "effect", "abc", json!(1.0)),
            req("wylder", "category", &cat, json!(1000.5)),
            req("wylder", "category", &cat, json!(-1e9)),
            req("wylder", "category", &cat, json!("2")),
            json!({"hero": "wylder", "objective": "damage", "kind": "category", "key": cat}),
        ];
        for body in cases {
            let e = st.set_weight_override(&body).unwrap_err();
            assert_eq!((e.status, e.code), (400, "bad_request"), "{body}");
        }
        assert!(!path.exists());
        // The limit itself is fine.
        st.set_weight_override(&req("wylder", "category", &cat, json!(1000.0)))
            .unwrap();
        st.set_weight_override(&req("wylder", "category", &cat, json!(-1000.0)))
            .unwrap();
    }

    #[test]
    fn writes_leave_no_temp_file_and_keep_unrelated_entries() {
        let (_dir, path) = dir_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "version = 1\n# mine\n[default.support.effects]\n5 = 2.5\n",
        )
        .unwrap();
        let mut st = state(Some(path.clone()));
        let (cat, _) = a_category();
        st.set_weight_override(&req("ironeye", "category", &cat, json!(2.0)))
            .unwrap();
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["weights.toml"]);
        assert_eq!(st.weights.weight(Hero::Raider, Objective::Support, 5), 2.5);
        assert!(fs::read_to_string(&path).unwrap().contains("5 = 2.5"));
    }

    #[test]
    fn override_persists_across_a_new_state() {
        let (_dir, path) = dir_path();
        let (cat, id) = a_category();
        let mut st = state(Some(path.clone()));
        st.set_weight_override(&req("wylder", "category", &cat, json!(77.0)))
            .unwrap();
        let (weights, info) = crate::cli::load_weights(None, Some(path.clone()));
        let fresh = AppState::new(
            Located::default(),
            Err("x".into()),
            weights,
            info,
            Box::new(|| false),
        );
        assert!(fresh.weights_info.user_file_loaded);
        assert_eq!(
            fresh.weights.weight(Hero::Wylder, Objective::Damage, id),
            77.0
        );
        let overrides = fresh.read_overrides().unwrap();
        assert_eq!(
            overrides.get(Hero::Wylder, Objective::Damage, WeightKind::Category, &cat),
            Some(77.0)
        );
    }

    #[test]
    fn broken_file_is_not_overwritten_and_no_path_is_reported() {
        let (_dir, path) = dir_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "this is = not [valid").unwrap();
        let mut st = state(Some(path.clone()));
        let (cat, _) = a_category();
        let e = st
            .set_weight_override(&req("wylder", "category", &cat, json!(1.0)))
            .unwrap_err();
        assert_eq!(e.code, "weights_file_invalid");
        assert_eq!(fs::read_to_string(&path).unwrap(), "this is = not [valid");
        let mut st = state(None);
        let e = st
            .set_weight_override(&req("wylder", "category", &cat, json!(1.0)))
            .unwrap_err();
        assert_eq!((e.status, e.code), (409, "no_weights_path"));
    }

    fn placed(effects: &[(u32, f64)]) -> PlacedRelic {
        PlacedRelic {
            ga_handle: 1,
            relic_type: 1,
            score: 0.0,
            effects: effects
                .iter()
                .map(|&(effect_id, counted)| EffectContribution {
                    effect_id,
                    curse: false,
                    base: counted,
                    counted,
                    inert: false,
                    stack: None,
                })
                .collect(),
        }
    }

    #[test]
    fn rows_group_by_category_and_list_unnamed_effects() {
        let base = "version = 1\n[effects]\n1 = \"atk\"\n2 = \"atk\"\n3 = \"def\"\n\
                    [default.damage.categories]\natk = 1.0\n[default.damage.effects]\n9 = 0.5\n";
        let (weights, _) = WeightProfile::load(
            base,
            Some("[heroes.wylder.damage.categories]\natk = 4.0\n"),
            None,
        )
        .unwrap();
        let (b, _) = WeightProfile::load(base, None, None).unwrap();
        let mut overrides = UserOverrides::default();
        overrides.set(
            Hero::Wylder,
            Objective::Damage,
            WeightKind::Category,
            "atk",
            Some(4.0),
        );
        let mut slots: [Option<PlacedRelic>; 6] = Default::default();
        slots[0] = Some(placed(&[(1, 4.0), (2, 8.0)]));
        slots[1] = Some(placed(&[(3, 0.0), (9, 0.5), (500, 0.0)]));
        overrides.set(
            Hero::Wylder,
            Objective::Damage,
            WeightKind::Category,
            "unused",
            Some(2.0),
        );
        let build = Build {
            vessel_id: 1,
            slots,
            score: 12.5,
        };
        let name = |id: u32| format!("Effect {id}");
        let rows = contribution_rows(
            &[build],
            &weights,
            &b,
            &overrides,
            Hero::Wylder,
            Objective::Damage,
            &name,
        );
        let keys: Vec<_> = rows
            .iter()
            .map(|r| {
                format!(
                    "{}:{}",
                    r["kind"].as_str().unwrap(),
                    r["key"].as_str().unwrap()
                )
            })
            .collect();
        assert_eq!(
            keys,
            [
                "category:atk",
                "effect:9",
                "category:def",
                "category:unused",
                "effect:500"
            ]
        );
        assert_eq!(rows[0]["contribution"], 12.0);
        assert_eq!(rows[0]["weight"], 4.0);
        assert_eq!(rows[0]["base_weight"], 1.0);
        assert_eq!(rows[0]["overridden"], true);
        assert_eq!(rows[1]["overridden"], false);
        assert_eq!(rows[1]["label"], "Effect 9");
        assert_eq!(rows[4]["label"], "Effect 500");
        assert_eq!(rows[4]["weight"], 0.0);
        assert_eq!(
            (
                rows[3]["contribution"].as_f64(),
                rows[3]["overridden"].as_bool()
            ),
            (Some(0.0), Some(true))
        );
    }
}
