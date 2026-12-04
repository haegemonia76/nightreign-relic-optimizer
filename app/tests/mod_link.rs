//! End to end over loopback: the HTTP server of the app, its `ModLink` and the
//! real mod-side client (`nr_mod::link::Link`). No game, no save on disk and no
//! game data are involved: the state holds a synthetic profile.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use nr_app::api::{AppState, GameData, LoadedProfile, LoadedSave, WeightsInfo};
use nr_app::eac::EacState;
use nr_app::modlink::{ModLink, ModLinkConfig};
use nr_app::server::LocalServer;
use nr_core::gamedata::regulation::Regulation;
use nr_core::gamedata::speffect::EffectValues;
use nr_core::gamedata::texts::Texts;
use nr_core::locate::{Located, SaveKind};
use nr_core::save::profile::{HeroLoadout, LoadoutLayout, Profile, Relic, Vessel};
use nr_core::weights::WeightProfile;
use nr_mod::link::{AppMessage, Link, LinkConfig, ModMessage};
use serde_json::{Value, json};

const R1: u32 = 0xC000_0001;
const R2: u32 = 0xC000_0002;

fn http(port: u16, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let body = body.map(|b| b.to_string());
    let mut req = format!("{method} {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n");
    if let Some(b) = &body {
        req += &format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        );
    }
    req += "\r\n";
    s.write_all(req.as_bytes()).unwrap();
    if let Some(b) = &body {
        s.write_all(b.as_bytes()).unwrap();
    }
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8_lossy(&raw);
    let (head, payload) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(payload).unwrap_or(Value::Null))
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

