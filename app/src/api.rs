//! API handlers as plain functions over [`AppState`]; no sockets involved.
//!
//! Every handler returns a JSON [`Value`] or an [`ApiError`]; the HTTP layer
//! in [`crate::server`] only routes and serialises.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::applog;
use crate::mod_api::ModIntegration;
use nr_core::gamedata::regulation::Regulation;
use nr_core::gamedata::speffect::EffectValues;
use nr_core::gamedata::texts::Texts;
use nr_core::locate::{GameInstall, LocateError, Located, SaveCandidate, SaveKind};
use nr_core::mix::{CARRIER, Mix, objective_from_key, objective_key as core_objective_key};
use nr_core::optimise::{Build, Optimiser, PinConflict, TOP_N};
use nr_core::save::apply::{ApplyError, BuildRequest, GameProbe, WritePolicy, apply_to_file_with};
use nr_core::save::container::Container;
use nr_core::save::profile::{Ownership, Profile, ProfileError, RELIC_SLOTS, VesselUnlock};
use nr_core::stacking::{StackMode, StackTable};
use nr_core::target::{Fit, TargetSet, relic_fit};
use nr_core::weights::{Hero, Objective, WeightProfile};
use serde_json::{Value, json};

/// Number of Profile entries (0-9) a save container holds.
pub const PROFILE_ENTRIES: usize = 10;

/// An error answered to the client as `{"error": {"code", "message"}}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    /// HTTP status code.
    pub status: u16,
    /// Stable machine-readable code the UI switches on.
    pub code: &'static str,
    /// Human-readable English explanation.
    pub message: String,
}

impl ApiError {
    /// Builds an error.
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        ApiError {
            status,
            code,
            message: message.into(),
        }
    }

    pub(crate) fn bad(message: impl Into<String>) -> Self {
        Self::new(400, "bad_request", message)
    }

    /// JSON body of the error.
    pub fn to_json(&self) -> Value {
        json!({"error": {"code": self.code, "message": self.message}})
    }
}

/// Game params and texts read once from the player's install.
#[derive(Debug)]
pub struct GameData {
    /// Decoded `regulation.bin`.
    pub regulation: Regulation,
    /// English relic and effect names.
    pub texts: Texts,
    /// Numeric strength of each effect relative to its series' base tier.
    pub values: EffectValues,
}

impl GameData {
    /// Reads both from an install (takes a couple of seconds).
    pub fn load(install: &GameInstall) -> Result<Self, String> {
        let regulation = Regulation::open(&install.regulation)
            .map_err(|e| format!("cannot read regulation.bin: {e}"))?;
        let texts = Texts::load(&install.game_dir)
            .map_err(|e| format!("cannot read the game texts: {e}"))?;
        let values = EffectValues::build(&regulation);
        Ok(GameData {
            regulation,
            texts,
            values,
        })
    }

    /// Ids of every effect known to the regulation.
    pub fn effect_ids(&self) -> HashSet<u32> {
        self.regulation.effects().map(|e| e.id as u32).collect()
    }
}

/// Where the weight profile came from, for `/api/state`.
#[derive(Debug, Clone, Default)]
pub struct WeightsInfo {
    /// The user override file path (whether or not it exists).
    pub path: Option<PathBuf>,
    /// Whether the override file was found and merged.
    pub user_file_loaded: bool,
    /// Why the override file was ignored, if it was.
    pub error: Option<String>,
    /// Number of non-fatal warnings (unknown effect ids and the like).
    pub warnings: usize,
}

/// One populated Profile of the loaded save.
#[derive(Debug)]
pub struct LoadedProfile {
    /// Entry index (0-9), as passed to the apply step.
    pub index: usize,
    /// The parsed Profile.
    pub profile: Profile,
}

/// (profile, hero, normalised mix, vessel, target, count, pinned handles
/// ascending, excluded handles ascending); a `None` vessel is the best of all usable vessels, a `None`
/// target the general-purpose weights. Only a mix with a Damage share carries
/// a target.
pub(crate) type CacheKey = (
    usize,
    Hero,
    [u64; 4],
    Option<u32>,
    Option<String>,
    usize,
    Vec<u32>,
    Vec<u32>,
);

/// Most relics a request can pin: at least one slot stays free.
pub const MAX_PINS: usize = 5;

/// Most relics a request can exclude from the candidate pool (ADR 0019).
pub const MAX_EXCLUDED: usize = 300;

/// Builds of one cache entry with their score under each active objective.
#[derive(Debug)]
pub(crate) struct CachedBuilds {
    pub(crate) builds: Vec<Build>,
    /// Per build, `(objective, score)` for the mix's active objectives.
    pub(crate) objective_scores: Vec<Vec<(Objective, f64)>>,
}

/// Default number of builds of `/api/builds`.
pub const DEFAULT_COUNT: usize = TOP_N;
/// Largest `count` of `/api/builds`.
pub const MAX_COUNT: usize = 10;

/// A save parsed from disk. Replaced wholesale on every `/api/load`, which
/// invalidates the optimiser cache.
#[derive(Debug)]
pub struct LoadedSave {
    /// Path as given by the user.
    pub path: PathBuf,
    /// `.sl2` or `.co2`.
    pub kind: SaveKind,
    /// Modification time at read.
    pub modified: Option<SystemTime>,
    /// Populated Profiles only.
    pub profiles: Vec<LoadedProfile>,
    /// Entries that were neither empty nor parseable.
    pub errors: Vec<String>,
    pub(crate) cache: HashMap<CacheKey, CachedBuilds>,
}

impl LoadedSave {
    /// Builds a loaded save with an empty optimiser cache.
    pub fn new(
        path: PathBuf,
        kind: SaveKind,
        modified: Option<SystemTime>,
        profiles: Vec<LoadedProfile>,
        errors: Vec<String>,
    ) -> Self {
        LoadedSave {
            path,
            kind,
            modified,
            profiles,
            errors,
            cache: HashMap::new(),
        }
    }
}

/// Everything the handlers work on.
pub struct AppState {
    /// The install, when found.
    pub install: Option<GameInstall>,
    /// Save files found on disk, plus a manual override.
    pub saves: Vec<SaveCandidate>,
    /// Game data, or why it is unavailable.
    pub data: Result<GameData, String>,
    /// Merged weight profile.
    pub weights: WeightProfile,
    /// Provenance of the weight profile.
    pub weights_info: WeightsInfo,
    /// Stacking mode per effect id: the shipped table plus the user file.
    pub stacking: StackTable,
    /// Tells whether the game runs. Production uses the real process list.
    pub probe: Box<dyn GameProbe + Send>,
    /// The save loaded by the last successful `/api/load`.
    pub loaded: Option<LoadedSave>,
    /// The link to the in-game mod and what the UI needs to show about it.
    pub modlink: ModIntegration,
    /// The last `probe` answer for `/api/state`, reused for a few seconds.
    /// Writing to a save asks the probe itself, never this cache.
    pub game_running_cache: crate::ttl::CachedCheck<bool>,
}

/// Ownership of every vessel of the regulation in `profile`.
pub(crate) fn vessel_states(profile: &Profile, data: &GameData) -> HashMap<u32, Ownership> {
    let unlocks: Vec<VesselUnlock> = data
        .regulation
        .vessels()
        .map(|v| VesselUnlock {
            vessel_id: v.id as u32,
            unlock_flag: v.unlock_flag as u32,
            goods_id: v.goods_id as u32,
        })
        .collect();
    profile.vessel_ownership(&unlocks)
}

/// The single place where the optimiser is configured: only vessels the
/// save shows as owned are used; `Unknown` ones are excluded (and reported
/// by [`vessel_report`]).
fn make_optimiser<'a>(
    profile: &'a Profile,
    data: &'a GameData,
    weights: &'a WeightProfile,
    stacking: &'a StackTable,
) -> Optimiser<'a> {
    let owned = vessel_states(profile, data)
        .into_iter()
        .filter(|&(_, state)| state == Ownership::Owned)
        .map(|(id, _)| id)
        .collect();
    Optimiser::new(profile, &data.regulation, weights)
        .with_owned_vessels(owned)
        .with_values(data.values.as_fn())
        .with_rates(data.values.rate_fn())
        .with_stacking(stacking)
}

/// With exclusions in force, the sentence telling that the pool is too small
/// to fill the best build (`N` empty slots); `None` otherwise. Not given for a
/// pin conflict (its own message applies).
fn pool_message(excluding: bool, no_conflict: bool, builds: &[Build]) -> Option<String> {
    if !excluding || !no_conflict {
        return None;
    }
    let empty = RELIC_SLOTS - builds.first().map_or(0, Build::filled);
    (empty > 0)
        .then(|| format!("No more alternatives for {empty} slot(s): clear the locks to start over"))
}

/// One sentence for the pin conflicts of a request, `None` without any.
fn pin_message(conflicts: &[PinConflict], one_vessel: bool) -> Option<String> {
    if conflicts.is_empty() {
        return None;
    }
    let reasons: Vec<&str> = conflicts.iter().map(|c| c.message.as_str()).collect();
    let head = if one_vessel {
        "The locked relics do not fit this vessel"
    } else {
        "No usable vessel can hold all the locked relics"
    };
    Some(format!("{head}: {}", reasons.join("; ")))
}

fn ownership_key(state: Ownership) -> &'static str {
    match state {
        Ownership::Owned => "owned",
        Ownership::NotOwned => "not_owned",
        Ownership::Unknown => "unknown",
    }
}

/// The vessels `hero` could use that the save does not show as not owned,
/// for the vessel picker, and a note when some are left out of the
/// optimisation because ownership is unknown (`None` otherwise). Each entry
/// has the id, the game's name, whether it is universal, the slot colours,
/// the ownership and how many relics the save has equipped in it.
pub(crate) fn vessel_report(
    profile: &Profile,
    data: &GameData,
    weights: &WeightProfile,
    hero: Hero,
) -> (Vec<Value>, Option<String>) {
    let states = vessel_states(profile, data);
    let all = Optimiser::new(profile, &data.regulation, weights).vessels(hero);
    let loadout = profile.hero(hero.hero_type());
    let mut unknown = 0;
    let mut vessels = Vec::new();
    for v in &all {
        let state = states
            .get(&v.vessel_id)
            .copied()
            .unwrap_or(Ownership::Unknown);
        if state == Ownership::NotOwned {
            continue;
        }
        unknown += usize::from(state == Ownership::Unknown);
        let universal = data
            .regulation
            .vessel(v.vessel_id as i32)
            .is_some_and(|p| !(1..=10).contains(&p.hero_type));
        let equipped = loadout
            .and_then(|l| l.vessels().find(|e| e.vessel_id == v.vessel_id))
            .map_or(0, |e| e.relics.iter().filter(|&&h| h != 0).count());
        let colours = |ids: &[i8; 3]| -> Vec<Value> {
            ids.iter()
                .map(|&c| colour_json(&data.texts, c.into()))
                .collect()
        };
        vessels.push(json!({
            "vessel_id": v.vessel_id,
            "label": vessel_label(data, v.vessel_id),
            "universal": universal,
            "slot_colours": {"normal": colours(&v.normal), "deep": colours(&v.deep)},
            "ownership": ownership_key(state),
            "equipped": equipped,
        }));
    }
    let note = (unknown > 0).then(|| {
        format!(
            "{unknown} vessel(s) were left out because the save does not show whether you own them."
        )
    });
    (vessels, note)
}

