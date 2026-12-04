//! "Apply in game": the app side of the in-game mod in the HTTP API.
//!
//! [`ModIntegration`] holds the optional [`ModLink`] (started by
//! [`crate::cli`] at startup) and the EAC check. `/api/state` reports the mod
//! through [`AppState::mod_json`]; `POST /api/mod/apply` validates a build
//! against the loaded profile, refuses under Easy Anti-Cheat and when the
//! relic screen is not open for the same hero, sends the request to the mod
//! and waits for its answer. The save file is never touched on this path.
//!
//! The current hero comes from the mod's reports (`ModLink::state`); the UI
//! reads it on demand and never tracks it (CONTEXT.md).

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use nr_core::save::profile::Ownership;
use nr_core::weights::Hero;
use serde_json::{Value, json};

use crate::api::{
    ApiError, AppState, find_profile, hero_field, hero_key, not_loaded, relics_field, uint_field,
    vessel_states,
};
use crate::eac::{EacState, eac_running};
use crate::modlink::{ModLink, ScreenState};

/// How long `POST /api/mod/apply` waits for the mod's answer.
pub const DEFAULT_APPLY_TIMEOUT: Duration = Duration::from_secs(5);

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
}

impl Default for ModIntegration {
    fn default() -> Self {
        Self {
            link: None,
            link_file: None,
            error: None,
            eac: Box::new(eac_running),
            apply_timeout: DEFAULT_APPLY_TIMEOUT,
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

/// Checks the relic screen against the hero of the build. `Ok` carries a
/// warning when nothing is known about the screen.
fn check_screen(screen: Option<ScreenState>, hero: Hero) -> Result<Option<String>, ApiError> {
    let Some(screen) = screen else {
        return Ok(Some(
            "The mod has not reported the relic screen yet, so it was not checked that the \
             relic list is open for this hero."
                .to_owned(),
        ));
    };
    if !screen.relic_list_open {
        return Err(ApiError::new(
            409,
            "relic_list_closed",
            "The relic list is not open in the game. Open it for this hero and try again.",
        ));
    }
    match screen.hero_type {
        Some(h) if h != hero.hero_type() => Err(ApiError::new(
            409,
            "hero_mismatch",
            format!(
                "The game shows the relic list of another hero ({}); open it for {hero:?}.",
                hero_json(Some(h))["name"].as_str().unwrap_or("unknown")
            ),
        )),
        Some(_) => Ok(None),
        None => Ok(Some(
            "The mod could not tell which hero the relic list belongs to.".to_owned(),
        )),
    }
}

impl AppState {
    /// The `mod` object of `/api/state`: link, connection, identity, latest
    /// hero and screen, EAC scan and a one-word `status` (`unavailable`,
    /// `eac`, `connected` or `waiting`).
    pub fn mod_json(&self) -> Value {
        let m = &self.modlink;
        let state = m.link.as_ref().map(ModLink::state).unwrap_or_default();
        let eac = (m.eac)();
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
            "screen": state.screen.map(|s| json!({
                "relic_list_open": s.relic_list_open,
                "hero": hero_json(s.hero_type),
            })),
            "eac": eac_json(&eac),
        })
    }

    /// `POST /api/mod/apply`: sends a build of the loaded profile to the mod.
    ///
    /// Body: `{profile, hero, vessel_id, relics: [6 handles, 0 = empty],
    /// dry_run?}`. The build is validated against the loaded profile first
    /// (hero and vessel in the profile's loadout, vessel not known to be
    /// unowned, every relic present, no relic twice); then the mod must be
    /// connected, Easy Anti-Cheat must not be detected (an unreadable process
    /// list also refuses a real apply; a dry run changes nothing and goes
    /// through) and the reported relic screen must be open for this hero. A
    /// mod that does not answer in time yields `504 mod_timeout`. A reported
    /// failure is an `ok: false` answer, not an HTTP error. The save file is
    /// not involved.
    pub fn mod_apply(&self, body: &Value) -> Result<Value, ApiError> {
        let profile_index = uint_field(body, "profile")? as usize;
        let hero = hero_field(body)?;
        let vessel_id = u32::try_from(uint_field(body, "vessel_id")?)
            .map_err(|_| ApiError::bad("`vessel_id` out of range"))?;
        let relics = relics_field(body)?;
        let dry_run = match body.get("dry_run") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(ApiError::bad("`dry_run` must be true or false")),
        };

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
        let state = link.state();
        if !state.connected {
            return Err(ApiError::new(
                409,
                "mod_not_connected",
                "the in-game mod is not connected; start the game through me3 with the mod",
            ));
        }
        match (m.eac)() {
            EacState::NotRunning => {}
            EacState::Running { .. } => {
                return Err(ApiError::new(
                    403,
                    "eac_detected",
                    "Easy Anti-Cheat is running. Apply in game is refused: it is for offline \
                     play and Seamless Co-op only, never with Easy Anti-Cheat.",
                ));
            }
            EacState::Unknown(why) if !dry_run => {
                return Err(ApiError::new(
                    403,
                    "eac_unknown",
                    format!(
                        "could not check whether Easy Anti-Cheat is running ({why}); \
                         Apply in game is refused"
                    ),
                ));
            }
            EacState::Unknown(_) => {
                warnings.push("Could not check whether Easy Anti-Cheat is running.".to_owned());
            }
        }
        warnings.extend(check_screen(state.screen, hero)?);

        let request_id = link
            .send_apply(hero.hero_type(), vessel_id, relics, dry_run)
            .map_err(|e| ApiError::new(409, "mod_not_connected", e.to_string()))?;
        let outcome = link
            .wait_apply_result(request_id, m.apply_timeout)
            .ok_or_else(|| {
                ApiError::new(
                    504,
                    "mod_timeout",
                    format!(
                        "the mod did not answer within {} s",
                        m.apply_timeout.as_secs_f32()
                    ),
                )
            })?;
        Ok(json!({
            "ok": outcome.ok,
            "error": outcome.error,
            "dry_run": dry_run,
            "path": "game",
            "save_modified": false,
            "request_id": request_id,
            "hero": hero_json(Some(hero.hero_type())),
            "vessel_id": vessel_id,
            "warnings": warnings,
        }))
    }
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