struct StopOnDrop<'a>(&'a AtomicBool);
impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn until(mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn the_mod_connects_reports_and_answers_a_dry_run_apply() {
    let dir = tempfile::tempdir().unwrap();
    let link_file = dir.path().join(nr_proto::LINK_FILE_NAME);
    let (weights, _) = WeightProfile::builtin(None).unwrap();
    let mut state = AppState::new(
        Located::default(),
        Ok(GameData {
            regulation: Regulation::default(),
            texts: Texts::default(),
            values: EffectValues::build(&Regulation::default()),
        }),
        weights,
        WeightsInfo::default(),
        Box::new(|| false),
    );
    // A `.sl2` is loaded on purpose: applying in the game must work for it
    // and must never be able to touch it (the path below does not exist).
    state.loaded = Some(LoadedSave::new(
        "/does/not/exist/NR0000.sl2".into(),
        SaveKind::Sl2,
        None,
        vec![LoadedProfile {
            index: 0,
            profile: profile(),
        }],
        vec![],
    ));
    let link = ModLink::start(ModLinkConfig::new(&link_file, "app-test")).unwrap();
    state.modlink.attach(link, link_file.clone());
    state.modlink.eac = Box::new(|| EacState::NotRunning);
    state.modlink.apply_timeout = Duration::from_secs(10);
    state.modlink.ack_path = Some(dir.path().join("mod-ack.toml"));

    let server = LocalServer::bind(0).unwrap();
    let port = server.port();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| server.serve(&mut state, &stop));
        let _guard = StopOnDrop(&stop);

        // Before the game starts: waiting.
        let (status, st) = http(port, "GET", "/api/state", None);
        assert_eq!(status, 200);
        assert_eq!(st["mod"]["status"], "waiting");
        assert_eq!(st["mod"]["connected"], false);
        assert_eq!(
            st["mod"]["link"]["file"],
            link_file.to_string_lossy().as_ref()
        );

        // The acknowledgement routes: given, shown, revoked; a real apply is
        // refused with 409 until it is given (no mod needed for the refusal).
        let (status, a) = http(port, "GET", "/api/mod/ack", None);
        assert_eq!((status, a["acknowledged"].clone()), (200, json!(false)));
        assert_eq!(st["mod"]["apply_confirmed"], false);
        let real = json!({
            "profile": 0, "hero": "ironeye", "vessel_id": 1000,
            "relics": [R1, 0, 0, R2, 0, 0], "dry_run": false,
        });
        let (status, e) = http(port, "POST", "/api/mod/apply", Some(&real));
        assert_eq!(
            (status, e["error"]["code"].as_str()),
            (409, Some("confirmation_required"))
        );
        let (status, a) = http(port, "POST", "/api/mod/ack", Some(&json!({"accept": true})));
        assert_eq!((status, a["acknowledged"].clone()), (200, json!(true)));
        assert!(a["since"].is_string());
        let (_, s) = http(port, "GET", "/api/state", None);
        assert_eq!(s["mod"]["apply_confirmed"], true);
        let (status, a) = http(port, "DELETE", "/api/mod/ack", None);
        assert_eq!((status, a["acknowledged"].clone()), (200, json!(false)));
        let build = json!({
            "profile": 0, "hero": "ironeye", "vessel_id": 1000,
            "relics": [R1, 0, 0, R2, 0, 0], "dry_run": true,
        });
        let (status, e) = http(port, "POST", "/api/mod/apply", Some(&build));
        assert_eq!(
            (status, e["error"]["code"].as_str()),
            (409, Some("mod_not_connected"))
        );

        // The mod starts: the real client reads the link file the app wrote.
        let mut cfg = LinkConfig::new(
            vec![link_file.clone()],
            "0.1.0-test",
            "1.03.3.0",
            "deadbeef",
        );
        cfg.backoff_base = Duration::from_millis(10);
        cfg.tick = Duration::from_millis(5);
        let client = Link::start(cfg);
        assert!(until(
            || http(port, "GET", "/api/state", None).1["mod"]["connected"] == true
        ));
        client.send(ModMessage::Hero { hero_type: Some(3) });
        // A loaded character and the game's relic inventory (its handles
        // differ from the save's by content-neutral -2).
        let entry = |handle, item_id| nr_proto::RelicEntry {
            handle,
            item_id,
            effects: [1, u32::MAX, u32::MAX],
            curses: [u32::MAX; 3],
            aux: [0; 4],
        };
        client.send(ModMessage::Probe {
            snapshot: nr_proto::ProbeSnapshot {
                game_data_man_ok: true,
                character_loaded: Some(true),
                ..Default::default()
            },
        });
        client.send(ModMessage::Relics {
            generation: 1,
            part: 0,
            parts: 1,
            relics: vec![entry(R1 - 2, 100), entry(R2 - 2, 2_000_100)],
            slots_scanned: 2,
            other_objects: 0,
            notes: vec![],
        });
        assert!(until(|| {
            let m = http(port, "GET", "/api/state", None).1["mod"].clone();
            m["hero"]["key"] == "ironeye" && m["character_loaded"] == true
        }));
        // Wait for the inventory too: apply needs it.
        assert!(until(|| {
            http(port, "GET", "/api/mod/probe", None).1["relics"]["count"]
                .as_u64()
                .is_some_and(|c| c == 2)
        }));
        let (_, st) = http(port, "GET", "/api/state", None);
        assert_eq!(st["mod"]["status"], "connected");
        assert_eq!(st["mod"]["mod_version"], "0.1.0-test");
        assert_eq!(st["mod"]["game_version"], "1.03.3.0");
        assert_eq!(st["mod"]["build_hash"], "deadbeef");
        assert_eq!(st["mod"]["eac"]["status"], "not_running");

        // The dry-run apply blocks in the server until the mod answers.
        let applied = std::thread::scope(|inner| {
            let post = inner.spawn(|| http(port, "POST", "/api/mod/apply", Some(&build)));
            let deadline = Instant::now() + Duration::from_secs(10);
            let seen = loop {
                if let Some(m) = client.poll().into_iter().find_map(|m| match m {
                    AppMessage::Apply {
                        request_id,
                        hero_type,
                        vessel_id,
                        relics,
                        dry_run,
                        ..
                    } => Some((request_id, hero_type, vessel_id, relics, dry_run)),
                    _ => None,
                }) {
                    break m;
                }
                assert!(Instant::now() < deadline, "no Apply reached the mod");
                std::thread::sleep(Duration::from_millis(5));
            };
            assert_eq!(
                (seen.1, seen.2, seen.3, seen.4),
                (3, 1000, [R1 - 2, 0, 0, R2 - 2, 0, 0], true)
            );
            client.send(ModMessage::ApplyResult {
                request_id: seen.0,
                ok: true,
                error: None,
                dry_run: true,
                plan: Some(nr_proto::ApplyPlan {
                    hero_type: 3,
                    vessel_id: 1000,
                    old_relics: [0; 6],
                    new_relics: seen.3,
                    old_current_vessel: Some(1001),
                    new_current_vessel: 1000,
                    mechanism: "test".into(),
                    steps: vec![],
                }),
                undo_available: false,
            });
            post.join().unwrap()
        });
        assert_eq!(applied.0, 200, "{}", applied.1);
        assert_eq!(applied.1["ok"], true);
        assert_eq!(applied.1["dry_run"], true);
        assert_eq!(applied.1["path"], "game");
        assert_eq!(applied.1["save_modified"], false);
        assert_eq!(applied.1["slots"][0]["new"]["handle"], R1 - 2);

        // A mod that replies with a failure is reported as one.
        let post = std::thread::scope(|inner| {
            let post = inner.spawn(|| http(port, "POST", "/api/mod/apply", Some(&build)));
            let id = loop {
                if let Some(id) = client.poll().into_iter().find_map(|m| match m {
                    AppMessage::Apply { request_id, .. } => Some(request_id),
                    _ => None,
                }) {
                    break id;
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            client.send(ModMessage::ApplyResult {
                request_id: id,
                ok: false,
                error: Some("apply is not implemented".into()),
                dry_run: false,
                plan: None,
                undo_available: false,
            });
            post.join().unwrap()
        });
        assert_eq!(post.0, 200);
        assert_eq!(post.1["ok"], false);
        assert_eq!(post.1["error"], "apply is not implemented");

        // The mod quits: the app notices.
        client.shutdown();
        assert!(until(
            || http(port, "GET", "/api/state", None).1["mod"]["connected"] == false
        ));
    });
}