/// Lower-case key of a hero (`"wylder"`), as used by the API and weight files.
pub fn hero_key(hero: Hero) -> String {
    format!("{hero:?}").to_ascii_lowercase()
}

/// Lower-case key of an objective (`"damage"`).
pub fn objective_key(objective: Objective) -> String {
    core_objective_key(objective).to_owned()
}

/// Parses a hero given as key (`"ironeye"`) or `hero_type` number (`"3"`).
pub fn parse_hero(s: &str) -> Option<Hero> {
    if let Ok(n) = s.parse::<u8>() {
        return Hero::from_hero_type(n);
    }
    let s = s.to_ascii_lowercase();
    Hero::ALL.into_iter().find(|&h| hero_key(h) == s)
}

/// The normalised mix as percentages per active objective, in display order
/// (`{"damage": 40.0, ...}`; they sum to 100 up to rounding).
pub fn mix_json(mix: &Mix) -> Value {
    mix.active()
        .into_iter()
        .map(|(o, share)| (objective_key(o), json!(share * 100.0)))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// Parses an objective key.
pub fn parse_objective(s: &str) -> Option<Objective> {
    objective_from_key(s)
}

fn unix_secs(t: Option<SystemTime>) -> Option<u64> {
    t.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

fn kind_key(kind: SaveKind) -> &'static str {
    match kind {
        SaveKind::Sl2 => "sl2",
        SaveKind::Co2 => "co2",
    }
}

/// Stable key of a slot colour, used by the UI for styling and as the
/// fallback label.
///
/// Numbering 0 red, 1 blue, 2 yellow, 3 green, 4 any. The game's relic menu
/// text lists Red, Blue, Yellow, Green consecutively ([`Texts::colour_name`]),
/// which matches this order, but no param links a colour id to a text id, so
/// the mapping is the community order corroborated by that text, not read from
/// a param. Colour 4 ("accepts any") has no game text. The optimiser itself
/// only relies on 4 meaning "any".
fn colour_name(id: i64) -> &'static str {
    match id {
        0 => "red",
        1 => "blue",
        2 => "yellow",
        3 => "green",
        4 => "any",
        _ => "unknown",
    }
}

/// Display label of a colour: the game's own text when it is loaded, else
/// the capitalised key. The flag tells which one it was.
fn colour_label(texts: &Texts, id: i64) -> (String, bool) {
    if let Some(t) = i32::try_from(id).ok().and_then(|c| texts.colour_name(c)) {
        return (t.to_owned(), true);
    }
    let key = colour_name(id);
    let mut label = key.to_owned();
    label[..1].make_ascii_uppercase();
    (label, false)
}

pub(crate) fn colour_json(texts: &Texts, id: i64) -> Value {
    json!({"id": id, "name": colour_name(id), "label": colour_label(texts, id).0})
}

/// Legend of the slot colours for the UI. `from_game_text` is false for
/// labels that are only the app's own names.
fn colour_legend(texts: &Texts) -> Vec<Value> {
    (0..=4)
        .map(|id| {
            let (label, from_game_text) = colour_label(texts, id);
            json!({
                "id": id,
                "name": colour_name(id),
                "label": if id == 4 { "Any".to_owned() } else { label },
                "from_game_text": from_game_text,
            })
        })
        .collect()
}

/// Parses every populated Profile entry of a decrypted save.
///
/// Fails when the file is not a save container at all. Empty entries are
/// skipped; entries that fail to parse are reported in the second element.
pub fn parse_save(bytes: Vec<u8>) -> Result<(Vec<LoadedProfile>, Vec<String>), String> {
    let container = Container::from_bytes(bytes).map_err(|e| e.to_string())?;
    let mut profiles = Vec::new();
    let mut errors = Vec::new();
    for index in 0..PROFILE_ENTRIES.min(container.len()) {
        let Some(entry) = container.entry(index) else {
            continue;
        };
        match Profile::parse(entry) {
            Ok(profile) => profiles.push(LoadedProfile { index, profile }),
            Err(ProfileError::Empty) => {}
            Err(e) => errors.push(format!("profile {}: {e}", index + 1)),
        }
    }
    Ok((profiles, errors))
}

fn loaded_json(loaded: &LoadedSave) -> Value {
    let profiles: Vec<Value> = loaded
        .profiles
        .iter()
        .map(|lp| {
            let p = &lp.profile;
            let deep = p.relics.iter().filter(|r| r.is_deep).count();
            json!({
                "index": lp.index,
                "player_name": p.player_name,
                "relics": p.relics.len(),
                "deep_relics": deep,
                "normal_relics": p.relics.len() - deep,
                "heroes": p.heroes.iter().map(|h| h.hero_type).collect::<Vec<_>>(),
                "presets_used": p.presets.iter().filter(|x| x.valid).count(),
                "presets_free": p.free_preset_slots().count(),
            })
        })
        .collect();
    json!({
        "path": loaded.path.to_string_lossy(),
        "kind": kind_key(loaded.kind),
        "writable": true,
        "needs_risk_acceptance": loaded.kind == SaveKind::Sl2,
        "modified": unix_secs(loaded.modified),
        "profiles": profiles,
        "errors": loaded.errors,
    })
}

fn string_field<'a>(body: &'a Value, key: &str) -> Result<&'a str, ApiError> {
    body.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad(format!("missing string field `{key}`")))
}

/// The `hero` field of a request body: a hero key or a `hero_type` from 1 to 10.
pub(crate) fn hero_field(body: &Value) -> Result<Hero, ApiError> {
    match body.get("hero") {
        Some(Value::String(s)) => parse_hero(s),
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|n| u8::try_from(n).ok())
            .and_then(Hero::from_hero_type),
        _ => None,
    }
    .ok_or_else(|| ApiError::bad("`hero` must be a hero key or a hero_type from 1 to 10"))
}

/// The `relics` field of a request body: six handles, `0` for an empty slot.
pub(crate) fn relics_field(body: &Value) -> Result<[u32; RELIC_SLOTS], ApiError> {
    let relics = body
        .get("relics")
        .and_then(Value::as_array)
        .filter(|a| a.len() == RELIC_SLOTS)
        .ok_or_else(|| ApiError::bad(format!("`relics` must list {RELIC_SLOTS} handles")))?;
    let mut handles = [0u32; RELIC_SLOTS];
    for (slot, v) in handles.iter_mut().zip(relics) {
        *slot = v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| ApiError::bad("relic handles must be unsigned 32-bit numbers"))?;
    }
    Ok(handles)
}

pub(crate) fn uint_field(body: &Value, key: &str) -> Result<u64, ApiError> {
    body.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| ApiError::bad(format!("missing non-negative integer field `{key}`")))
}

impl AppState {
    /// State from discovery results, loaded game data and weights.
    pub fn new(
        located: Located,
        data: Result<GameData, String>,
        weights: WeightProfile,
        weights_info: WeightsInfo,
        probe: Box<dyn GameProbe + Send>,
    ) -> Self {
        AppState {
            install: located.game,
            saves: located.saves,
            data,
            weights,
            weights_info,
            stacking: StackTable::builtin().clone(),
            probe,
            loaded: None,
            modlink: ModIntegration::default(),
            game_running_cache: crate::ttl::CachedCheck::new(),
        }
    }

    pub(crate) fn data(&self) -> Result<&GameData, ApiError> {
        self.data.as_ref().map_err(|why| {
            ApiError::new(
                409,
                "no_game_data",
                format!("game data is unavailable: {why}"),
            )
        })
    }

    /// `GET /api/state`: install, save candidates, game running, weights.
    pub fn state(&self) -> Value {
        let saves: Vec<Value> = self
            .saves
            .iter()
            .map(|s| {
                json!({
                    "path": s.path.to_string_lossy(),
                    "kind": kind_key(s.kind),
                    "writable": true,
                    "needs_risk_acceptance": s.kind == SaveKind::Sl2,
                    "steam_id": s.steam_id.map(|id| id.to_string()),
                    "modified": unix_secs(s.modified),
                })
            })
            .collect();
        json!({
            "install": self.install.as_ref().map(|g| json!({
                "game_dir": g.game_dir.to_string_lossy(),
            })),
            "game_data": {
                "ready": self.data.is_ok(),
                "error": self.data.as_ref().err(),
            },
            "saves": saves,
            "game_running": self.game_running_cache.get(|| self.probe.game_running()),
            "weights": {
                "path": self.weights_info.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
                "user_file_loaded": self.weights_info.user_file_loaded,
                "error": self.weights_info.error,
                "warnings": self.weights_info.warnings,
            },
            "loaded": self.loaded.as_ref().map(loaded_json),
            "mod": self.mod_json(),
        })
    }

    /// `POST /api/load`: reads and parses the save afresh, replacing any
    /// previously loaded one together with its optimiser cache.
    pub fn load(&mut self, path: &str) -> Result<Value, ApiError> {
        let result = self.load_inner(path);
        match &result {
            Ok(_) => {
                if let Some(l) = &self.loaded {
                    applog::info(&format!(
                        "load: {} ({}) -> {} profile(s), {} unreadable entr(ies)",
                        l.path.display(),
                        kind_key(l.kind),
                        l.profiles.len(),
                        l.errors.len()
                    ));
                }
            }
            Err(e) => applog::warn(&format!(
                "load: {path} -> {} ({}): {}",
                e.code, e.status, e.message
            )),
        }
        result
    }

