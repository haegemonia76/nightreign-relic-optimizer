//! End-to-end test over a real socket and the maintainer's real data.
//!
//! Runs only when `NR_GAME_DIR` and `NR_SAVE` are set. The save is copied to a
//! temp dir first; the real files are never written. The game probe is
//! injected (always "not running"); the production binary always uses the
//! real probe.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use nr_app::cli::{Args, build_state};
use nr_app::server::LocalServer;
use nr_core::save::container::Container;
use nr_core::save::profile::Profile;
use serde_json::{Value, json};

fn http(
    port: u16,
    method: &str,
    path: &str,
    body: Option<&Value>,
    host: Option<&str>,
) -> (u16, Value) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let host = host.map_or_else(|| format!("127.0.0.1:{port}"), str::to_owned);
    let body = body.map(|b| b.to_string());
    let mut req = format!("{method} {path} HTTP/1.0\r\nHost: {host}\r\n");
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

fn first_profile_of(path: &Path) -> Profile {
    let c = Container::from_bytes(fs::read(path).unwrap()).unwrap();
    Profile::parse(c.entry(0).unwrap()).unwrap()
}

#[test]
fn state_load_builds_and_apply_on_a_temp_copy() {
    let (Some(game), Some(save)) = (std::env::var_os("NR_GAME_DIR"), std::env::var_os("NR_SAVE"))
    else {
        eprintln!("NR_GAME_DIR / NR_SAVE not set, skipping");
        return;
    };
    let save = PathBuf::from(save);
    let dir = tempfile::tempdir().unwrap();
    let co2 = dir.path().join("NR0000.co2");
    let sl2 = dir.path().join("NR0000.sl2");
    let original = fs::read(&save).unwrap();
    fs::write(&co2, &original).unwrap();
    fs::write(&sl2, &original).unwrap();

    let args = Args {
        port: 0,
        game_dir: Some(PathBuf::from(game)),
        save: Some(co2.clone()),
        weights: None,
        link_dir: None,
        link_port: 0,
        no_open: true,
        help: false,
    };
    let mut state = build_state(&args, Box::new(|| false)).unwrap();
    let server = LocalServer::bind(0).unwrap();
    let port = server.port();
    let stop = AtomicBool::new(false);

    std::thread::scope(|scope| {
        scope.spawn(|| server.serve(&mut state, &stop));
        // Stops the server even when an assertion below panics.
        struct StopOnDrop<'a>(&'a AtomicBool);
        impl Drop for StopOnDrop<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let _guard = StopOnDrop(&stop);

        // Page and state.
        let (status, _) = http(port, "GET", "/", None, None);
        assert_eq!(status, 200);
        let (status, st) = http(port, "GET", "/api/state", None, None);
        assert_eq!(status, 200);
        assert_eq!(st["game_data"]["ready"], true);
        assert_eq!(st["game_running"], false);
        assert_eq!(st["saves"][0]["path"], co2.to_string_lossy().as_ref());
        assert_eq!(st["saves"][0]["writable"], true);

        // A foreign Host header is refused.
        let (status, _) = http(port, "GET", "/api/state", None, Some("evil.example"));
        assert_eq!(status, 403);

        // Load.
        let t = Instant::now();
        let (status, loaded) = http(port, "POST", "/api/load", Some(&json!({"path": co2})), None);
        assert_eq!(status, 200, "{loaded}");
        eprintln!("load: {:?}", t.elapsed());
        let profile = &loaded["profiles"][0];
        let index = profile["index"].as_u64().unwrap();
        assert!(profile["relics"].as_u64().unwrap() > 0);
        let hero = profile["heroes"][0].as_u64().unwrap();

        let (status, heroes) = http(
            port,
            "GET",
            &format!("/api/heroes?profile={index}"),
            None,
            None,
        );
        assert_eq!(status, 200);
        assert_eq!(heroes["heroes"].as_array().unwrap().len(), 10);

        // Builds: names resolved, cached on the second call.
        let q = format!("/api/builds?profile={index}&hero={hero}&objective=damage");
        let t = Instant::now();
        let (status, b1) = http(port, "GET", &q, None, None);
        assert_eq!(status, 200, "{b1}");
        eprintln!("builds (cold): {:?}", t.elapsed());
        let r = &b1;
        assert_eq!(r["cached"], false);
        assert_eq!(r["mix"]["damage"], 100.0);
        let builds = r["builds"].as_array().unwrap();
        assert!(!builds.is_empty() && builds.len() <= 5);
        let relic = builds[0]["slots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["empty"] == false)
            .unwrap();
        assert!(!relic["name"].as_str().unwrap().starts_with("Relic #"));
        assert!(
            !relic["effects"][0]["name"]
                .as_str()
                .unwrap()
                .starts_with("Effect #")
        );
        // Only owned vessels are proposed; ownership is reported per vessel.
        assert!(builds.iter().all(|b| b["vessel_ownership"] == "owned"));
        let listed = b1["vessels"].as_array().unwrap();
        assert!(!listed.is_empty());
        assert!(listed.iter().all(|v| {
            ["owned", "not_owned", "unknown"].contains(&v["ownership"].as_str().unwrap())
        }));
        assert!(b1["ownership_note"].is_null() || b1["ownership_note"].is_string());
        let t = Instant::now();
        let (_, b2) = http(port, "GET", &q, None, None);
        eprintln!("builds (cached): {:?}", t.elapsed());
        assert_eq!(b2["cached"], true);
        assert_eq!(b2["builds"], r["builds"]);

        // A mix: separate scores per active objective, `count` honoured.
        let mq = format!(
            "/api/builds?profile={index}&hero={hero}\
             &mix=damage%3A40%2Csurvivability%3A20%2Csupport%3A20%2Cexploration%3A20&count=2"
        );
        let (status, mixed) = http(port, "GET", &mq, None, None);
        assert_eq!(status, 200, "{mixed}");
        assert!(mixed["builds"].as_array().unwrap().len() <= 2);
        let scores = mixed["builds"][0]["objective_scores"].as_object().unwrap();
        assert_eq!(scores.len(), 4);
        // Invalid requests are 400: no objective, `all`, empty/zero/over-range mixes, bad count.
        for bad in [
            format!("/api/builds?profile={index}&hero={hero}"),
            format!("/api/builds?profile={index}&hero={hero}&objective=all"),
            format!("/api/builds?profile={index}&hero={hero}&mix=damage%3A0"),
            format!("/api/builds?profile={index}&hero={hero}&mix=damage%3A101"),
            format!("/api/builds?profile={index}&hero={hero}&mix=tank%3A10"),
            format!("/api/builds?profile={index}&hero={hero}&mix=damage%3A10&objective=damage"),
            format!("/api/builds?profile={index}&hero={hero}&objective=damage&count=0"),
            format!("/api/builds?profile={index}&hero={hero}&objective=damage&count=11"),
        ] {
            let (status, e) = http(port, "GET", &bad, None, None);
            assert_eq!(status, 400, "{bad}: {e}");
        }

        // Apply on the .co2 copy.
        let top = &builds[0];
        let apply = json!({
            "path": co2, "profile": index, "hero": hero,
            "vessel_id": top["vessel_id"], "relics": top["handles"], "name": "NR e2e",
        });
        let before = first_profile_of(&co2);
        let (status, done) = http(port, "POST", "/api/apply", Some(&apply), None);
        if before.free_preset_slots().next().is_some() {
            assert_eq!(status, 200, "{done}");
            let backup = PathBuf::from(done["backup"].as_str().unwrap());
            assert_eq!(fs::read(backup).unwrap(), original);
            let after = first_profile_of(&co2);
            let new = after
                .presets
                .iter()
                .find(|p| p.valid && p.name == "NR e2e")
                .expect("preset present after re-parse");
            assert_eq!(new.hero_id as u64, hero);
            assert_eq!(new.vessel_id as u64, top["vessel_id"].as_u64().unwrap());
            let handles: Vec<u64> = new.relics.iter().map(|&h| u64::from(h)).collect();
            let want: Vec<u64> = top["handles"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();
            assert_eq!(handles, want);
            // The server re-read the file: the cache was dropped.
            let (_, again) = http(port, "GET", &q, None, None);
            assert_eq!(again["cached"], false);
        } else {
            assert_eq!(status, 409, "{done}");
        }

        // The .sl2 copy loads and optimises; editing it needs the explicit,
        // per-request risk acceptance.
        let (status, l) = http(port, "POST", "/api/load", Some(&json!({"path": sl2})), None);
        assert_eq!(status, 200, "{l}");
        assert_eq!(l["needs_risk_acceptance"], true);
        let (status, b) = http(port, "GET", &q, None, None);
        assert_eq!(status, 200);
        assert!(!b["builds"].as_array().unwrap().is_empty());
        let apply_sl2 = json!({
            "path": sl2, "profile": index, "hero": hero,
            "vessel_id": top["vessel_id"], "relics": top["handles"], "name": "NR e2e sl2",
        });
        let (status, e) = http(port, "POST", "/api/apply", Some(&apply_sl2), None);
        assert_eq!(status, 409);
        assert_eq!(e["error"]["code"], "risk_acceptance_required");
        assert_eq!(
            e["error"]["message"],
            "Editing the .sl2 needs your explicit acceptance of the ban risk."
        );
        assert_eq!(fs::read(&sl2).unwrap(), original);
        let mut declined = apply_sl2.clone();
        declined["accept_ban_risk"] = json!(false);
        let (status, _) = http(port, "POST", "/api/apply", Some(&declined), None);
        assert_eq!(status, 409);
        assert_eq!(fs::read(&sl2).unwrap(), original);

        let mut accepted = apply_sl2.clone();
        accepted["accept_ban_risk"] = json!(true);
        let (status, done) = http(port, "POST", "/api/apply", Some(&accepted), None);
        if first_profile_of(&sl2).free_preset_slots().next().is_some() {
            assert_eq!(status, 200, "{done}");
            let backup = PathBuf::from(done["backup"].as_str().unwrap());
            assert!(backup.to_string_lossy().contains("NR0000.sl2.bak-"));
            assert_eq!(fs::read(backup).unwrap(), original);
            let after = first_profile_of(&sl2);
            assert!(
                after
                    .presets
                    .iter()
                    .any(|p| p.valid && p.name == "NR e2e sl2")
            );
            // The acceptance was not remembered: the next request is refused.
            let (status, e) = http(port, "POST", "/api/apply", Some(&apply_sl2), None);
            assert_eq!(status, 409);
            assert_eq!(e["error"]["code"], "risk_acceptance_required");
        } else {
            assert_eq!(status, 409, "{done}");
        }
    });
}
