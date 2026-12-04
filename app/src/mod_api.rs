//! "Apply in game": the app side of the in-game mod in the HTTP API.
//!
//! [`ModIntegration`] holds the optional [`ModLink`] (started by
//! [`crate::cli`] at startup) and the EAC check. `/api/state` reports the mod
//! through [`AppState::mod_json`]. `POST /api/mod/apply` validates a build
//! against the loaded profile, refuses under Easy Anti-Cheat and while no
//! character is loaded in the game, translates the save's relic handles to the
//! game's by content ([`crate::probe_api::handle_map`]), sends the request to
//! the mod and waits for its answer; `POST /api/mod/undo` restores the last
//! in-game apply. A request is a **dry run unless it says `dry_run: false`**
//! (ADR 0008: no screen detection; the hero comes from the app's picker; the
//! player applies from the Hold with the Relic Rites screen closed; the app
//! forwards a real apply only after the user acknowledged once that the mod
//! may edit the running game, see [`crate::ack`] and ADR 0014). The save file
//! is never touched on this path.
//!
//! The hero the mod reports (`ModLink::state`) is information only
//! (CONTEXT.md).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use nr_core::save::profile::Ownership;
use nr_core::weights::Hero;
use nr_proto::{ApplyPlan, RelicsSnapshot};
use serde_json::{Value, json};

use crate::ack;
use crate::api::{
    ApiError, AppState, find_profile, hero_field, hero_key, not_loaded, relics_field, uint_field,
    vessel_states,
};
use crate::applog;
use crate::eac::{EacState, eac_running};
use crate::modlink::{ApplyOutcome, ModLink};
use crate::probe_api::handle_map::Translation;
use crate::ttl::CachedCheck;

/// How long `POST /api/mod/apply` waits for the mod's answer.
pub const DEFAULT_APPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// The link to the in-game mod, what the UI shows about it, and the EAC check.
pub struct ModIntegration {
    /// The running listener, when it could be started.
    pub link: Option<ModLink>,
    /// Where the link file was written (the mod reads it from its DLL folder).
    pub link_file: Option<PathBuf>,
    /// Why there is no link, when it could not be started.
    pub error: Option<String>,
    /// Tells whether Easy Anti-Cheat components run. Production scans the
    /// process list; tests inject their own.
    pub eac: Box<dyn Fn() -> EacState + Send>,
    /// How long an apply waits for the mod.
    pub apply_timeout: Duration,
    /// Where the one-time acknowledgement lives (`mod-ack.toml` in the config
    /// directory); `None` when there is no config directory, which means it
    /// can never be given.
    pub ack_path: Option<PathBuf>,
    /// The last [`ModIntegration::eac`] answer, reused for a few seconds by
    /// `/api/state`; a real apply or undo always asks afresh.
    pub eac_cache: CachedCheck<EacState>,
    /// The most recent apply or undo sent to the mod, so an answer that comes
    /// after the app stopped waiting is still reported.
    last_apply: Mutex<Option<LastApply>>,
}

/// The most recent apply or undo request and, once it came, its answer.
struct LastApply {
    request_id: u64,
    kind: &'static str,
    dry_run: bool,
    sent: Instant,
    /// The mod's answer and how long it took.
    answer: Option<(ApplyOutcome, u64)>,
}

impl Default for ModIntegration {
    fn default() -> Self {
        Self {
            link: None,
            link_file: None,
            error: None,
            eac: Box::new(eac_running),
            apply_timeout: DEFAULT_APPLY_TIMEOUT,
            ack_path: None,
            eac_cache: CachedCheck::new(),
            last_apply: Mutex::new(None),
        }
    }
}

impl ModIntegration {
    /// Keeps a started link and the path of its link file.
    pub fn attach(&mut self, link: ModLink, link_file: PathBuf) {
        self.link = Some(link);
        self.link_file = Some(link_file);
        self.error = None;
    }
}

fn hero_json(hero_type: Option<u8>) -> Value {
    hero_type.and_then(Hero::from_hero_type).map_or(
        Value::Null,
        |h| json!({"id": h.hero_type(), "key": hero_key(h), "name": format!("{h:?}")}),
    )
}

/// Log level of an apply or undo answer: a refusal or error is a warning.
fn outcome_level(result: &Result<Value, ApiError>) -> applog::Level {
    match result {
        Ok(v) if v["ok"].as_bool() == Some(true) => applog::Level::Info,
        _ => applog::Level::Warn,
    }
}

/// The outcome part of the apply/undo log line: `ok id=N`, `refused by mod
/// id=N: <the mod's error>`, or the app's own rejection by code and status.
fn describe_outcome(result: &Result<Value, ApiError>) -> String {
    match result {
        Ok(v) => {
            let id = v["request_id"].as_u64().unwrap_or(0);
            if v["ok"].as_bool() == Some(true) {
                format!("ok id={id}")
            } else {
                format!(
                    "refused by mod id={id}: {}",
                    v["error"].as_str().unwrap_or("no reason given")
                )
            }
        }
        Err(e) => format!("rejected {} ({})", e.code, e.status),
    }
}

fn eac_json(state: &EacState) -> Value {
    match state {
        EacState::NotRunning => {
            json!({"status": "not_running", "components": [], "game_running": false, "error": null})
        }
        EacState::Running {
            components,
            game_running,
        } => json!({
            "status": "running",
            "components": components,
            "game_running": game_running,
            "error": null,
        }),
        EacState::Unknown(why) => json!({
            "status": "unknown",
            "components": [],
            "game_running": false,
            "error": why,
        }),
    }
}

impl AppState {
    /// `GET /api/diagnostics`: what to attach to a problem report. Read-only;
    /// paths and versions only, never the link token.
    pub fn diagnostics(&self) -> Value {
        let m = &self.modlink;
        let state = m.link.as_ref().map(ModLink::state).unwrap_or_default();
        let info = state.mod_info.as_ref();
        let log_path = applog::path();
        let path_str = |p: &std::path::Path| p.to_string_lossy().into_owned();
        json!({
            "app_version": env!("CARGO_PKG_VERSION"),
            "os": {"name": std::env::consts::OS, "arch": std::env::consts::ARCH},
            "install_dir": self.install.as_ref().map(|g| path_str(&g.game_dir)),
            "config_dir": self
                .weights_info
                .path
                .as_deref()
                .and_then(std::path::Path::parent)
                .map(path_str),
            "log": {
                "enabled": log_path.is_some(),
                "path": log_path.as_deref().map(path_str),
                "size_bytes": log_path
                    .as_deref()
                    .and_then(|p| std::fs::metadata(p).ok())
                    .map(|md| md.len()),
            },
            "link": {
                "active": m.link.is_some(),
                "port": m.link.as_ref().map(ModLink::port),
                "files": m.link_file.iter().map(|p| path_str(p)).collect::<Vec<_>>(),
                "error": m.error,
            },
            "mod": {
                "connected": state.connected,
                "mod_version": info.map(|i| i.mod_version.as_str()),
                "game_version": info.map(|i| i.game_version.as_str()),
                "build_hash": info.map(|i| i.build_hash.as_str()),
                "undo_available": state.undo_available,
            },
            "recent_log": applog::tail(20),
        })
    }