    fn load_inner(&mut self, path: &str) -> Result<Value, ApiError> {
        self.loaded = None;
        let path = Path::new(path);
        let cand = SaveCandidate::from_path(path).map_err(|e| match e {
            LocateError::NotASave(_) => ApiError::new(400, "not_a_save", e.to_string()),
            e => ApiError::new(422, "unreadable", format!("cannot open the save: {e}")),
        })?;
        let bytes = fs::read(&cand.path).map_err(|e| {
            ApiError::new(
                422,
                "unreadable",
                format!("cannot read {}: {e}", cand.path.display()),
            )
        })?;
        let (profiles, errors) = parse_save(bytes).map_err(|why| {
            ApiError::new(
                422,
                "unreadable",
                format!("{} is not a readable save: {why}", cand.path.display()),
            )
        })?;
        let loaded = LoadedSave::new(cand.path, cand.kind, cand.modified, profiles, errors);
        let summary = loaded_json(&loaded);
        self.loaded = Some(loaded);
        Ok(summary)
    }

    /// `GET /api/heroes`: the ten heroes; with a loaded `profile` also whether
    /// the profile has the hero and how many vessels it may use.
    pub fn heroes(&self, profile: Option<usize>) -> Result<Value, ApiError> {
        let selected = match profile {
            None => None,
            Some(index) => {
                let data = self.data()?;
                let loaded = self.loaded.as_ref().ok_or_else(not_loaded)?;
                let lp = find_profile(loaded, index)?;
                Some((data, &lp.profile))
            }
        };
        let heroes: Vec<Value> = Hero::ALL
            .into_iter()
            .map(|hero| {
                let mut v = json!({
                    "id": hero.hero_type(),
                    "key": hero_key(hero),
                    "name": format!("{hero:?}"),
                });
                if let Some((data, p)) = selected {
                    v["in_profile"] = json!(p.hero(hero.hero_type()).is_some());
                    v["vessels"] = json!(
                        make_optimiser(p, data, &self.weights, &self.stacking)
                            .vessels(hero)
                            .len()
                    );
                }
                v
            })
            .collect();
        Ok(json!({"heroes": heroes}))
    }

    /// `GET /api/builds`: the top [`DEFAULT_COUNT`] builds of `hero` in
    /// `profile` for a build `mix`, over all usable vessels. Results are
    /// cached until the next `/api/load`.
    pub fn builds(&mut self, profile: usize, hero: Hero, mix: &Mix) -> Result<Value, ApiError> {
        self.builds_for(profile, hero, mix, None, None, DEFAULT_COUNT)
    }

    /// [`AppState::builds`] restricted to one vessel (`vessel`, an owned
    /// vessel of the hero as listed in the response's `vessels`), or over all
    /// usable vessels when `None`, returning `count` builds (1..=[`MAX_COUNT`])
    /// and re-scored against a Nightlord `target` (an id of [`TargetSet`]) for
    /// the Damage component of the mix; without a Damage share the target is
    /// ignored and reported as `null`. Cached per (profile, hero, mix, vessel,
    /// target, count).
    pub fn builds_for(
        &mut self,
        profile: usize,
        hero: Hero,
        mix: &Mix,
        vessel: Option<u32>,
        target: Option<&str>,
        count: usize,
    ) -> Result<Value, ApiError> {
        self.builds_pinned(profile, hero, mix, vessel, target, count, &[], &[])
    }

    /// [`AppState::builds_for`] where every returned build must contain all
    /// the relics in `pins` (save handles; ADR 0019). At most [`MAX_PINS`],
    /// no duplicates, each a relic of the profile that `hero` can use, else a
    /// 400. When the pinned relics fit no vessel the response has no builds
    /// and `pin_conflicts` lists the reasons (`code`, `message`, `vessel_ids`)
    /// with a summary in `pin_message`. Pins are part of the cache key; a
    /// conflict is not cached (nothing is searched).
    ///
    /// `excluded` (save handles, ADR 0019 update) removes relics from the
    /// candidate pool: at most [`MAX_EXCLUDED`], no duplicates, each a relic
    /// of the profile and not also pinned, else a 400. Echoed as `excluded`
    /// and part of the cache key. When the remaining pool cannot fill every
    /// slot of the best build, `pool_message` says how many slots stay empty.
    #[allow(clippy::too_many_arguments)]
    pub fn builds_pinned(
        &mut self,
        profile: usize,
        hero: Hero,
        mix: &Mix,
        vessel: Option<u32>,
        target: Option<&str>,
        count: usize,
        pins: &[u32],
        excluded: &[u32],
    ) -> Result<Value, ApiError> {
        if !(1..=MAX_COUNT).contains(&count) {
            return Err(ApiError::bad(format!(
                "`count` must be a number from 1 to {MAX_COUNT}"
            )));
        }
        let targets = TargetSet::builtin();
        let target = target
            .map(|id| {
                targets.get(id).ok_or_else(|| {
                    ApiError::bad(format!(
                        "`target` {id} is not a known target; see /api/targets"
                    ))
                })
            })
            .transpose()?
            .filter(|_| mix.share(Objective::Damage) > 0.0);
        let scaled = target.map(|t| targets.scale(&self.weights, t, mix.share(Objective::Damage)));
        let fits = target.map(|t| targets.fits(&self.weights, t));
        let data = self.data.as_ref().map_err(|why| {
            ApiError::new(
                409,
                "no_game_data",
                format!("game data is unavailable: {why}"),
            )
        })?;
        let loaded = self.loaded.as_mut().ok_or_else(not_loaded)?;
        let LoadedSave {
            profiles, cache, ..
        } = loaded;
        let lp = profiles
            .iter()
            .find(|lp| lp.index == profile)
            .ok_or_else(|| no_such_profile(profile))?;
        let (vessels, ownership_note) = vessel_report(&lp.profile, data, &self.weights, hero);
        let selected = match vessel {
            None => None,
            Some(id) => {
                let entry = vessels
                    .iter()
                    .find(|v| v["vessel_id"] == id)
                    .ok_or_else(|| {
                        ApiError::bad(format!(
                            "`vessel` {id} is not a vessel {} can use in this profile",
                            hero_key(hero)
                        ))
                    })?;
                if entry["ownership"] != "owned" {
                    return Err(ApiError::bad(format!(
                        "`vessel` {id} cannot be used: the save does not show that you own it"
                    )));
                }
                Some(entry.clone())
            }
        };
        let states = vessel_states(&lp.profile, data);
        let elsewhere = equipped_elsewhere(&lp.profile, hero);
        let mut pins = pins.to_vec();
        pins.sort_unstable();
        if pins.len() > MAX_PINS {
            return Err(ApiError::bad(format!(
                "at most {MAX_PINS} relics can be locked (`pin` has {})",
                pins.len()
            )));
        }
        if let Some(w) = pins.windows(2).find(|w| w[0] == w[1]) {
            return Err(ApiError::bad(format!(
                "`pin` lists relic {} more than once",
                w[0]
            )));
        }
        if !pins.is_empty() {
            let checker = make_optimiser(&lp.profile, data, &self.weights, &self.stacking);
            for &h in &pins {
                if lp.profile.relic(h).is_none() {
                    return Err(ApiError::bad(format!(
                        "`pin` {h} is not a relic of this profile"
                    )));
                }
                if !checker.is_candidate(hero, CARRIER, h) {
                    return Err(ApiError::bad(format!(
                        "`pin` {h} cannot be used by {}",
                        hero_key(hero)
                    )));
                }
            }
        }
        let mut excluded = excluded.to_vec();
        excluded.sort_unstable();
        if excluded.len() > MAX_EXCLUDED {
            return Err(ApiError::bad(format!(
                "at most {MAX_EXCLUDED} relics can be excluded (`exclude` has {})",
                excluded.len()
            )));
        }
        if let Some(w) = excluded.windows(2).find(|w| w[0] == w[1]) {
            return Err(ApiError::bad(format!(
                "`exclude` lists relic {} more than once",
                w[0]
            )));
        }
        for &h in &excluded {
            if lp.profile.relic(h).is_none() {
                return Err(ApiError::bad(format!(
                    "`exclude` {h} is not a relic of this profile"
                )));
            }
            if pins.binary_search(&h).is_ok() {
                return Err(ApiError::bad(format!(
                    "`exclude` {h} is also locked (`pin`)"
                )));
            }
        }
        let key = (
            profile,
            hero,
            mix.key(),
            vessel,
            target.map(|t| t.id.clone()),
            count,
            pins.clone(),
            excluded.clone(),
        );
        let cached = cache.contains_key(&key);
        let started = Instant::now();
        let mut conflicts: Vec<PinConflict> = Vec::new();
        if !cached {
            // The target is already in `weights` (damage factors), so the
            // mix and the per-objective scores both see it, for the normal
            // relics. The boss of a Depth of Night run is random: the deep
            // relics keep the untargeted weights (`self.weights`).
            let weights = scaled.as_ref().unwrap_or(&self.weights);
            let mixed = weights.mixed(hero, mix);
            let deep_mixed = target.map(|_| self.weights.mixed(hero, mix));
            let mut optimiser = make_optimiser(&lp.profile, data, &mixed, &self.stacking)
                .with_limit(count)
                .with_pinned(pins.iter().copied().collect())
                .with_excluded(excluded.iter().copied().collect());
            if let Some(deep) = &deep_mixed {
                optimiser = optimiser.with_deep_weights(deep);
            }
            let builds = match optimiser.optimise_checked(hero, CARRIER, vessel) {
                Ok(builds) => builds,
                Err(why) => {
                    conflicts = why;
                    Vec::new()
                }
            };
            let mut separate = make_optimiser(&lp.profile, data, weights, &self.stacking);
            if target.is_some() {
                separate = separate.with_deep_weights(&self.weights);
            }
            let active = mix.active();
            let mut objective_scores = vec![Vec::new(); builds.len()];
            for &(o, _) in &active {
                for (list, score) in objective_scores
                    .iter_mut()
                    .zip(separate.score_builds(hero, o, &builds))
                {
                    list.push((o, score.unwrap_or(f64::NAN)));
                }
            }
            if conflicts.is_empty() {
                cache.insert(
                    key.clone(),
                    CachedBuilds {
                        builds,
                        objective_scores,
                    },
                );
            }
        }
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        let empty = CachedBuilds {
            builds: Vec::new(),
            objective_scores: Vec::new(),
        };
        let entry = cache.get(&key).unwrap_or(&empty);
        let pool_message = pool_message(!excluded.is_empty(), conflicts.is_empty(), &entry.builds);
        let builds: Vec<Value> = entry
            .builds
            .iter()
            .zip(&entry.objective_scores)
            .enumerate()
            .map(|(i, (b, scores))| {
                let mut json = build_json(i + 1, b, data, &lp.profile, &states, &elsewhere);
                json["target"] = json!(target.map(|t| t.id.as_str()));
                if let Some(fits) = &fits {
                    attach_target_fit(&mut json, fits);
                }
                json["objective_scores"] = scores
                    .iter()
                    .map(|&(o, s)| (objective_key(o), json!(s)))
                    .collect::<serde_json::Map<_, _>>()
                    .into();
                json
            })
            .collect();
        Ok(json!({
            "profile": profile,
            "hero": {"id": hero.hero_type(), "key": hero_key(hero), "name": format!("{hero:?}")},
            "hero_in_profile": lp.profile.hero(hero.hero_type()).is_some(),
            "vessels": vessels,
            "vessel": selected,
            "colour_legend": colour_legend(&data.texts),
            "ownership_note": ownership_note,
            "mix": mix_json(mix),
            "target": target.map(|t| t.id.as_str()),
            "count": count,
            "cached": cached,
            "elapsed_ms": elapsed_ms,
            "pins": pins,
            "excluded": excluded,
            "pin_conflicts": conflicts.iter().map(|c| json!({
                "code": c.code,
                "message": c.message,
                "vessel_ids": c.vessel_ids,
            })).collect::<Vec<_>>(),
            "pin_message": pin_message(&conflicts, vessel.is_some()),
            "pool_message": pool_message,
            "builds": builds,
        }))
    }