/// The mod answers after the app's wait ran out: the HTTP answer is a 504 that
/// says the request may still be processed, and `GET /api/mod/last-apply`
/// reports the pending request and then the late answer with its delay. The
/// app log is printed (`--nocapture`) to show the lines this leaves.
#[test]
fn a_late_answer_is_reported_by_last_apply_over_http() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join(nr_app::applog::FILE_NAME);
    nr_app::applog::init(Some(log_path.clone()));
    let link_file = dir.path().join(nr_proto::LINK_FILE_NAME);
    let (weights, _) = WeightProfile::builtin(None).unwrap();
    let mut state = AppState::new(
        Located::default(),
        Ok(GameData {
            regulation: Regulation::default(),
            texts: Texts::default(),
            values: EffectValues::build(&Regulation::default()),
        }),
        weights,
        WeightsInfo::default(),
        Box::new(|| false),
    );
    state.loaded = Some(LoadedSave::new(
        "/does/not/exist/NR0000.co2".into(),
        SaveKind::Co2,
        None,
        vec![LoadedProfile {
            index: 0,
            profile: profile(),
        }],
        vec![],
    ));
    let link = ModLink::start(ModLinkConfig::new(&link_file, "app-test")).unwrap();
    state.modlink.attach(link, link_file.clone());
    state.modlink.eac = Box::new(|| EacState::NotRunning);
    // Shorter than the mod's answer below.
    state.modlink.apply_timeout = Duration::from_millis(300);

    let server = LocalServer::bind(0).unwrap();
    let port = server.port();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| server.serve(&mut state, &stop));
        let _guard = StopOnDrop(&stop);
        let mut cfg = LinkConfig::new(vec![link_file.clone()], "0.1.0-test", "1.03.3.0", "dead");
        cfg.backoff_base = Duration::from_millis(10);
        cfg.tick = Duration::from_millis(5);
        let client = Link::start(cfg);
        assert!(until(
            || http(port, "GET", "/api/state", None).1["mod"]["connected"] == true
        ));
        client.send(ModMessage::Hero { hero_type: Some(3) });
        client.send(ModMessage::Probe {
            snapshot: nr_proto::ProbeSnapshot {
                game_data_man_ok: true,
                character_loaded: Some(true),
                ..Default::default()
            },
        });
        client.send(ModMessage::Relics {
            generation: 1,
            part: 0,
            parts: 1,
            relics: vec![],
            slots_scanned: 0,
            other_objects: 0,
            notes: vec![],
        });
        assert!(until(|| {
            let m = http(port, "GET", "/api/state", None).1["mod"].clone();
            m["character_loaded"] == true
        }));
        let (_, none) = http(port, "GET", "/api/mod/last-apply", None);
        assert_eq!(none["state"], "none");

        // An empty build is a dry run the mod answers 700 ms after the 300 ms wait.
        let build = json!({
            "profile": 0, "hero": "ironeye", "vessel_id": 1000,
            "relics": [0, 0, 0, 0, 0, 0], "dry_run": true,
        });
        let (status, timeout, id) = std::thread::scope(|inner| {
            let post = inner.spawn(|| http(port, "POST", "/api/mod/apply", Some(&build)));
            let id = loop {
                if let Some(id) = client.poll().into_iter().find_map(|m| match m {
                    AppMessage::Apply { request_id, .. } => Some(request_id),
                    _ => None,
                }) {
                    break id;
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            let (status, body) = post.join().unwrap();
            (status, body, id)
        });
        assert_eq!(status, 504, "{timeout}");
        assert_eq!(timeout["error"]["code"], "mod_timeout");
        let message = timeout["error"]["message"].as_str().unwrap();
        assert!(message.contains("may still be processed"), "{message}");
        let (_, pending) = http(port, "GET", "/api/mod/last-apply", None);
        assert_eq!(pending["state"], "pending");
        assert_eq!(pending["request_id"], id);

        std::thread::sleep(Duration::from_millis(700));
        client.send(ModMessage::ApplyResult {
            request_id: id,
            ok: true,
            error: None,
            dry_run: true,
            plan: None,
            undo_available: false,
        });
        let mut answered = Value::Null;
        assert!(until(|| {
            answered = http(port, "GET", "/api/mod/last-apply", None).1;
            answered["state"] == "answered"
        }));
        assert_eq!(
            (answered["ok"].clone(), answered["dry_run"].clone()),
            (json!(true), json!(true))
        );
        assert!(
            answered["answered_after_ms"].as_u64().unwrap() >= 900,
            "{answered}"
        );
        client.shutdown();
    });
    eprintln!("--- nr-app.log ---");
    for line in std::fs::read_to_string(&log_path)
        .unwrap_or_default()
        .lines()
    {
        if line.contains("mod apply")
            || line.contains("mod_timeout")
            || line.contains("late answer")
            || line.contains("mod link: answer")
        {
            eprintln!("{line}");
        }
    }
}