    /// The `mod` object of `/api/state`: link, connection, identity, the
    /// hero the game has selected (information only), whether a character is
    /// loaded, whether an undo is pending, EAC scan and a one-word `status`
    /// (`unavailable`, `eac`, `connected` or `waiting`).
    pub fn mod_json(&self) -> Value {
        let m = &self.modlink;
        let state = m.link.as_ref().map(ModLink::state).unwrap_or_default();
        let eac = m.eac_cache.get(|| (m.eac)());
        let status = if m.link.is_none() {
            "unavailable"
        } else if matches!(eac, EacState::Running { .. }) {
            "eac"
        } else if state.connected {
            "connected"
        } else {
            "waiting"
        };
        let info = state.mod_info.as_ref();
        json!({
            "status": status,
            "link": {
                "active": m.link.is_some(),
                "port": m.link.as_ref().map(ModLink::port),
                "file": m.link_file.as_ref().map(|p| p.to_string_lossy().into_owned()),
                "error": m.error,
            },
            "connected": state.connected,
            "mod_version": info.map(|i| i.mod_version.as_str()),
            "game_version": info.map(|i| i.game_version.as_str()),
            "build_hash": info.map(|i| i.build_hash.as_str()),
            "hero": hero_json(state.hero_type),
            "character_loaded": state.probe.as_ref().and_then(|p| p.character_loaded),
            "undo_available": state.undo_available,
            "apply_confirmed": self.apply_confirmed(),
            "eac": eac_json(&eac),
        })
    }

    /// Whether the user acknowledged that the mod may edit the running game.
    /// Read from the file at every call; unreadable means not acknowledged.
    pub fn apply_confirmed(&self) -> bool {
        self.modlink
            .ack_path
            .as_deref()
            .is_some_and(|p| matches!(ack::read(p), Ok(Some(_))))
    }

    /// The refusal of a real write that was not acknowledged. Raised before
    /// anything is sent to the mod.
    fn require_confirmation(&self) -> Result<(), ApiError> {
        if self.apply_confirmed() {
            Ok(())
        } else {
            applog::warn("mod: confirmation_required, the mod was not contacted");
            Err(ApiError::new(
                409,
                "confirmation_required",
                "Confirm once in the app that the mod may edit the running game before applying.",
            ))
        }
    }

    fn ack_path(&self) -> Result<&std::path::Path, ApiError> {
        self.modlink.ack_path.as_deref().ok_or_else(|| {
            ApiError::new(
                409,
                "no_config_dir",
                "there is no config directory to keep the confirmation in",
            )
        })
    }

    /// `GET /api/mod/ack`: `{acknowledged, since, error}`.
    pub fn mod_ack(&self) -> Result<Value, ApiError> {
        let read = match self.modlink.ack_path.as_deref() {
            Some(p) => ack::read(p),
            None => Ok(None),
        };
        let (ack, error) = match read {
            Ok(a) => (a, None),
            Err(e) => (None, Some(e)),
        };
        Ok(json!({
            "acknowledged": ack.is_some(),
            "since": ack.and_then(|a| a.since),
            "error": error,
        }))
    }

    /// `POST /api/mod/ack` with `{accept: true|false}`: writes or removes
    /// `mod-ack.toml`. Answers like [`AppState::mod_ack`].
    pub fn mod_ack_set(&self, body: &Value) -> Result<Value, ApiError> {
        let accept = body
            .get("accept")
            .and_then(Value::as_bool)
            .ok_or_else(|| ApiError::bad("`accept` must be true or false"))?;
        applog::info(if accept {
            "mod ack: accepting"
        } else {
            "mod ack: revoking"
        });
        if accept {
            ack::accept(
                self.ack_path()?,
                std::time::SystemTime::now(),
                env!("CARGO_PKG_VERSION"),
            )
            .map(drop)
        } else {
            self.mod_ack_revoke_file()
        }
        .map_err(|e| {
            applog::warn(&format!("mod ack: failed: {e}"));
            ApiError::new(500, "ack_failed", e)
        })?;
        self.mod_ack()
    }

    /// `DELETE /api/mod/ack`: revokes the acknowledgement.
    pub fn mod_ack_delete(&self) -> Result<Value, ApiError> {
        applog::info("mod ack: revoking");
        self.mod_ack_revoke_file().map_err(|e| {
            applog::warn(&format!("mod ack: failed: {e}"));
            ApiError::new(500, "ack_failed", e)
        })?;
        self.mod_ack()
    }

    fn mod_ack_revoke_file(&self) -> Result<(), String> {
        match self.modlink.ack_path.as_deref() {
            Some(p) => ack::revoke(p),
            None => Ok(()),
        }
    }

    /// The connected link, or the matching refusal.
    fn connected_link(&self) -> Result<&ModLink, ApiError> {
        let m = &self.modlink;
        let link = m.link.as_ref().ok_or_else(|| {
            ApiError::new(
                409,
                "mod_unavailable",
                m.error
                    .clone()
                    .unwrap_or_else(|| "the link to the in-game mod is not running".to_owned()),
            )
        })?;
        if !link.state().connected {
            return Err(ApiError::new(
                409,
                "mod_not_connected",
                "the in-game mod is not connected; start the game through me3 with the mod",
            ));
        }
        Ok(link)
    }

    /// Refuses under Easy Anti-Cheat. An unreadable process list refuses a
    /// real write (`writes`) and only warns for a dry run.
    fn check_eac(&self, writes: bool, warnings: &mut Vec<String>) -> Result<(), ApiError> {
        match self.modlink.eac_cache.fresh(|| (self.modlink.eac)()) {
            EacState::NotRunning => Ok(()),
            EacState::Running { .. } => Err(ApiError::new(
                403,
                "eac_detected",
                "Easy Anti-Cheat is running. Apply in game is refused: it is for offline \
                 play and Seamless Co-op only, never with Easy Anti-Cheat.",
            )),
            EacState::Unknown(why) if writes => Err(ApiError::new(
                403,
                "eac_unknown",
                format!(
                    "could not check whether Easy Anti-Cheat is running ({why}); \
                     Apply in game is refused"
                ),
            )),
            EacState::Unknown(_) => {
                warnings.push("Could not check whether Easy Anti-Cheat is running.".to_owned());
                Ok(())
            }
        }
    }