    /// `POST /api/apply`: adds a preset to the loaded save through the core's
    /// checked, backing-up writer, then re-reads the file.
    ///
    /// Body: `{path, profile, hero, vessel_id, relics: [6 handles, 0 = empty],
    /// name, accept_ban_risk?}`. A `.sl2` is edited only when the request
    /// itself carries `accept_ban_risk: true` (ADR 0015); the acceptance is
    /// never stored. The `.co2` ignores the field.
    pub fn apply(&mut self, body: &Value) -> Result<Value, ApiError> {
        let kind = self.loaded.as_ref().map(|l| l.kind);
        let result = self.apply_inner(body);
        let hero = hero_field(body).map_or_else(|_| "?".to_owned(), |h| h.hero_type().to_string());
        let vessel = body
            .get("vessel_id")
            .and_then(Value::as_u64)
            .map_or_else(|| "?".to_owned(), |v| v.to_string());
        let name_len = body
            .get("name")
            .and_then(Value::as_str)
            .map_or(0, |n| n.trim().chars().count());
        let risk = if kind == Some(SaveKind::Sl2) {
            format!(
                " risk_accepted={}",
                if body.get("accept_ban_risk") == Some(&Value::Bool(true)) {
                    "yes"
                } else {
                    "no"
                }
            )
        } else {
            String::new()
        };
        let (level, outcome) = match &result {
            Ok(v) => (
                applog::Level::Info,
                format!("ok backup={}", v["backup"].as_str().unwrap_or("?")),
            ),
            Err(e) if e.code == "risk_acceptance_required" => (
                applog::Level::Warn,
                "risk_acceptance_required (the .sl2 was not touched)".to_owned(),
            ),
            Err(e) => (
                applog::Level::Warn,
                format!("failed {} ({}): {}", e.code, e.status, e.message),
            ),
        };
        applog::log(
            level,
            &format!(
                "add preset: path={} kind={} hero={hero} vessel={vessel} name_len={name_len}{risk} -> {outcome}",
                body.get("path").and_then(Value::as_str).unwrap_or("?"),
                kind.map_or("?", kind_key),
            ),
        );
        result
    }

    fn apply_inner(&mut self, body: &Value) -> Result<Value, ApiError> {
        let path = string_field(body, "path")?;
        let profile = uint_field(body, "profile")? as usize;
        let hero = hero_field(body)?;
        let vessel_id = u32::try_from(uint_field(body, "vessel_id")?)
            .map_err(|_| ApiError::bad("`vessel_id` out of range"))?;
        let name = string_field(body, "name")?.trim().to_owned();
        if name.is_empty() {
            return Err(ApiError::bad("`name` must not be empty"));
        }
        let handles = relics_field(body)?;

        let loaded = self.loaded.as_ref().ok_or_else(not_loaded)?;
        if Path::new(path) != loaded.path {
            return Err(ApiError::bad(
                "`path` is not the save that is currently loaded; load it first",
            ));
        }
        let accepted = match body.get("accept_ban_risk") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(ApiError::bad("`accept_ban_risk` must be true or false")),
        };
        let policy = if loaded.kind == SaveKind::Sl2 {
            if !accepted {
                return Err(ApiError::new(
                    409,
                    "risk_acceptance_required",
                    "Editing the .sl2 needs your explicit acceptance of the ban risk.",
                ));
            }
            WritePolicy::ALLOW_SL2
        } else {
            WritePolicy::CO2_ONLY
        };
        find_profile(loaded, profile)?;
        let request = BuildRequest {
            hero_type: hero.hero_type(),
            vessel_id,
            relics: handles,
            name,
        };
        let backup = apply_to_file_with(
            &loaded.path,
            loaded.kind,
            profile,
            &request,
            &*self.probe,
            policy,
        )
        .map_err(apply_error)?;
        let reloaded = self.load(path)?;
        Ok(json!({
            "backup": backup.to_string_lossy(),
            "loaded": reloaded,
        }))
    }
}

pub(crate) fn not_loaded() -> ApiError {
    ApiError::new(409, "not_loaded", "no save is loaded; load one first")
}

fn no_such_profile(index: usize) -> ApiError {
    ApiError::new(
        404,
        "no_such_profile",
        format!("profile {index} is not a populated profile of the loaded save"),
    )
}

pub(crate) fn find_profile(loaded: &LoadedSave, index: usize) -> Result<&LoadedProfile, ApiError> {
    loaded
        .profiles
        .iter()
        .find(|lp| lp.index == index)
        .ok_or_else(|| no_such_profile(index))
}

fn apply_error(e: ApplyError) -> ApiError {
    match e {
        ApplyError::GameRunning => ApiError::new(409, "game_running", e.to_string()),
        ApplyError::Sl2WriteRefused => ApiError::new(
            409,
            "risk_acceptance_required",
            "Editing the .sl2 needs your explicit acceptance of the ban risk.",
        ),
        ApplyError::PresetsFull(_) => ApiError::new(409, "presets_full", e.to_string()),
        ApplyError::NameTooLong { .. } | ApplyError::NameHasNul => {
            ApiError::new(400, "bad_name", e.to_string())
        }
        ApplyError::NoSuchProfile(_)
        | ApplyError::UnknownHero(_)
        | ApplyError::UnknownVessel { .. }
        | ApplyError::UnknownRelic(_) => ApiError::new(400, "invalid_build", e.to_string()),
        e => ApiError::new(500, "apply_failed", e.to_string()),
    }
}

fn effect_name(data: &GameData, effect_id: u32) -> String {
    data.regulation
        .effect(effect_id as i32)
        .and_then(|e| data.texts.effect_name(e.attach_text_id))
        .map_or_else(|| format!("Effect #{effect_id}"), str::to_owned)
}

fn effect_description(data: &GameData, effect_id: u32) -> Option<&str> {
    data.regulation
        .effect(effect_id as i32)
        .and_then(|e| data.texts.effect_description(e.attach_text_id))
}

/// Vessel name from the game's goods texts, `Vessel #id` when missing.
fn vessel_label(data: &GameData, vessel_id: u32) -> String {
    data.regulation
        .vessel(vessel_id as i32)
        .and_then(|v| data.texts.vessel_name(v.goods_id))
        .map_or_else(|| format!("Vessel #{vessel_id}"), str::to_owned)
}

/// Heroes other than `hero` that have each relic handle equipped in some
/// vessel loadout of the Profile, in hero order.
fn equipped_elsewhere(profile: &Profile, hero: Hero) -> HashMap<u32, Vec<Hero>> {
    let mut map: HashMap<u32, Vec<Hero>> = HashMap::new();
    for other in Hero::ALL.into_iter().filter(|&h| h != hero) {
        let Some(loadout) = profile.hero(other.hero_type()) else {
            continue;
        };
        for handle in loadout.vessels().flat_map(|v| v.relics).filter(|&h| h != 0) {
            let heroes = map.entry(handle).or_default();
            if !heroes.contains(&other) {
                heroes.push(other);
            }
        }
    }
    map
}

/// JSON of one build: vessel, slot colours and per-slot relics with names,
/// effects (curses flagged) and scores. `counted` is the score kept after the
/// game's stacking rules; `stacked` marks an effect that does not add up and
/// `stack` is how copies of it combine (`add`, `once`, `multiply`, `null` for
/// an exclusivity group or an inert effect).
fn build_json(
    rank: usize,
    build: &Build,
    data: &GameData,
    profile: &Profile,
    states: &HashMap<u32, Ownership>,
    elsewhere: &HashMap<u32, Vec<Hero>>,
) -> Value {
    let vessel = data.regulation.vessel(build.vessel_id as i32);
    let normal: Vec<Value> = vessel
        .map(|v| {
            v.normal_colors
                .iter()
                .map(|&c| colour_json(&data.texts, c.into()))
                .collect()
        })
        .unwrap_or_default();
    let deep: Vec<Value> = vessel
        .map(|v| {
            v.deep_colors
                .iter()
                .map(|&c| colour_json(&data.texts, c.into()))
                .collect()
        })
        .unwrap_or_default();
    let slots: Vec<Value> = build
        .slots
        .iter()
        .enumerate()
        .map(|(slot, placed)| {
            let Some(p) = placed else {
                return json!({"slot": slot, "deep": slot >= 3, "empty": true});
            };
            let relic = profile.relic(p.ga_handle);
            let colour = data.regulation.relic(p.relic_type as i32).map(|r| r.color);
            let effects: Vec<Value> = p
                .effects
                .iter()
                .map(|e| {
                    json!({
                        "effect_id": e.effect_id,
                        "name": effect_name(data, e.effect_id),
                        "description": effect_description(data, e.effect_id),
                        "curse": e.curse,
                        "score": e.base,
                        "counted": e.counted,
                        "stacked": e.counted < e.base,
                        "stack": e.stack.map(StackMode::as_str),
                        "inert": e.inert,
                    })
                })
                .collect();
            json!({
                "slot": slot,
                "deep": slot >= 3,
                "empty": false,
                "ga_handle": p.ga_handle,
                "relic_type": p.relic_type,
                "name": data.texts.relic_name(p.relic_type as i32)
                    .map_or_else(|| format!("Relic #{}", p.relic_type), str::to_owned),
                "caption": data.texts.relic_caption(p.relic_type as i32),
                "also_on": elsewhere.get(&p.ga_handle).map_or_else(Vec::new, |hs| {
                    hs.iter()
                        .map(|h| json!({"key": hero_key(*h), "name": format!("{h:?}")}))
                        .collect()
                }),
                "colour": colour.map(|c| colour_json(&data.texts, c.into())),
                "is_deep": relic.map(|r| r.is_deep),
                "score": p.score,
                "effects": effects,
            })
        })
        .collect();
    json!({
        "rank": rank,
        "vessel_id": build.vessel_id,
        "vessel_label": vessel_label(data, build.vessel_id),
        "vessel_ownership": ownership_key(
            states.get(&build.vessel_id).copied().unwrap_or(Ownership::Unknown),
        ),
        "slot_colours": {"normal": normal, "deep": deep},
        "score": build.score,
        "slots": slots,
        "handles": build.handles().map(|h| h.unwrap_or(0)),
    })
}