    /// An in-process stand-in for the game mod: the real mod client, plus a
    /// thread that answers every `Apply` with `reply` and records them.
    struct FakeMod {
        link: Arc<std::sync::Mutex<Link>>,
        stop: Arc<AtomicBool>,
        seen: Arc<std::sync::Mutex<Vec<AppMessage>>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl FakeMod {
        fn start(st: &AppState, reply: Option<Option<&'static str>>) -> FakeMod {
            let path = st.modlink.link_file.clone().unwrap();
            let mut cfg = LinkConfig::new(path, "0.0.1-fake", "1.03.3.0", "ab12");
            cfg.backoff_base = Duration::from_millis(10);
            cfg.tick = Duration::from_millis(5);
            let link = Arc::new(std::sync::Mutex::new(Link::start(cfg)));
            let stop = Arc::new(AtomicBool::new(false));
            let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
            let (l, s, sn) = (link.clone(), stop.clone(), seen.clone());
            let thread = std::thread::spawn(move || {
                while !s.load(Ordering::Relaxed) {
                    let polled = l.lock().unwrap().poll();
                    for m in polled {
                        if let (AppMessage::Apply { request_id, .. }, Some(error)) = (&m, reply) {
                            l.lock().unwrap().send(ModMessage::ApplyResult {
                                request_id: *request_id,
                                ok: error.is_none(),
                                error: error.map(str::to_owned),
                            });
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

        fn report(&self, st: &AppState, hero: Option<u8>, open: bool) {
            self.link
                .lock()
                .unwrap()
                .send(ModMessage::Hero { hero_type: hero });
            self.link.lock().unwrap().send(ModMessage::Screen {
                relic_list_open: open,
                hero_type: hero,
            });
            let want = Some(open);
            assert!(until(|| {
                let s = st.modlink.link.as_ref().unwrap().state();
                s.hero_type == hero && s.screen.map(|x| x.relic_list_open) == want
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
        assert!(m["mod_version"].is_null() && m["screen"].is_null());

        let fake = FakeMod::start(&st, None);
        fake.report(&st, Some(3), true);
        let m = st.mod_json();
        assert_eq!(m["status"], "connected");
        assert_eq!(m["mod_version"], "0.0.1-fake");
        assert_eq!(m["game_version"], "1.03.3.0");
        assert_eq!(m["build_hash"], "ab12");
        assert_eq!(m["hero"]["key"], "ironeye");
        assert_eq!(m["screen"]["relic_list_open"], true);
        assert_eq!(m["screen"]["hero"]["id"], 3);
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
        let fake = FakeMod::start(&st, Some(None));
        fake.report(&st, Some(3), true);
        for dry in [true, false] {
            let e = st
                .mod_apply(&body(3, 1000, [R1, 0, 0, 0, 0, 0], dry))
                .unwrap_err();
            assert_eq!((e.status, e.code), (403, "eac_detected"));
        }
        assert!(fake.seen.lock().unwrap().is_empty());
        drop(fake);

        let (st, _d) = app(EacState::Unknown("no /proc".into()), Duration::from_secs(2));
        let fake = FakeMod::start(&st, Some(None));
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
    fn the_relic_screen_must_be_open_for_the_same_hero() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_secs(2));
        let fake = FakeMod::start(&st, Some(None));
        // No screen report yet: allowed, with a warning.
        let r = st.mod_apply(&good()).unwrap();
        assert!(
            r["warnings"]
                .to_string()
                .contains("not reported the relic screen")
        );
        fake.report(&st, Some(3), false);
        assert_eq!(st.mod_apply(&good()).unwrap_err().code, "relic_list_closed");
        fake.report(&st, Some(5), true);
        assert_eq!(st.mod_apply(&good()).unwrap_err().code, "hero_mismatch");
        fake.report(&st, None, true);
        let r = st.mod_apply(&good()).unwrap();
        assert!(r["warnings"].to_string().contains("which hero"));
        fake.report(&st, Some(3), true);
        let r = st.mod_apply(&good()).unwrap();
        assert_eq!(
            r["warnings"].as_array().map(Vec::len),
            Some(1),
            "only the ownership note"
        );
    }

    #[test]
    fn dry_run_and_real_apply_reach_the_mod_and_its_answer_is_returned() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_secs(2));
        let fake = FakeMod::start(&st, Some(None));
        fake.report(&st, Some(3), true);
        let r = st.mod_apply(&good()).unwrap();
        assert_eq!(
            (r["ok"].clone(), r["dry_run"].clone()),
            (json!(true), json!(true))
        );
        assert_eq!(
            (r["path"].as_str(), r["save_modified"].as_bool()),
            (Some("game"), Some(false))
        );
        let r = st
            .mod_apply(&body(3, 1000, [R1, 0, 0, R2, 0, 0], false))
            .unwrap();
        assert_eq!(r["dry_run"], false);
        let seen = fake.seen.lock().unwrap().clone();
        let applies: Vec<_> = seen
            .iter()
            .filter_map(|m| match m {
                AppMessage::Apply {
                    hero_type,
                    vessel_id,
                    relics,
                    dry_run,
                    ..
                } => Some((*hero_type, *vessel_id, *relics, *dry_run)),
                _ => None,
            })
            .collect();
        assert_eq!(
            applies,
            vec![
                (3, 1000, [R1, 0, 0, R2, 0, 0], true),
                (3, 1000, [R1, 0, 0, R2, 0, 0], false)
            ]
        );
    }

    #[test]
    fn a_failure_reported_by_the_mod_is_not_shown_as_success() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_secs(2));
        let fake = FakeMod::start(&st, Some(Some("not implemented")));
        fake.report(&st, Some(3), true);
        let r = st.mod_apply(&good()).unwrap();
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"], "not implemented");
    }

    #[test]
    fn a_silent_mod_times_out() {
        let (st, _d) = app(EacState::NotRunning, Duration::from_millis(150));
        let fake = FakeMod::start(&st, None);
        fake.report(&st, Some(3), true);
        let e = st.mod_apply(&good()).unwrap_err();
        assert_eq!((e.status, e.code), (504, "mod_timeout"));
        assert!(e.message.contains("did not answer"));
    }
}