    /// `{handle, name}` per slot for the UI: the relic's name from the game's
    /// inventory (`0` is an empty slot).
    fn plan_slots(&self, plan: &ApplyPlan, inventory: Option<&RelicsSnapshot>) -> Vec<Value> {
        let name = |handle: u32| -> Value {
            if handle == 0 {
                return json!({"handle": 0, "name": null, "empty": true});
            }
            let entry = inventory.and_then(|i| i.relics.iter().find(|r| r.handle == handle));
            let name = entry.map(|e| {
                let id = (e.item_id & 0x00FF_FFFF) as i32;
                self.data()
                    .ok()
                    .and_then(|d| d.texts.relic_name(id))
                    .map_or_else(|| format!("Relic #{id}"), str::to_owned)
            });
            json!({"handle": handle, "name": name.unwrap_or_else(|| format!("{handle:#010x}")), "empty": false})
        };
        (0..6)
            .map(|i| {
                json!({
                    "slot": i,
                    "deep": i >= 3,
                    "old": name(plan.old_relics[i]),
                    "new": name(plan.new_relics[i]),
                })
            })
            .collect()
    }

    /// Plain-language list of what the plan changes, from the plan itself
    /// (empty without a plan). Slots whose handle is unchanged do not count.
    fn plan_changes(plan: &ApplyPlan) -> Vec<String> {
        let changed = (0..6)
            .filter(|&i| plan.old_relics[i] != plan.new_relics[i])
            .count();
        let mut out = vec![if changed == 0 {
            format!(
                "vessel {} loadout unchanged (already identical)",
                plan.vessel_id
            )
        } else {
            format!(
                "vessel {} loadout replaced ({changed} of 6 slots changed)",
                plan.vessel_id
            )
        }];
        if plan.old_current_vessel == Some(plan.new_current_vessel) {
            out.push(format!("current vessel stays {}", plan.new_current_vessel));
        } else {
            out.push(format!("current vessel set to {}", plan.new_current_vessel));
        }
        out
    }

    fn outcome_json(&self, outcome: &ApplyOutcome, request_id: u64) -> Value {
        let inventory = self.modlink.link.as_ref().and_then(|l| l.state().relics);
        json!({
            "ok": outcome.ok,
            "error": outcome.error,
            "dry_run": outcome.dry_run,
            "undo_available": outcome.undo_available,
            "plan": outcome.plan,
            "slots": outcome.plan.as_ref().map(|p| self.plan_slots(p, inventory.as_ref())),
            "changes": outcome.plan.as_ref().map_or_else(Vec::new, Self::plan_changes),
            "path": "game",
            "save_modified": false,
            "request_id": request_id,
        })
    }

    /// `POST /api/mod/apply`: sends a build of the loaded profile to the mod.
    ///
    /// Body: `{profile, hero, vessel_id, relics: [6 save handles, 0 = empty],
    /// dry_run?, replace?}`. **`dry_run` defaults to true**; only an explicit
    /// `false` asks the mod to write, and only once the user acknowledged
    /// (`POST /api/mod/ack`): otherwise `409 confirmation_required` without
    /// contacting the mod. A real apply reaches the mod with `confirmed =
    /// true`. The build is validated against the loaded profile first (hero
    /// and vessel in the profile's loadout, vessel not known to be unowned,
    /// every relic present, no relic twice); then the mod must be connected, a character
    /// must be loaded in the game, Easy Anti-Cheat must not be detected (an
    /// unreadable process list also refuses a real apply) and every relic must
    /// map to exactly one relic in the game's inventory by content
    /// (`HandleMap`; ambiguous or unmatched relics refuse). The game's handles
    /// go to the mod. No screen state is checked (ADR 0008). A mod that does
    /// not answer in time yields `504 mod_timeout`; a refusal by the mod is an
    /// `ok: false` answer, not an HTTP error. The save file is not involved.
    pub fn mod_apply(&self, body: &Value) -> Result<Value, ApiError> {
        let started = Instant::now();
        let flag =
            |key: &str, default: bool| body.get(key).and_then(Value::as_bool).unwrap_or(default);
        let result = self.mod_apply_inner(body);
        applog::log(
            outcome_level(&result),
            &format!(
                "mod apply: hero={} vessel={} dry_run={} replace={} -> {} in {} ms",
                hero_field(body).map_or_else(|_| "?".to_owned(), |h| h.hero_type().to_string()),
                body.get("vessel_id")
                    .and_then(Value::as_u64)
                    .map_or_else(|| "?".to_owned(), |v| v.to_string()),
                flag("dry_run", true),
                flag("replace", false),
                describe_outcome(&result),
                started.elapsed().as_millis()
            ),
        );
        result
    }

    fn mod_apply_inner(&self, body: &Value) -> Result<Value, ApiError> {
        let profile_index = uint_field(body, "profile")? as usize;
        let hero = hero_field(body)?;
        let vessel_id = u32::try_from(uint_field(body, "vessel_id")?)
            .map_err(|_| ApiError::bad("`vessel_id` out of range"))?;
        let relics = relics_field(body)?;
        let flag = |key: &str, default: bool| match body.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(ApiError::bad(format!("`{key}` must be true or false"))),
        };
        let dry_run = flag("dry_run", true)?;
        let replace = flag("replace", false)?;
        if !dry_run {
            self.require_confirmation()?;
        }

        let loaded = self.loaded.as_ref().ok_or_else(not_loaded)?;
        let profile = &find_profile(loaded, profile_index)?.profile;
        let mut warnings = Vec::new();
        let in_loadout = profile
            .hero(hero.hero_type())
            .is_some_and(|h| h.vessels().any(|v| v.vessel_id == vessel_id));
        if !in_loadout {
            return Err(ApiError::new(
                400,
                "invalid_build",
                format!("{hero:?} has no vessel {vessel_id} in this profile"),
            ));
        }
        match vessel_states(profile, self.data()?).get(&vessel_id) {
            Some(Ownership::NotOwned) => {
                return Err(ApiError::new(
                    400,
                    "vessel_not_owned",
                    format!("the save shows that vessel {vessel_id} is not owned"),
                ));
            }
            Some(Ownership::Owned) => {}
            Some(Ownership::Unknown) | None => warnings.push(format!(
                "The save does not show whether vessel {vessel_id} is owned; the mod checks it in the game."
            )),
        }
        let mut seen = HashSet::new();
        for &h in relics.iter().filter(|&&h| h != 0) {
            if profile.relic(h).is_none() {
                return Err(ApiError::new(
                    400,
                    "invalid_build",
                    format!("relic {h:#010x} is not in this profile"),
                ));
            }
            if !seen.insert(h) {
                return Err(ApiError::new(
                    400,
                    "invalid_build",
                    format!("relic {h:#010x} is listed twice"),
                ));
            }
        }