/// Adds `target_fit` to every placed normal relic of a build JSON: `{kind, labels,
/// others}` from the relic's non-curse effects against the target's `fits`
/// (see [`nr_core::target::relic_fit`]); `kind` is `neutral` when the target
/// has nothing to say about the relic.
fn attach_target_fit(build: &mut Value, fits: &HashMap<u32, Fit>) {
    let Some(slots) = build["slots"].as_array_mut() else {
        return;
    };
    // Deep relics ignore the target (random Depth of Night boss): no badge.
    for slot in slots
        .iter_mut()
        .filter(|s| s["empty"] == false && s["deep"] == false)
    {
        let ids: Vec<u32> = slot["effects"]
            .as_array()
            .map(|es| {
                es.iter()
                    .filter(|e| e["curse"] == false)
                    .filter_map(|e| e["effect_id"].as_u64().map(|id| id as u32))
                    .collect()
            })
            .unwrap_or_default();
        let fit = relic_fit(fits, &ids);
        slot["target_fit"] = json!({
            "kind": fit.kind.key(),
            "labels": fit.labels,
            "others": fit.others.iter()
                .map(|(k, l)| json!({"kind": k.key(), "label": l}))
                .collect::<Vec<_>>(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nr_core::save::profile::{HeroLoadout, LoadoutLayout, Relic, Vessel};

    fn probe(running: bool) -> Box<dyn GameProbe + Send> {
        Box::new(move || running)
    }

    fn state_with(data: Result<GameData, String>, running: bool) -> AppState {
        let (weights, _) = WeightProfile::builtin(None).unwrap();
        AppState::new(
            Located::default(),
            data,
            weights,
            WeightsInfo::default(),
            probe(running),
        )
    }

    fn empty_data() -> Result<GameData, String> {
        Ok(GameData {
            regulation: Regulation::default(),
            texts: Texts::default(),
            values: EffectValues::build(&Regulation::default()),
        })
    }

    fn profile() -> Profile {
        let relic = |handle, id| Relic {
            ga_handle: handle,
            real_item_id: id,
            is_deep: id >= 2_000_000,
            effects: [Some(1), None, None],
            curses: [None; 3],
            state_offset: 0,
        };
        Profile {
            player_name: "Tester".into(),
            murk: 0,
            relics: vec![relic(0xC000_0001, 100), relic(0xC000_0002, 2_000_100)],
            heroes: vec![HeroLoadout {
                hero_type: 3,
                cur_preset_idx: None,
                cur_vessel_id: 0,
                universal_vessels: vec![],
                hero_vessels: vec![Vessel {
                    vessel_id: 1000,
                    relics: [0; 6],
                }],
            }],
            presets: vec![],
            layout: LoadoutLayout {
                chunk_offset: 0,
                payload_size: 0,
                presets_offset: 0,
                preset_count: 0,
            },
            name_offset: 0,
            ownership: Default::default(),
        }
    }

    fn loaded(kind: SaveKind) -> LoadedSave {
        LoadedSave::new(
            PathBuf::from(format!("/x/{}", kind.file_name())),
            kind,
            None,
            vec![LoadedProfile {
                index: 2,
                profile: profile(),
            }],
            vec![],
        )
    }

    #[test]
    fn state_reports_install_game_and_kinds() {
        let mut located = Located::default();
        for kind in [SaveKind::Sl2, SaveKind::Co2] {
            located.saves.push(SaveCandidate {
                kind,
                path: PathBuf::from(kind.file_name()),
                steam_id: Some(7656),
                modified: Some(UNIX_EPOCH),
            });
        }
        let mut st = state_with(Err("nope".into()), true);
        st.saves = located.saves;
        let v = st.state();
        assert_eq!(v["install"], Value::Null);
        assert_eq!(v["game_running"], true);
        assert_eq!(v["game_data"]["ready"], false);
        assert_eq!(v["saves"][0]["needs_risk_acceptance"], true);
        assert_eq!(v["saves"][1]["needs_risk_acceptance"], false);
        assert_eq!(v["saves"][0]["writable"], true);
        assert_eq!(v["saves"][1]["writable"], true);
        assert_eq!(v["saves"][1]["steam_id"], "7656");
        assert_eq!(v["saves"][1]["modified"], 0);
        assert_eq!(v["loaded"], Value::Null);
    }

    #[test]
    fn load_rejects_missing_wrong_and_garbage_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut st = state_with(empty_data(), false);
        let missing = dir.path().join("NR0000.co2");
        assert_eq!(
            st.load(missing.to_str().unwrap()).unwrap_err().code,
            "unreadable"
        );
        let text = dir.path().join("notes.txt");
        fs::write(&text, b"x").unwrap();
        assert_eq!(
            st.load(text.to_str().unwrap()).unwrap_err().code,
            "not_a_save"
        );
        let junk = dir.path().join("NR0000.sl2");
        fs::write(&junk, b"definitely not a BND4").unwrap();
        let e = st.load(junk.to_str().unwrap()).unwrap_err();
        assert_eq!((e.status, e.code), (422, "unreadable"));
        assert!(st.loaded.is_none());
    }

    fn dmg() -> Mix {
        Mix::single(Objective::Damage)
    }

    #[test]
    fn failed_reload_drops_the_previous_save() {
        let mut st = state_with(empty_data(), false);
        st.loaded = Some(loaded(SaveKind::Co2));
        assert!(st.load("/definitely/missing/NR0000.co2").is_err());
        assert!(st.loaded.is_none());
        assert_eq!(
            st.builds(2, Hero::Ironeye, &dmg()).unwrap_err().code,
            "not_loaded"
        );
    }

    #[test]
    fn summary_counts_relics() {
        let v = loaded_json(&loaded(SaveKind::Co2));
        let p = &v["profiles"][0];
        assert_eq!(p["index"], 2);
        assert_eq!(p["player_name"], "Tester");
        assert_eq!(
            (p["relics"].as_u64(), p["deep_relics"].as_u64()),
            (Some(2), Some(1))
        );
        assert_eq!(p["normal_relics"], 1);
        assert_eq!(p["heroes"], json!([3]));
        assert_eq!(v["writable"], true);
    }

    #[test]
    fn builds_are_cached_per_key_until_reload() {
        let mut st = state_with(empty_data(), false);
        st.loaded = Some(loaded(SaveKind::Co2));
        let first = st.builds(2, Hero::Ironeye, &dmg()).unwrap();
        assert_eq!(first["cached"], false);
        assert_eq!(first["builds"], json!([]));
        assert_eq!(first["count"], 5);
        assert_eq!(first["mix"], json!({"damage": 100.0}));
        assert_eq!(first["hero_in_profile"], true);
        let again = st.builds(2, Hero::Ironeye, &dmg()).unwrap();
        assert_eq!(again["cached"], true);
        // Another mix, another count and another hero are other keys; the
        // same mix written on another scale is the same key.
        let two = Mix::parse("damage:2,survivability:3").unwrap();
        assert_eq!(st.builds(2, Hero::Ironeye, &two).unwrap()["cached"], false);
        let same = Mix::parse("damage:40,survivability:60").unwrap();
        assert_eq!(st.builds(2, Hero::Ironeye, &same).unwrap()["cached"], true);
        let three = st
            .builds_for(2, Hero::Ironeye, &dmg(), None, None, 3)
            .unwrap();
        assert_eq!(
            (three["count"].as_u64(), three["cached"].as_bool()),
            (Some(3), Some(false))
        );
        assert_eq!(st.loaded.as_ref().unwrap().cache.len(), 3);
        st.builds(2, Hero::Wylder, &dmg()).unwrap();
        assert_eq!(st.loaded.as_ref().unwrap().cache.len(), 4);
        let bad = st
            .builds_for(2, Hero::Ironeye, &dmg(), None, None, 0)
            .unwrap_err();
        assert_eq!(bad.status, 400);
        let bad = st
            .builds_for(2, Hero::Ironeye, &dmg(), None, None, 11)
            .unwrap_err();
        assert_eq!(bad.status, 400);
        assert_eq!(st.loaded.as_ref().unwrap().cache.len(), 4);
        // Reloading replaces the whole loaded save, cache included.
        let _ = st.load("/missing/NR0000.co2");
        st.loaded = Some(loaded(SaveKind::Co2));
        assert!(st.loaded.as_ref().unwrap().cache.is_empty());
    }

    #[test]
    fn builds_error_states() {
        let mut st = state_with(Err("no install".into()), false);
        st.loaded = Some(loaded(SaveKind::Co2));
        assert_eq!(
            st.builds(2, Hero::Wylder, &dmg()).unwrap_err().code,
            "no_game_data"
        );
        let mut st = state_with(empty_data(), false);
        st.loaded = Some(loaded(SaveKind::Co2));
        assert_eq!(
            st.builds(5, Hero::Wylder, &dmg()).unwrap_err().code,
            "no_such_profile"
        );
    }

    /// Ironeye with vessel 1000 (all slots Red) and 1001 (Red normal slots,
    /// Blue deep slots) and five Red relics: normal 1-2, deep 3-5, plus a
    /// relic whose effect row is missing (not a candidate).
    fn pin_state() -> AppState {
        use nr_core::gamedata::regulation::{EffectParam, RelicParam, VesselParam};
        let relic_row = |id, is_deep| RelicParam {
            id,
            color: 0,
            is_deep,
            effect_tables: [0; 3],
            curse_tables: [0; 3],
        };
        let vessel_row = |id, deep: i8| VesselParam {
            id,
            hero_type: 3,
            normal_colors: [0; 3],
            deep_colors: [deep; 3],
            unlock_flag: 0,
            goods_id: 0,
        };
        let effect = EffectParam {
            id: 1,
            passive_sp_effect_ids: [0; 3],
            compatibility_id: -1,
            exclusivity_id: -1,
            attach_text_id: 0,
            is_strongest_effect: false,
            is_lower_value_stronger: false,
            is_debuff: false,
            displayed_modifier_value: 0,
            permanent_sp_effect_id: 0,
            allow_heroes: [true; 10],
        };
        let regulation = Regulation::from_rows(
            vec![relic_row(100, false), relic_row(2_000_100, true)],
            vec![vessel_row(1000, 0), vessel_row(1001, 1)],
            vec![effect],
        );
        let data = Ok(GameData {
            values: EffectValues::build(&regulation),
            regulation,
            texts: Texts::default(),
        });
        let mut st = state_with(data, false);
        let mut p = profile();
        let relic = |handle: u32, id, effect| Relic {
            ga_handle: handle,
            real_item_id: id,
            is_deep: id >= 2_000_000,
            effects: [Some(effect), None, None],
            curses: [None; 3],
            state_offset: 0,
        };
        p.relics = vec![
            relic(0xC000_0001, 100, 1),
            relic(0xC000_0002, 100, 1),
            relic(0xC000_0003, 2_000_100, 1),
            relic(0xC000_0004, 2_000_100, 1),
            relic(0xC000_0005, 2_000_100, 1),
            relic(0xC000_0007, 2_000_100, 1),
            relic(0xC000_00F0, 100, 777),
        ];
        p.heroes[0].hero_vessels = vec![
            Vessel {
                vessel_id: 1000,
                relics: [0; 6],
            },
            Vessel {
                vessel_id: 1001,
                relics: [0; 6],
            },
        ];
        st.loaded = Some(LoadedSave::new(
            PathBuf::from("/x/NR0000.co2"),
            SaveKind::Co2,
            None,
            vec![LoadedProfile {
                index: 2,
                profile: p,
            }],
            vec![],
        ));
        st
    }

    fn handles_in(v: &Value) -> Vec<Vec<u64>> {
        v["builds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| {
                b["handles"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(Value::as_u64)
                    .filter(|&h| h != 0)
                    .collect()
            })
            .collect()
    }

    #[test]
    fn pins_are_validated() {
        let mut st = pin_state();
        let mut pinned =
            |pins: &[u32]| st.builds_pinned(2, Hero::Ironeye, &dmg(), None, None, 5, pins, &[]);
        let many = [1, 2, 3, 4, 5, 6].map(|n| 0xC000_0000 + n);
        let e = pinned(&many).unwrap_err();
        assert_eq!(e.status, 400);
        assert!(e.message.contains("at most 5"), "{}", e.message);
        let e = pinned(&[0xC000_0001, 0xC000_0001]).unwrap_err();
        assert_eq!(e.status, 400);
        assert!(e.message.contains("more than once"), "{}", e.message);
        let e = pinned(&[0xDEAD_BEEF]).unwrap_err();
        assert_eq!(e.status, 400);
        assert!(e.message.contains("not a relic of this profile"));
        let e = pinned(&[0xC000_00F0]).unwrap_err();
        assert_eq!(e.status, 400);
        assert!(e.message.contains("cannot be used by ironeye"));
        assert!(pinned(&[0xC000_0001; 0]).is_ok());
        assert!(st.loaded.as_ref().unwrap().cache.len() <= 1);
    }

    #[test]
    fn pinned_builds_keep_the_pins_and_have_their_own_cache_entries() {
        let mut st = pin_state();
        let (h2, h3) = (0xC000_0002_u32, 0xC000_0003_u32);
        let plain = st.builds(2, Hero::Ironeye, &dmg()).unwrap();
        assert_eq!(
            (plain["cached"].as_bool(), plain["pins"].clone()),
            (Some(false), json!([]))
        );
        assert_eq!(plain["pin_conflicts"], json!([]));
        assert_eq!(plain["pin_message"], Value::Null);
        let both = |st: &mut AppState, pins: &[u32]| {
            st.builds_pinned(2, Hero::Ironeye, &dmg(), None, None, 5, pins, &[])
                .unwrap()
        };
        let one = both(&mut st, &[h3]);
        assert_eq!(one["cached"], false);
        assert_eq!(one["pins"], json!([h3]));
        let builds = handles_in(&one);
        assert!(!builds.is_empty());
        assert!(builds.iter().all(|b| b.contains(&u64::from(h3))));
        assert_eq!(st.loaded.as_ref().unwrap().cache.len(), 2);
        // Same pins, same entry, whatever their order; other pins, other entry.
        assert_eq!(both(&mut st, &[h3])["cached"], true);
        let two = both(&mut st, &[h3, h2]);
        assert_eq!(two["cached"], false);
        assert_eq!(both(&mut st, &[h2, h3])["cached"], true);
        assert_eq!(two["pins"], json!([h2, h3]));
        assert!(
            handles_in(&two)
                .iter()
                .all(|b| b.contains(&u64::from(h2)) && b.contains(&u64::from(h3)))
        );
        assert_eq!(st.loaded.as_ref().unwrap().cache.len(), 3);
    }

    #[test]
    fn exclusions_are_validated_keyed_echoed_and_never_returned() {
        let mut st = pin_state();
        let (h1, h2, h3, h4) = (
            0xC000_0001_u32,
            0xC000_0002_u32,
            0xC000_0003_u32,
            0xC000_0004_u32,
        );
        let run = |st: &mut AppState, pins: &[u32], ex: &[u32]| {
            st.builds_pinned(2, Hero::Ironeye, &dmg(), None, None, 5, pins, ex)
        };
        let e = run(&mut st, &[], &[h1, h1]).unwrap_err();
        assert_eq!(e.status, 400);
        assert!(e.message.contains("more than once"));
        let e = run(&mut st, &[], &[0xDEAD_BEEF]).unwrap_err();
        assert_eq!(e.status, 400);
        assert!(e.message.contains("not a relic of this profile"));
        let e = run(&mut st, &[h3], &[h3]).unwrap_err();
        assert_eq!(e.status, 400);
        assert!(e.message.contains("also locked"));
        let many: Vec<u32> = (0..=MAX_EXCLUDED as u32).collect();
        let e = run(&mut st, &[], &many).unwrap_err();
        assert_eq!(e.status, 400);
        assert!(e.message.contains("at most 300"));
        assert_eq!(st.loaded.as_ref().unwrap().cache.len(), 0);
        // No exclusion is the plain answer; an exclusion has its own entry.
        let plain = run(&mut st, &[], &[]).unwrap();
        assert_eq!(plain["excluded"], json!([]));
        assert_eq!(plain["pool_message"], Value::Null);
        assert_eq!(
            handles_in(&plain),
            handles_in(&st.builds(2, Hero::Ironeye, &dmg()).unwrap())
        );
        let first: Vec<u64> = handles_in(&plain)[0].clone();
        let gone = first.iter().copied().find(|&h| h != 0).unwrap() as u32;
        let ex = run(&mut st, &[], &[gone]).unwrap();
        assert_eq!(
            (ex["cached"].clone(), ex["excluded"].clone()),
            (json!(false), json!([gone]))
        );
        assert!(
            handles_in(&ex)
                .iter()
                .all(|b| !b.contains(&u64::from(gone)))
        );
        assert_eq!(run(&mut st, &[], &[gone]).unwrap()["cached"], true);
        assert_eq!(st.loaded.as_ref().unwrap().cache.len(), 2);
        // Order does not matter; a different set is a different entry.
        let two = run(&mut st, &[], &[h2, h1]).unwrap();
        assert_eq!(two["excluded"], json!([h1, h2]));
        assert_eq!(run(&mut st, &[], &[h1, h2]).unwrap()["cached"], true);
        // Pool exhaustion: every deep relic excluded leaves three deep slots empty.
        let all_deep = run(&mut st, &[], &[h3, h4, 0xC000_0005]).unwrap();
        assert!(handles_in(&all_deep)[0].iter().filter(|&&h| h != 0).count() < RELIC_SLOTS);
        let msg = all_deep["pool_message"].as_str().unwrap();
        assert!(
            msg.starts_with("No more alternatives for 3 slot(s)"),
            "{msg}"
        );
        assert!(msg.ends_with("clear the locks to start over"));
    }

    #[test]
    fn pin_conflict_gives_no_builds_and_a_machine_readable_reason() {
        let mut st = pin_state();
        let h3 = 0xC000_0003_u32;
        // Vessel 1001 has no deep slot that takes this Red deep relic.
        let v = st
            .builds_pinned(2, Hero::Ironeye, &dmg(), Some(1001), None, 5, &[h3], &[])
            .unwrap();
        assert_eq!(v["builds"], json!([]));
        assert_eq!(v["pins"], json!([h3]));
        assert_eq!(
            v["pin_conflicts"],
            json!([{
                "code": "colour",
                "message": "1 locked deep Red relic but the vessel has 0 deep slots that take Red",
                "vessel_ids": [1001],
            }])
        );
        assert_eq!(
            v["pin_message"],
            "The locked relics do not fit this vessel: 1 locked deep Red relic but the vessel has 0 deep slots that take Red"
        );
        assert!(
            st.loaded.as_ref().unwrap().cache.is_empty(),
            "conflicts are not cached"
        );
        // Without a vessel, the vessels that can host the pin compete.
        let v = st
            .builds_pinned(2, Hero::Ironeye, &dmg(), None, None, 5, &[h3], &[])
            .unwrap();
        assert_eq!(v["pin_conflicts"], json!([]));
        let builds = v["builds"].as_array().unwrap();
        assert!(!builds.is_empty() && builds.iter().all(|b| b["vessel_id"] == 1000));
        // When no vessel can: a message for the whole choice.
        let mut st = pin_state();
        st.loaded.as_mut().unwrap().profiles[0].profile.heroes[0]
            .hero_vessels
            .clear();
        st.loaded.as_mut().unwrap().profiles[0].profile.heroes[0]
            .hero_vessels
            .push(Vessel {
                vessel_id: 1001,
                relics: [0; 6],
            });
        let v = st
            .builds_pinned(2, Hero::Ironeye, &dmg(), None, None, 5, &[h3], &[])
            .unwrap();
        assert_eq!(v["builds"], json!([]));
        assert!(
            v["pin_message"]
                .as_str()
                .unwrap()
                .starts_with("No usable vessel can hold all the locked relics: ")
        );
    }

    #[test]
    fn heroes_list_marks_profile_membership() {
        let mut st = state_with(empty_data(), false);
        assert_eq!(
            st.heroes(None).unwrap()["heroes"].as_array().unwrap().len(),
            10
        );
        assert_eq!(st.heroes(Some(2)).unwrap_err().code, "not_loaded");
        st.loaded = Some(loaded(SaveKind::Co2));
        let v = st.heroes(Some(2)).unwrap();
        assert_eq!(v["heroes"][2]["key"], "ironeye");
        assert_eq!(v["heroes"][2]["in_profile"], true);
        assert_eq!(v["heroes"][0]["in_profile"], false);
    }

    /// Two vessels Ironeye owns (one hero vessel, one universal) and one whose
    /// ownership the save does not show, all with "any" slots, six relics.
    fn picker_state() -> AppState {
        use nr_core::gamedata::regulation::{EffectParam, RelicParam, VesselParam};
        let relic_param = |id: i32, is_deep: bool| RelicParam {
            id,
            color: 0,
            is_deep,
            effect_tables: [-1; 3],
            curse_tables: [-1; 3],
        };
        let vessel_param = |id: i32, hero_type: i8, unlock_flag: i32| VesselParam {
            id,
            hero_type,
            normal_colors: [4; 3],
            deep_colors: [4; 3],
            unlock_flag,
            goods_id: 5,
        };
        let effect = EffectParam {
            id: 1,
            passive_sp_effect_ids: [0; 3],
            compatibility_id: -1,
            exclusivity_id: -1,
            attach_text_id: 1,
            is_strongest_effect: false,
            is_lower_value_stronger: false,
            is_debuff: false,
            displayed_modifier_value: 0,
            permanent_sp_effect_id: -1,
            allow_heroes: [true; 10],
        };
        let regulation = Regulation::from_rows(
            vec![relic_param(100, false), relic_param(2_000_100, true)],
            vec![
                vessel_param(3000, 3, 0),
                vessel_param(19000, 0, 0),
                vessel_param(3001, 3, 70_000),
            ],
            vec![effect],
        );
        let values = EffectValues::build(&regulation);
        let data = Ok(GameData {
            regulation,
            texts: Texts::default(),
            values,
        });
        let mut st = state_with(data, false);
        st.weights =
            WeightProfile::load("version = 1\n[default.damage.effects]\n1 = 5\n", None, None)
                .unwrap()
                .0;
        let mut p = profile();
        p.relics = (1..=6u32)
            .map(|i| Relic {
                ga_handle: 0xC000_0000 + i,
                real_item_id: if i <= 3 { 100 } else { 2_000_100 },
                is_deep: i > 3,
                effects: [Some(1), None, None],
                curses: [None; 3],
                state_offset: 0,
            })
            .collect();
        p.heroes[0].universal_vessels = vec![Vessel {
            vessel_id: 19000,
            relics: [0xC000_0001, 0xC000_0004, 0, 0, 0, 0],
        }];
        p.heroes[0].hero_vessels = vec![
            Vessel {
                vessel_id: 3000,
                relics: [0; 6],
            },
            Vessel {
                vessel_id: 3001,
                relics: [0; 6],
            },
        ];
        let mut l = loaded(SaveKind::Co2);
        l.profiles[0].profile = p;
        st.loaded = Some(l);
        st
    }

    #[test]
    fn vessel_picker_lists_vessels_and_builds_for_a_universal_one() {
        let mut st = picker_state();
        let v = st
            .builds_for(2, Hero::Ironeye, &dmg(), Some(19000), None, 5)
            .unwrap();
        let listed: Vec<_> = v["vessels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["vessel_id"].as_u64().unwrap(),
                    e["universal"].as_bool().unwrap(),
                    e["ownership"].as_str().unwrap().to_owned(),
                    e["equipped"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                (19000, true, "owned".into(), 2),
                (3000, false, "owned".into(), 0),
                (3001, false, "unknown".into(), 0),
            ]
        );
        assert_eq!(v["vessels"][0]["label"], "Vessel #19000");
        assert_eq!(v["vessels"][0]["slot_colours"]["deep"][2]["name"], "any");
        assert_eq!(v["vessel"]["vessel_id"], 19000);
        let builds = v["builds"].as_array().unwrap();
        assert!(!builds.is_empty());
        assert!(builds.iter().all(|b| b["vessel_id"] == 19000));
        // Without a vessel the response has none selected.
        let all = st.builds(2, Hero::Ironeye, &dmg()).unwrap();
        assert_eq!(all["vessel"], Value::Null);
    }

    #[test]
    fn vessel_must_be_an_owned_vessel_of_the_hero() {
        let mut st = picker_state();
        for id in [7, 3001] {
            let e = st
                .builds_for(2, Hero::Ironeye, &dmg(), Some(id), None, 5)
                .unwrap_err();
            assert_eq!((e.status, e.code), (400, "bad_request"), "vessel {id}");
        }
        // 3000 belongs to Ironeye only.
        let e = st
            .builds_for(2, Hero::Wylder, &dmg(), Some(3000), None, 5)
            .unwrap_err();
        assert_eq!(e.status, 400);
        assert!(st.loaded.as_ref().unwrap().cache.is_empty());
    }

    #[test]
    fn builds_are_cached_per_vessel() {
        let mut st = picker_state();
        let d = &dmg();
        let cached = |v: &Value| v["cached"].as_bool().unwrap();
        assert!(!cached(
            &st.builds_for(2, Hero::Ironeye, d, None, None, 5).unwrap()
        ));
        assert!(!cached(
            &st.builds_for(2, Hero::Ironeye, d, Some(19000), None, 5)
                .unwrap()
        ));
        assert!(!cached(
            &st.builds_for(2, Hero::Ironeye, d, Some(3000), None, 5)
                .unwrap()
        ));
        assert_eq!(st.loaded.as_ref().unwrap().cache.len(), 3);
        assert!(cached(
            &st.builds_for(2, Hero::Ironeye, d, Some(19000), None, 5)
                .unwrap()
        ));
        assert_eq!(st.loaded.as_ref().unwrap().cache.len(), 3);
    }

    /// `picker_state` with effect 1 weighted as holy attack (5 per copy).
    fn holy_state() -> AppState {
        let mut st = picker_state();
        st.weights = WeightProfile::load(
            "version = 1\n[effects]\n1 = \"holy_attack\"\n[default.damage.categories]\nholy_attack = 5\n\
             [default.survivability.categories]\nholy_attack = 5\n",
            None,
            None,
        )
        .unwrap()
        .0;
        st
    }

    fn top_score(v: &Value) -> f64 {
        v["builds"][0]["score"].as_f64().unwrap()
    }

    /// (deep slot, relic score) of every relic of every build, by handle.
    fn relic_scores(v: &Value) -> HashMap<u64, (bool, f64)> {
        let mut out = HashMap::new();
        for b in v["builds"].as_array().unwrap() {
            for s in b["slots"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|s| s["empty"] == false)
            {
                out.insert(
                    s["ga_handle"].as_u64().unwrap(),
                    (s["deep"] == true, s["score"].as_f64().unwrap()),
                );
            }
        }
        out
    }

    /// Relics in both runs: normal ones scale by `factor`, deep ones are
    /// bit for bit the untargeted ones. Returns (normal, deep) counts compared.
    fn assert_target_steers_normal_only(none: &Value, tri: &Value, factor: f64) -> (usize, usize) {
        let (a, b) = (relic_scores(none), relic_scores(tri));
        let (mut normal, mut deep) = (0, 0);
        for (h, (is_deep, score)) in &b {
            let Some((_, before)) = a.get(h) else {
                continue;
            };
            if *is_deep {
                assert_eq!(score.to_bits(), before.to_bits(), "deep relic {h}");
                deep += 1;
            } else if *before != 0.0 {
                assert!((score / before - factor).abs() < 1e-9, "normal relic {h}");
                normal += 1;
            }
        }
        (normal, deep)
    }

    /// Factor Tricephalos applies to holy weights (the build here is holy).
    fn holy_factor() -> f64 {
        let set = TargetSet::builtin();
        let group = set.damage_groups.iter().find(|g| g.name == "holy").unwrap();
        set.damage_factor(group, set.get("tricephalos").unwrap())
    }

    #[test]
    fn target_rescales_damage_builds_and_is_cached_apart() {
        let mut st = holy_state();
        let d = &dmg();
        let none = st.builds_for(2, Hero::Ironeye, d, None, None, 5).unwrap();
        let tri = st
            .builds_for(2, Hero::Ironeye, d, None, Some("tricephalos"), 5)
            .unwrap();
        let jaw = st
            .builds_for(2, Hero::Ironeye, d, None, Some("gaping-jaw"), 5)
            .unwrap();
        // Holy +35 % against Tricephalos, neutral against Gaping Jaw.
        assert!(holy_factor() > 1.5);
        let (normal, deep) = assert_target_steers_normal_only(&none, &tri, holy_factor());
        assert!(
            normal > 0 && deep > 0,
            "compared {normal} normal, {deep} deep"
        );
        for slot in tri["builds"][0]["slots"].as_array().unwrap() {
            if slot["empty"] == true {
                continue;
            }
            assert_eq!(
                slot.get("target_fit").is_some(),
                slot["deep"] == false,
                "badge on normal relics only"
            );
        }
        assert_eq!(top_score(&jaw).to_bits(), top_score(&none).to_bits());
        assert_eq!(none["target"], Value::Null);
        assert_eq!(tri["target"], "tricephalos");
        assert_eq!(tri["builds"][0]["target"], "tricephalos");
        assert_eq!(none["builds"][0]["target"], Value::Null);
        assert_eq!(st.loaded.as_ref().unwrap().cache.len(), 3);
        let again = st
            .builds_for(2, Hero::Ironeye, d, None, Some("tricephalos"), 5)
            .unwrap();
        assert_eq!(again["cached"], true);
        assert_eq!(st.loaded.as_ref().unwrap().cache.len(), 3);
    }

    #[test]
    fn target_scales_every_objective_of_a_mix_with_a_damage_share() {
        let mut st = holy_state();
        // Effect 1 weighs 5 for both Damage and Survivability.
        let surv = Mix::single(Objective::Survivability);
        let plain = st
            .builds_for(2, Hero::Ironeye, &surv, None, None, 5)
            .unwrap();
        let with = st
            .builds_for(2, Hero::Ironeye, &surv, None, Some("tricephalos"), 5)
            .unwrap();
        assert_eq!(top_score(&with).to_bits(), top_score(&plain).to_bits());
        assert_eq!(with["target"], Value::Null);
        assert_eq!(with["cached"], true, "shares the untargeted entry");
        // A 50/50 mix: the target applies to every objective's weight of the
        // effect, strengthened by `mix_gain` for the missing Damage share.
        let half = Mix::parse("damage:50,survivability:50").unwrap();
        let none = st
            .builds_for(2, Hero::Ironeye, &half, None, None, 5)
            .unwrap();
        let tri = st
            .builds_for(2, Hero::Ironeye, &half, None, Some("tricephalos"), 5)
            .unwrap();
        let shaped = TargetSet::builtin().shaped(holy_factor(), 0.5);
        assert!(
            shaped > holy_factor(),
            "half a Damage share boosts the factor"
        );
        let (normal, deep) = assert_target_steers_normal_only(&none, &tri, shaped);
        assert!(
            normal > 0 && deep > 0,
            "compared {normal} normal, {deep} deep"
        );
        assert_eq!(tri["target"], "tricephalos");
        // Separate scores: both objectives are tuned for the normal relics
        // (effect 1 weighs 5 in each), so they move together.
        let scores = &tri["builds"][0]["objective_scores"];
        let plain_scores = &none["builds"][0]["objective_scores"];
        let moved = |o: &str| scores[o].as_f64().unwrap() / plain_scores[o].as_f64().unwrap();
        assert!((moved("damage") - moved("survivability")).abs() < 1e-9);
        assert!(moved("damage") > 1.0);
        assert_eq!(scores.as_object().unwrap().len(), 2);
    }

    #[test]
    fn unknown_target_is_a_bad_request() {
        let mut st = holy_state();
        let e = st
            .builds_for(2, Hero::Ironeye, &dmg(), None, Some("nobody"), 5)
            .unwrap_err();
        assert_eq!((e.status, e.code), (400, "bad_request"));
        assert!(st.loaded.as_ref().unwrap().cache.is_empty());
    }

    fn placed(handle: u32) -> nr_core::optimise::PlacedRelic {
        nr_core::optimise::PlacedRelic {
            ga_handle: handle,
            relic_type: 100,
            score: 1.0,
            effects: vec![nr_core::optimise::EffectContribution {
                effect_id: 1,
                curse: false,
                base: 1.0,
                counted: 1.0,
                inert: false,
                stack: None,
            }],
        }
    }

    #[test]
    fn build_json_falls_back_without_texts_and_lists_other_heroes() {
        let mut p = profile();
        p.heroes.push(HeroLoadout {
            hero_type: 1,
            cur_preset_idx: None,
            cur_vessel_id: 0,
            universal_vessels: vec![Vessel {
                vessel_id: 1,
                relics: [0xC000_0001, 0, 0, 0, 0, 0],
            }],
            hero_vessels: vec![Vessel {
                vessel_id: 2,
                relics: [0xC000_0001, 0, 0, 0, 0, 0],
            }],
        });
        let data = empty_data().unwrap();
        let mut slots: [Option<_>; RELIC_SLOTS] = Default::default();
        slots[0] = Some(placed(0xC000_0001));
        slots[1] = Some(placed(0xC000_0002));
        let build = Build {
            vessel_id: 1004,
            slots,
            score: 2.0,
        };
        let elsewhere = equipped_elsewhere(&p, Hero::Ironeye);
        let v = build_json(1, &build, &data, &p, &HashMap::new(), &elsewhere);
        assert_eq!(v["vessel_label"], "Vessel #1004");
        let (a, b) = (&v["slots"][0], &v["slots"][1]);
        assert_eq!(a["name"], "Relic #100");
        assert_eq!(a["caption"], Value::Null);
        assert_eq!(a["effects"][0]["name"], "Effect #1");
        assert_eq!(a["effects"][0]["description"], Value::Null);
        // Listed once although two vessels of Wylder hold it.
        assert_eq!(a["also_on"], json!([{"key": "wylder", "name": "Wylder"}]));
        assert_eq!(b["also_on"], json!([]));
        // The hero being optimised is never listed against itself.
        assert!(equipped_elsewhere(&p, Hero::Wylder).is_empty());
    }

    #[test]
    fn target_fit_marks_each_placed_relic_by_its_strongest_effect() {
        use nr_core::target::FitKind;
        let fit = |kind, label: &str, factor| Fit {
            kind,
            label: label.into(),
            factor,
        };
        let fits = HashMap::from([
            (1, fit(FitKind::Weak, "Holy", 3.3)),
            (2, fit(FitKind::Resisted, "Fire", 0.2)),
            (3, fit(FitKind::StatusLow, "Sleep", 2.5)),
        ]);
        let effect = |id: u32, curse: bool| json!({"effect_id": id, "curse": curse});
        let mut build = json!({"slots": [
            {"slot": 0, "deep": false, "empty": false, "effects": [effect(2, false), effect(1, false), effect(3, false)]},
            {"slot": 1, "deep": false, "empty": false, "effects": [effect(9, false), effect(2, true)]},
            {"slot": 2, "deep": false, "empty": true},
            {"slot": 3, "deep": true, "empty": false, "effects": [effect(1, false)]},
        ]});
        attach_target_fit(&mut build, &fits);
        let s = &build["slots"];
        assert_eq!(s[0]["target_fit"]["kind"], "weak");
        assert_eq!(s[0]["target_fit"]["labels"], json!(["Holy"]));
        assert_eq!(
            s[0]["target_fit"]["others"],
            json!([{"kind": "status_low", "label": "Sleep"}, {"kind": "resisted", "label": "Fire"}])
        );
        // A curse is not a benefit: a relic whose only touched effect is a curse is neutral.
        assert_eq!(s[1]["target_fit"]["kind"], "neutral");
        assert_eq!(s[1]["target_fit"]["labels"], json!([]));
        assert!(s[2].get("target_fit").is_none(), "empty slots carry none");
        assert!(
            s[3].get("target_fit").is_none(),
            "deep relics ignore the target: no badge"
        );
    }

    #[test]
    fn colour_legend_falls_back_to_app_names() {
        let legend = colour_legend(&Texts::default());
        let labels: Vec<_> = legend
            .iter()
            .map(|c| c["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels, ["Red", "Blue", "Yellow", "Green", "Any"]);
        assert!(legend.iter().all(|c| c["from_game_text"] == false));
        assert_eq!(colour_json(&Texts::default(), 9)["label"], "Unknown");
    }

    fn body(path: &str) -> Value {
        json!({"path": path, "profile": 2, "hero": "ironeye", "vessel_id": 1000,
               "relics": [0xC000_0001u32, 0, 0, 0, 0, 0], "name": "NR test"})
    }

    #[test]
    fn apply_needs_the_ban_risk_acceptance_for_sl2() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("NR0000.sl2");
        fs::write(&path, b"unused: nothing may be read or written").unwrap();
        let mut st = state_with(empty_data(), false);
        let mut l = loaded(SaveKind::Sl2);
        l.path = path.clone();
        st.loaded = Some(l);
        for extra in [json!(null), json!(false)] {
            let mut b = body(path.to_str().unwrap());
            b["accept_ban_risk"] = extra;
            let e = st.apply(&b).unwrap_err();
            assert_eq!((e.status, e.code), (409, "risk_acceptance_required"));
            assert_eq!(
                e.message,
                "Editing the .sl2 needs your explicit acceptance of the ban risk."
            );
        }
        let e = st.apply(&body(path.to_str().unwrap())).unwrap_err();
        assert_eq!(e.code, "risk_acceptance_required");
        let mut b = body(path.to_str().unwrap());
        b["accept_ban_risk"] = json!("yes");
        assert_eq!(st.apply(&b).unwrap_err().code, "bad_request");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        // Accepted, the game check still comes first.
        let mut st = state_with(empty_data(), true);
        let mut l = loaded(SaveKind::Sl2);
        l.path = path.clone();
        st.loaded = Some(l);
        let mut b = body(path.to_str().unwrap());
        b["accept_ban_risk"] = json!(true);
        let e = st.apply(&b).unwrap_err();
        assert_eq!((e.status, e.code), (409, "game_running"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn apply_validates_input_and_loaded_path() {
        let mut st = state_with(empty_data(), false);
        assert_eq!(
            st.apply(&body("/x/NR0000.co2")).unwrap_err().code,
            "not_loaded"
        );
        st.loaded = Some(loaded(SaveKind::Co2));
        assert_eq!(
            st.apply(&body("/other/NR0000.co2")).unwrap_err().code,
            "bad_request"
        );
        let mut b = body("/x/NR0000.co2");
        b["relics"] = json!([1, 2]);
        assert_eq!(st.apply(&b).unwrap_err().code, "bad_request");
        let mut b = body("/x/NR0000.co2");
        b["hero"] = json!("nobody");
        assert_eq!(st.apply(&b).unwrap_err().code, "bad_request");
        let mut b = body("/x/NR0000.co2");
        b["name"] = json!("  ");
        assert_eq!(st.apply(&b).unwrap_err().code, "bad_request");
        let mut b = body("/x/NR0000.co2");
        b["profile"] = json!(9);
        assert_eq!(st.apply(&b).unwrap_err().code, "no_such_profile");
    }

    #[test]
    fn apply_reports_a_running_game() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("NR0000.co2");
        fs::write(&path, b"unused: the game check comes first").unwrap();
        let mut st = state_with(empty_data(), true);
        let mut l = loaded(SaveKind::Co2);
        l.path = path.clone();
        st.loaded = Some(l);
        let e = st.apply(&body(path.to_str().unwrap())).unwrap_err();
        assert_eq!((e.status, e.code), (409, "game_running"));
    }

    #[test]
    fn hero_and_objective_parsing() {
        assert_eq!(parse_hero("3"), Some(Hero::Ironeye));
        assert_eq!(parse_hero("Undertaker"), Some(Hero::Undertaker));
        assert_eq!(parse_hero("11"), None);
        assert_eq!(parse_hero("0"), None);
        assert_eq!(parse_objective("SUPPORT"), Some(Objective::Support));
        assert_eq!(parse_objective("Exploration"), Some(Objective::Exploration));
        assert_eq!(parse_objective("tank"), None);
    }
}