        let link = self.connected_link()?;
        let state = link.state();
        self.check_eac(!dry_run, &mut warnings)?;
        if state.probe.as_ref().and_then(|p| p.character_loaded) != Some(true) {
            return Err(ApiError::new(
                409,
                "character_not_loaded",
                "the game has no loaded character yet: load your character and stand in the Hold, \
                 then try again (the mod reports this after its next probe)",
            ));
        }

        // Save handles -> the game's handles, by content. The map is built
        // from the mod's latest inventory; an error here asks to wait or
        // refresh the probe (`/api/mod/probe?refresh=1`).
        let map = self.handle_map(profile_index)?;
        let mut game = [0u32; 6];
        for (slot, &h) in relics.iter().enumerate() {
            if h == 0 {
                continue;
            }
            let label = || {
                profile.relic(h).map_or_else(
                    || format!("{h:#010x}"),
                    |r| {
                        self.data()
                            .ok()
                            .and_then(|d| d.texts.relic_name(r.real_item_id as i32))
                            .map_or_else(
                                || format!("relic {:#010x}", r.real_item_id),
                                str::to_owned,
                            )
                    },
                )
            };
            game[slot] = match map.lookup(h) {
                Translation::Unique(g) => g,
                Translation::Ambiguous(_) => {
                    return Err(ApiError::new(
                        409,
                        "relic_ambiguous",
                        format!(
                            "{} (save handle {h:#010x}) has identical copies, so the game's copy \
                             cannot be told apart by content; this build is not applied in game",
                            label()
                        ),
                    ));
                }
                Translation::Unmatched => {
                    return Err(ApiError::new(
                        409,
                        "relic_unmatched",
                        format!(
                            "{} (save handle {h:#010x}) is not in the game's relic inventory; \
                             wait for the mod's inventory or refresh the probe, and check that the \
                             save matches the loaded character",
                            label()
                        ),
                    ));
                }
            };
        }

        let request_id = link
            .send_apply(
                hero.hero_type(),
                vessel_id,
                game,
                dry_run,
                replace,
                !dry_run,
            )
            .map_err(|e| ApiError::new(409, "mod_not_connected", e.to_string()))?;
        let outcome = self.wait_outcome(link, request_id, "apply", dry_run)?;
        let mut v = self.outcome_json(&outcome, request_id);
        v["dry_run"] = json!(dry_run);
        v["hero"] = hero_json(Some(hero.hero_type()));
        v["vessel_id"] = json!(vessel_id);
        v["relics_game"] = json!(game);
        v["warnings"] = json!(warnings);
        Ok(v)
    }

    /// `POST /api/mod/undo`: asks the mod to restore what its last real apply
    /// changed. Undo writes game memory too, so it needs the same
    /// acknowledgement as a real apply (`409 confirmation_required`
    /// otherwise, mod not contacted), a connected mod and no Easy Anti-Cheat.
    pub fn mod_undo(&self) -> Result<Value, ApiError> {
        let started = Instant::now();
        let result = self.mod_undo_inner();
        applog::log(
            outcome_level(&result),
            &format!(
                "mod undo: -> {} in {} ms",
                describe_outcome(&result),
                started.elapsed().as_millis()
            ),
        );
        result
    }

    fn mod_undo_inner(&self) -> Result<Value, ApiError> {
        self.require_confirmation()?;
        let link = self.connected_link()?;
        let mut warnings = Vec::new();
        self.check_eac(true, &mut warnings)?;
        let request_id = link
            .send_undo(true)
            .map_err(|e| ApiError::new(409, "mod_not_connected", e.to_string()))?;
        let outcome = self.wait_outcome(link, request_id, "undo", false)?;
        Ok(self.outcome_json(&outcome, request_id))
    }

    fn last_apply_slot(&self) -> std::sync::MutexGuard<'_, Option<LastApply>> {
        self.modlink
            .last_apply
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    fn wait_outcome(
        &self,
        link: &ModLink,
        request_id: u64,
        kind: &'static str,
        dry_run: bool,
    ) -> Result<ApplyOutcome, ApiError> {
        let timeout = self.modlink.apply_timeout;
        let started = Instant::now();
        *self.last_apply_slot() = Some(LastApply {
            request_id,
            kind,
            dry_run,
            sent: started,
            answer: None,
        });
        match link.wait_apply_result(request_id, timeout) {
            Some(outcome) => {
                if let Some(last) = self.last_apply_slot().as_mut()
                    && last.request_id == request_id
                {
                    last.answer = Some((outcome.clone(), started.elapsed().as_millis() as u64));
                }
                Ok(outcome)
            }
            None => {
                applog::warn(&format!(
                    "mod: mod_timeout, request id={request_id} got no answer within {} ms \
                     (limit {} s); the request may still be processed, a late answer is \
                     kept for /api/mod/last-apply",
                    started.elapsed().as_millis(),
                    timeout.as_secs_f32()
                ));
                Err(ApiError::new(
                    504,
                    "mod_timeout",
                    format!(
                        "the mod did not answer within {} s; the request may still be processed",
                        timeout.as_secs_f32()
                    ),
                ))
            }
        }
    }

    /// `GET /api/mod/last-apply`: the outcome of the most recent apply or
    /// undo, including one the mod answered after the app stopped waiting.
    /// `{request_id, kind, state: pending|answered|none, ok, error, dry_run,
    /// undo_available, answered_after_ms}`. `pending` means the mod has not
    /// answered yet; `none` means nothing was sent (or the request is no
    /// longer tracked, for example after the link restarted).
    pub fn mod_last_apply(&self) -> Result<Value, ApiError> {
        let mut slot = self.last_apply_slot();
        let Some(last) = slot.as_mut() else {
            return Ok(last_apply_json(None, "none"));
        };
        if last.answer.is_none()
            && let Some(link) = &self.modlink.link
            && let Some((outcome, at)) = link.take_apply_answer(last.request_id)
        {
            let after = at.saturating_duration_since(last.sent).as_millis() as u64;
            applog::info(&format!(
                "mod: late answer to {} id={} after {after} ms: ok={}{}",
                last.kind,
                last.request_id,
                outcome.ok,
                outcome
                    .error
                    .as_deref()
                    .map_or_else(String::new, |e| format!(", error: {e}"))
            ));
            last.answer = Some((outcome, after));
        }
        let state = if last.answer.is_some() {
            "answered"
        } else if self
            .modlink
            .link
            .as_ref()
            .is_some_and(|l| l.apply_pending(last.request_id))
        {
            "pending"
        } else {
            "none"
        };
        Ok(last_apply_json(Some(last), state))
    }
}

fn last_apply_json(last: Option<&LastApply>, state: &str) -> Value {
    let answer = last.and_then(|l| l.answer.as_ref());
    json!({
        "request_id": last.filter(|_| state != "none").map(|l| l.request_id),
        "kind": last.filter(|_| state != "none").map(|l| l.kind),
        "state": state,
        "ok": answer.map(|(o, _)| o.ok),
        "error": answer.and_then(|(o, _)| o.error.clone()),
        "dry_run": last.filter(|_| state != "none").map(|l| l.dry_run),
        "undo_available": answer.map(|(o, _)| o.undo_available),
        "answered_after_ms": answer.map(|(_, ms)| *ms),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{GameData, LoadedProfile, LoadedSave, WeightsInfo};
    use crate::modlink::ModLinkConfig;
    use nr_core::gamedata::regulation::Regulation;
    use nr_core::gamedata::speffect::EffectValues;
    use nr_core::gamedata::texts::Texts;
    use nr_core::locate::{Located, SaveKind};
    use nr_core::save::profile::{HeroLoadout, LoadoutLayout, Profile, Relic, Vessel};
    use nr_core::weights::WeightProfile;
    use nr_mod::link::{AppMessage, Link, LinkConfig, ModMessage};
    use nr_proto::ApplyPlan;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    const R1: u32 = 0xC000_0001;
    const R2: u32 = 0xC000_0002;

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
            relics: vec![relic(R1, 100), relic(R2, 2_000_100)],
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

    fn app(eac: EacState, timeout: Duration) -> (AppState, tempfile::TempDir) {
        let (weights, _) = WeightProfile::builtin(None).unwrap();
        let data = Ok(GameData {
            regulation: Regulation::default(),
            texts: Texts::default(),
            values: EffectValues::build(&Regulation::default()),
        });
        let mut st = AppState::new(
            Located::default(),
            data,
            weights,
            WeightsInfo::default(),
            Box::new(|| false),
        );
        st.loaded = Some(LoadedSave::new(
            "/x/NR0000.sl2".into(),
            SaveKind::Sl2,
            None,
            vec![LoadedProfile {
                index: 2,
                profile: profile(),
            }],
            vec![],
        ));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(nr_proto::LINK_FILE_NAME);
        let link = ModLink::start(ModLinkConfig::new(&path, "app-test")).unwrap();
        st.modlink.attach(link, path);
        st.modlink.eac = Box::new(move || eac.clone());
        st.modlink.apply_timeout = timeout;
        st.modlink.ack_path = Some(dir.path().join(ack::FILE_NAME));
        (st, dir)
    }

    fn until(mut f: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// How the stand-in answers an `Apply`.
    #[derive(Clone, Copy)]
    enum Reply {
        /// Never answers.
        Silent,
        /// Answers `ok: false` with this error.
        Fail(&'static str),
        /// Answers like `Ok`, but only after this long.
        Late(Duration),
        /// Answers with a plan (and keeps an undo snapshot after a real apply).
        Ok,
    }

    /// Game handles of the profile's relics (the game's differ from the save's).
    const G1: u32 = R1 - 2;
    const G2: u32 = R2 - 2;

    fn plan(hero: u8, vessel: u32, new: [u32; 6]) -> ApplyPlan {
        ApplyPlan {
            hero_type: hero,
            vessel_id: vessel,
            old_relics: [G2, 0, 0, 0, 0, 0],
            new_relics: new,
            old_current_vessel: Some(1001),
            new_current_vessel: vessel,
            mechanism: "test".into(),
            steps: vec![],
        }
    }

    /// An in-process stand-in for the game mod: the real mod client, plus a
    /// thread that answers every `Apply` and `Undo` and records them.
    struct FakeMod {
        link: Arc<std::sync::Mutex<Link>>,
        stop: Arc<AtomicBool>,
        seen: Arc<std::sync::Mutex<Vec<AppMessage>>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl FakeMod {
        fn start(st: &AppState, reply: Reply) -> FakeMod {
            let path = st.modlink.link_file.clone().unwrap();
            let mut cfg = LinkConfig::new(vec![path], "0.0.1-fake", "1.03.3.0", "ab12");
            cfg.backoff_base = Duration::from_millis(10);
            cfg.tick = Duration::from_millis(5);
            let link = Arc::new(std::sync::Mutex::new(Link::start(cfg)));
            let stop = Arc::new(AtomicBool::new(false));
            let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
            let (l, s, sn) = (link.clone(), stop.clone(), seen.clone());
            let thread = std::thread::spawn(move || {
                let mut pending = false;
                while !s.load(Ordering::Relaxed) {
                    let polled = l.lock().unwrap().poll();
                    for m in polled {
                        match (&m, reply) {
                            (_, Reply::Silent) => {}
                            (
                                AppMessage::Apply {
                                    request_id,
                                    hero_type,
                                    vessel_id,
                                    relics,
                                    dry_run,
                                    ..
                                },
                                reply,
                            ) => {
                                let fail = if let Reply::Fail(e) = reply {
                                    Some(e)
                                } else {
                                    None
                                };
                                if let Reply::Late(d) = reply {
                                    std::thread::sleep(d);
                                }
                                if fail.is_none() && !dry_run {
                                    pending = true;
                                }
                                l.lock().unwrap().send(ModMessage::ApplyResult {
                                    request_id: *request_id,
                                    ok: fail.is_none(),
                                    error: fail.map(str::to_owned),
                                    dry_run: *dry_run,
                                    plan: fail
                                        .is_none()
                                        .then(|| plan(*hero_type, *vessel_id, *relics)),
                                    undo_available: pending,
                                });
                            }
                            (AppMessage::Undo { request_id, .. }, _) => {
                                let ok = std::mem::take(&mut pending);
                                l.lock().unwrap().send(ModMessage::UndoResult {
                                    request_id: *request_id,
                                    ok,
                                    error: (!ok).then(|| "there is nothing to undo".to_owned()),
                                    plan: ok.then(|| plan(3, 1000, [G2, 0, 0, 0, 0, 0])),
                                    undo_available: false,
                                });
                            }
                            _ => {}
                        }
                        sn.lock().unwrap().push(m);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            let fake = FakeMod {
                link,
                stop,
                seen,
                thread: Some(thread),
            };
            assert!(until(|| st
                .modlink
                .link
                .as_ref()
                .unwrap()
                .state()
                .connected));
            fake
        }

        /// Reports the selected hero, a probe (`loaded` or not) and the relic
        /// inventory holding the profile's two relics under game handles.
        fn report(&self, st: &AppState, hero: Option<u8>, loaded: bool) {
            let relic = |handle, item_id| nr_proto::RelicEntry {
                handle,
                item_id,
                effects: [1, u32::MAX, u32::MAX],
                curses: [u32::MAX; 3],
                aux: [0; 4],
            };
            let l = self.link.lock().unwrap();
            l.send(ModMessage::Hero { hero_type: hero });
            l.send(ModMessage::Probe {
                snapshot: nr_proto::ProbeSnapshot {
                    game_data_man_ok: true,
                    character_loaded: Some(loaded),
                    ..Default::default()
                },
            });
            l.send(ModMessage::Relics {
                generation: 1,
                part: 0,
                parts: 1,
                relics: vec![relic(G1, 100), relic(G2, 2_000_100)],
                slots_scanned: 2,
                other_objects: 0,
                notes: vec![],
            });
            drop(l);
            assert!(until(|| {
                let s = st.modlink.link.as_ref().unwrap().state();
                s.hero_type == hero
                    && s.probe.and_then(|p| p.character_loaded) == Some(loaded)
                    && s.relics.is_some()
            }));
        }
    }

    impl Drop for FakeMod {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// The user's one-time acknowledgement, given through the API.
    fn confirm(st: &AppState) {
        let r = st.mod_ack_set(&json!({"accept": true})).unwrap();
        assert_eq!(r["acknowledged"], true);
    }

    fn body(hero: u64, vessel: u64, relics: [u32; 6], dry: bool) -> Value {
        json!({"profile": 2, "hero": hero, "vessel_id": vessel, "relics": relics, "dry_run": dry})
    }

    fn good() -> Value {
        body(3, 1000, [R1, 0, 0, R2, 0, 0], true)
    }

    #[test]
    fn state_without_a_link_reports_unavailable() {
        let (weights, _) = WeightProfile::builtin(None).unwrap();
        let mut st = AppState::new(
            Located::default(),
            Err("x".into()),
            weights,
            WeightsInfo::default(),
            Box::new(|| false),
        );
        st.modlink.error = Some("no config directory".into());
        st.modlink.eac = Box::new(|| EacState::NotRunning);
        let m = st.state()["mod"].clone();
        assert_eq!(m["status"], "unavailable");
        assert_eq!(m["connected"], false);
        assert_eq!(m["link"]["active"], false);
        assert_eq!(m["link"]["error"], "no config directory");
        assert_eq!(m["eac"]["status"], "not_running");
        assert_eq!(m["hero"], Value::Null);
        assert_eq!(st.mod_apply(&good()).unwrap_err().code, "not_loaded");
    }

    #[test]
    fn state_waits_then_reports_the_connected_mod() {
        let (st, _dir) = app(EacState::NotRunning, Duration::from_secs(1));
        let m = st.mod_json();
        assert_eq!(
            (m["status"].as_str(), m["connected"].as_bool()),
            (Some("waiting"), Some(false))
        );
        assert!(m["link"]["port"].as_u64().unwrap() > 0);
        assert!(m["mod_version"].is_null() && m["character_loaded"].is_null());

        let fake = FakeMod::start(&st, Reply::Silent);
        fake.report(&st, Some(3), true);
        let m = st.mod_json();
        assert_eq!(m["status"], "connected");
        assert_eq!(m["mod_version"], "0.0.1-fake");
        assert_eq!(m["game_version"], "1.03.3.0");
        assert_eq!(m["build_hash"], "ab12");
        assert_eq!(m["hero"]["key"], "ironeye");
        assert_eq!(m["character_loaded"], true);
        assert_eq!(m["undo_available"], false);
        assert!(m.get("screen").is_none(), "no screen detection (ADR 0008)");
    }

    #[test]
    fn eac_state_is_reported_and_wins_the_status() {
        let running = EacState::Running {
            components: vec!["EasyAntiCheat_EOS".into()],
            game_running: true,
        };
        let (st, _d) = app(running, Duration::from_secs(1));
        let m = st.mod_json();
        assert_eq!(m["status"], "eac");
        assert_eq!(m["eac"]["status"], "running");
        assert_eq!(m["eac"]["components"][0], "EasyAntiCheat_EOS");
        let (st, _d) = app(EacState::Unknown("denied".into()), Duration::from_secs(1));
        assert_eq!(st.mod_json()["eac"]["error"], "denied");
    }

    #[test]
    fn invalid_requests_are_rejected_before_the_mod_is_asked() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_millis(200));
        let code = |b: Value| st.mod_apply(&b).unwrap_err().code;
        assert_eq!(code(json!({"hero": 3})), "bad_request");
        assert_eq!(code(body(99, 1000, [0; 6], true)), "bad_request");
        assert_eq!(
            code(json!({"profile": 2, "hero": 3, "vessel_id": 1000, "relics": [1]})),
            "bad_request"
        );
        let mut b = good();
        b["dry_run"] = json!("yes");
        assert_eq!(code(b), "bad_request");
        assert_eq!(
            code(body(3, 1000, [R1, 0, 0, R1, 0, 0], true)),
            "invalid_build"
        );
        assert_eq!(
            code(body(3, 1000, [0xC000_0099, 0, 0, 0, 0, 0], true)),
            "invalid_build"
        );
        assert_eq!(
            code(body(3, 4242, [R1, 0, 0, 0, 0, 0], true)),
            "invalid_build"
        );
        assert_eq!(
            code(body(5, 1000, [R1, 0, 0, 0, 0, 0], true)),
            "invalid_build"
        );
        let mut b = good();
        b["profile"] = json!(7);
        assert_eq!(code(b), "no_such_profile");
        // Valid, but nobody is connected.
        assert_eq!(code(good()), "mod_not_connected");
    }

    #[test]
    fn eac_refuses_apply_and_an_unreadable_scan_refuses_only_real_applies() {
        let running = EacState::Running {
            components: vec!["start_protected_game.exe".into()],
            game_running: true,
        };
        let (st, _d) = app(running, Duration::from_millis(300));
        confirm(&st);
        let fake = FakeMod::start(&st, Reply::Ok);
        fake.report(&st, Some(3), true);
        for dry in [true, false] {
            let e = st
                .mod_apply(&body(3, 1000, [R1, 0, 0, 0, 0, 0], dry))
                .unwrap_err();
            assert_eq!((e.status, e.code), (403, "eac_detected"));
        }
        assert_eq!(st.mod_undo().unwrap_err().code, "eac_detected");
        assert!(fake.seen.lock().unwrap().is_empty());
        drop(fake);

        let (st, _d) = app(EacState::Unknown("no /proc".into()), Duration::from_secs(2));
        confirm(&st);
        let fake = FakeMod::start(&st, Reply::Ok);
        fake.report(&st, Some(3), true);
        let e = st
            .mod_apply(&body(3, 1000, [R1, 0, 0, 0, 0, 0], false))
            .unwrap_err();
        assert_eq!(e.code, "eac_unknown");
        let ok = st
            .mod_apply(&body(3, 1000, [R1, 0, 0, 0, 0, 0], true))
            .unwrap();
        assert_eq!(ok["ok"], true);
        assert!(ok["warnings"].to_string().contains("Easy Anti-Cheat"));
    }

    #[test]
    fn no_screen_is_needed_but_a_loaded_character_is() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_secs(2));
        let fake = FakeMod::start(&st, Reply::Ok);
        // Nothing reported yet: no probe, so no loaded character.
        assert_eq!(
            st.mod_apply(&good()).unwrap_err().code,
            "character_not_loaded"
        );
        fake.report(&st, Some(3), false);
        let e = st.mod_apply(&good()).unwrap_err();
        assert_eq!((e.status, e.code), (409, "character_not_loaded"));
        // The game's selected hero is irrelevant: the app's picker decides.
        fake.report(&st, Some(5), true);
        assert_eq!(st.mod_apply(&good()).unwrap()["ok"], true);
        fake.report(&st, None, true);
        assert_eq!(st.mod_apply(&good()).unwrap()["ok"], true);
        let r = st.mod_apply(&good()).unwrap();
        assert_eq!(
            r["warnings"].as_array().map(Vec::len),
            Some(1),
            "only the ownership note"
        );
    }

    #[test]
    fn requests_default_to_a_dry_run_and_send_the_games_handles() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_secs(2));
        let fake = FakeMod::start(&st, Reply::Ok);
        fake.report(&st, Some(3), true);
        // No dry_run field: dry run.
        let mut b = good();
        b.as_object_mut().unwrap().remove("dry_run");
        let r = st.mod_apply(&b).unwrap();
        assert_eq!(
            (r["ok"].clone(), r["dry_run"].clone()),
            (json!(true), json!(true))
        );
        assert_eq!(r["undo_available"], false);
        assert_eq!(
            (r["path"].as_str(), r["save_modified"].as_bool()),
            (Some("game"), Some(false))
        );
        assert_eq!(r["relics_game"], json!([G1, 0, 0, G2, 0, 0]));
        // The plan is shown per slot, old and new, with names (here the
        // placeholder names of an empty text table).
        let slot0 = &r["slots"][0];
        assert_eq!(slot0["old"]["handle"], G2);
        assert_eq!(slot0["new"]["handle"], G1);
        assert_eq!(slot0["new"]["name"], "Relic #100");
        assert_eq!(r["slots"][1]["new"]["empty"], true);
        assert_eq!(r["slots"][3]["deep"], true);
        // Plain-language changes computed from the plan (2 slots differ).
        assert_eq!(
            r["changes"],
            json!([
                "vessel 1000 loadout replaced (2 of 6 slots changed)",
                "current vessel set to 1000"
            ])
        );
        // A real apply, with replace (after the acknowledgement).
        confirm(&st);
        let mut real = body(3, 1000, [R1, 0, 0, R2, 0, 0], false);
        real["replace"] = json!(true);
        let r = st.mod_apply(&real).unwrap();
        assert_eq!(
            (r["dry_run"].clone(), r["undo_available"].clone()),
            (json!(false), json!(true))
        );
        assert!(until(|| st.mod_json()["undo_available"] == true));
        let applies: Vec<_> = fake
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter_map(|m| match m {
                AppMessage::Apply {
                    hero_type,
                    vessel_id,
                    relics,
                    dry_run,
                    replace,
                    confirmed,
                    ..
                } => Some((
                    *hero_type, *vessel_id, *relics, *dry_run, *replace, *confirmed,
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            applies,
            vec![
                (3, 1000, [G1, 0, 0, G2, 0, 0], true, false, false),
                (3, 1000, [G1, 0, 0, G2, 0, 0], false, true, true)
            ]
        );
        // Undo.
        let u = st.mod_undo().unwrap();
        assert_eq!(
            (u["ok"].clone(), u["undo_available"].clone()),
            (json!(true), json!(false))
        );
        assert!(until(|| st.mod_json()["undo_available"] == false));
        let again = st.mod_undo().unwrap();
        assert_eq!(again["ok"], false);
        assert!(again["error"].as_str().unwrap().contains("nothing to undo"));
    }

    #[test]
    fn untranslatable_relics_refuse_before_the_mod_is_asked() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_secs(2));
        let fake = FakeMod::start(&st, Reply::Ok);
        // No inventory yet: the map cannot be built.
        let l = fake.link.lock().unwrap();
        l.send(ModMessage::Probe {
            snapshot: nr_proto::ProbeSnapshot {
                game_data_man_ok: true,
                character_loaded: Some(true),
                ..Default::default()
            },
        });
        drop(l);
        assert!(until(|| st
            .modlink
            .link
            .as_ref()
            .unwrap()
            .state()
            .probe
            .is_some()));
        assert_eq!(st.mod_apply(&good()).unwrap_err().code, "no_relics");
        // An inventory with one relic missing (unmatched) and one duplicated
        // (ambiguous).
        let entry = |handle, item_id| nr_proto::RelicEntry {
            handle,
            item_id,
            effects: [1, u32::MAX, u32::MAX],
            curses: [u32::MAX; 3],
            aux: [0; 4],
        };
        fake.link.lock().unwrap().send(ModMessage::Relics {
            generation: 1,
            part: 0,
            parts: 1,
            relics: vec![entry(G1, 100), entry(G1 + 50, 100)],
            slots_scanned: 2,
            other_objects: 0,
            notes: vec![],
        });
        assert!(until(|| st
            .modlink
            .link
            .as_ref()
            .unwrap()
            .state()
            .relics
            .is_some()));
        let e = st
            .mod_apply(&body(3, 1000, [R2, 0, 0, 0, 0, 0], true))
            .unwrap_err();
        assert_eq!((e.status, e.code), (409, "relic_unmatched"));
        let e = st
            .mod_apply(&body(3, 1000, [R1, 0, 0, 0, 0, 0], true))
            .unwrap_err();
        assert_eq!((e.status, e.code), (409, "relic_ambiguous"));
        assert!(
            fake.seen
                .lock()
                .unwrap()
                .iter()
                .all(|m| !matches!(m, AppMessage::Apply { .. })),
            "the mod was never asked"
        );
    }

    #[test]
    fn plan_changes_describe_the_plan_without_game_text() {
        let mut p = plan(3, 3006, [G1, G2, 0, 0, 0, 0]);
        assert_eq!(
            AppState::plan_changes(&p),
            vec![
                "vessel 3006 loadout replaced (2 of 6 slots changed)",
                "current vessel set to 3006"
            ]
        );
        p.new_relics = p.old_relics;
        p.old_current_vessel = Some(3006);
        assert_eq!(
            AppState::plan_changes(&p),
            vec![
                "vessel 3006 loadout unchanged (already identical)",
                "current vessel stays 3006"
            ]
        );
    }

    #[test]
    fn a_failure_reported_by_the_mod_is_not_shown_as_success() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_secs(2));
        let fake = FakeMod::start(&st, Reply::Fail("the mod refused for a reason of its own"));
        fake.report(&st, Some(3), true);
        confirm(&st);
        let r = st
            .mod_apply(&body(3, 1000, [R1, 0, 0, R2, 0, 0], false))
            .unwrap();
        assert_eq!(r["ok"], false);
        assert!(r["error"].as_str().unwrap().contains("reason of its own"));
        assert!(r["plan"].is_null() && r["slots"].is_null());
    }

    #[test]
    fn a_silent_mod_times_out() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_millis(150));
        let fake = FakeMod::start(&st, Reply::Silent);
        fake.report(&st, Some(3), true);
        confirm(&st);
        let e = st.mod_apply(&good()).unwrap_err();
        assert_eq!((e.status, e.code), (504, "mod_timeout"));
        assert!(e.message.contains("did not answer"));
        assert_eq!(st.mod_undo().unwrap_err().code, "mod_timeout");
    }

    #[test]
    fn a_late_answer_is_kept_and_reported_by_last_apply() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_millis(100));
        let fake = FakeMod::start(&st, Reply::Late(Duration::from_millis(600)));
        fake.report(&st, Some(3), true);
        confirm(&st);
        assert_eq!(st.mod_last_apply().unwrap()["state"], "none");
        let e = st.mod_apply(&good()).unwrap_err();
        assert_eq!((e.status, e.code), (504, "mod_timeout"));
        assert!(
            e.message.contains("may still be processed"),
            "{}",
            e.message
        );
        assert!(!e.message.contains("Nothing was applied"));
        // Right after the timeout the request is known and unanswered.
        let pending = st.mod_last_apply().unwrap();
        assert_eq!(pending["state"], "pending", "{pending}");
        assert_eq!(
            (pending["kind"].clone(), pending["dry_run"].clone()),
            (json!("apply"), json!(true))
        );
        assert_eq!(pending["ok"], Value::Null);
        // The answer arrives later and is exposed with how late it was.
        let end = Instant::now() + Duration::from_secs(10);
        let answered = loop {
            let v = st.mod_last_apply().unwrap();
            if v["state"] == "answered" {
                break v;
            }
            assert!(Instant::now() < end, "never answered: {v}");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(answered["request_id"], pending["request_id"]);
        assert_eq!(answered["ok"], true);
        assert!(
            answered["answered_after_ms"].as_u64().unwrap() >= 500,
            "{answered}"
        );
        // Taking it did not lose it.
        assert_eq!(st.mod_last_apply().unwrap()["state"], "answered");
    }

    #[test]
    fn last_apply_follows_the_most_recent_request_and_a_fast_answer_is_stored() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_secs(2));
        let fake = FakeMod::start(&st, Reply::Fail("nope"));
        fake.report(&st, Some(3), true);
        let v = st.mod_apply(&good()).unwrap();
        assert_eq!(v["ok"], false);
        let last = st.mod_last_apply().unwrap();
        assert_eq!(
            (
                last["state"].clone(),
                last["ok"].clone(),
                last["error"].clone()
            ),
            (json!("answered"), json!(false), json!("nope"))
        );
        assert_eq!(last["request_id"], v["request_id"]);
    }

    #[test]
    fn real_apply_and_undo_need_the_acknowledgement_and_do_not_reach_the_mod_without_it() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_secs(2));
        let fake = FakeMod::start(&st, Reply::Ok);
        fake.report(&st, Some(3), true);
        assert_eq!(st.mod_json()["apply_confirmed"], false);
        let ack = st.mod_ack().unwrap();
        assert_eq!(
            (ack["acknowledged"].clone(), ack["since"].clone()),
            (json!(false), Value::Null)
        );
        let real = body(3, 1000, [R1, 0, 0, R2, 0, 0], false);
        let refused = |st: &AppState| {
            for e in [st.mod_apply(&real).unwrap_err(), st.mod_undo().unwrap_err()] {
                assert_eq!((e.status, e.code), (409, "confirmation_required"));
                assert_eq!(
                    e.message,
                    "Confirm once in the app that the mod may edit the running game before applying."
                );
            }
        };
        refused(&st);
        // A dry run never needs it, and is sent unconfirmed. Its answer also
        // proves that nothing else reached the mod before it.
        let dry = st.mod_apply(&good()).unwrap();
        assert_eq!(
            (dry["ok"].clone(), dry["dry_run"].clone()),
            (json!(true), json!(true))
        );
        {
            let seen = fake.seen.lock().unwrap();
            assert_eq!(seen.len(), 1, "{seen:?}");
            assert!(matches!(
                seen[0],
                AppMessage::Apply {
                    dry_run: true,
                    confirmed: false,
                    ..
                }
            ));
        }
        // Acknowledged: the real apply and the undo are forwarded confirmed.
        let ack = st.mod_ack_set(&json!({"accept": true})).unwrap();
        assert_eq!(ack["acknowledged"], true);
        assert!(ack["since"].as_str().is_some_and(|s| s.ends_with('Z')));
        assert_eq!(st.mod_json()["apply_confirmed"], true);
        assert_eq!(st.mod_apply(&real).unwrap()["ok"], true);
        assert_eq!(st.mod_undo().unwrap()["ok"], true);
        {
            let seen = fake.seen.lock().unwrap();
            assert!(matches!(
                seen[1],
                AppMessage::Apply {
                    dry_run: false,
                    confirmed: true,
                    ..
                }
            ));
            assert!(matches!(
                seen[2],
                AppMessage::Undo {
                    confirmed: true,
                    ..
                }
            ));
        }
        // Revoked (both ways): refused again, mod not contacted.
        assert_eq!(st.mod_ack_delete().unwrap()["acknowledged"], false);
        refused(&st);
        confirm(&st);
        let off = st.mod_ack_set(&json!({"accept": false})).unwrap();
        assert_eq!(off["acknowledged"], false);
        refused(&st);
        assert_eq!(fake.seen.lock().unwrap().len(), 3);
        let bad = st.mod_ack_set(&json!({"accept": "yes"})).unwrap_err();
        assert_eq!(bad.code, "bad_request");
    }

    #[test]
    fn without_a_config_directory_the_acknowledgement_cannot_be_given() {
        let (mut st, _d) = app(EacState::NotRunning, Duration::from_secs(2));
        st.modlink.ack_path = None;
        let e = st.mod_ack_set(&json!({"accept": true})).unwrap_err();
        assert_eq!((e.status, e.code), (409, "no_config_dir"));
        assert_eq!(st.mod_ack().unwrap()["acknowledged"], false);
        let real = body(3, 1000, [R1, 0, 0, 0, 0, 0], false);
        assert_eq!(
            st.mod_apply(&real).unwrap_err().code,
            "confirmation_required"
        );
    }

    #[test]
    fn a_damaged_acknowledgement_file_means_not_acknowledged() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_secs(2));
        let path = st.modlink.ack_path.clone().unwrap();
        std::fs::write(&path, "acknowledged = maybe\n").unwrap();
        assert!(!st.apply_confirmed());
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(!st.apply_confirmed());
        assert!(st.mod_ack().unwrap()["error"].is_string());
    }
}
