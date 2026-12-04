//! `/api/loadouts` against real game data and a temp copy of a real save.
//! Skipped unless `NR_GAME_DIR` and `NR_SAVE` are set.

use std::fs;
use std::path::PathBuf;

use nr_app::cli::{Args, build_state};
use nr_app::server::{HttpRequest, route};
use serde_json::Value;

fn args(game: PathBuf, save: PathBuf) -> Args {
    Args {
        port: 0,
        game_dir: Some(game),
        save: Some(save),
        weights: None,
        link_dir: None,
        link_port: 0,
        no_open: true,
        help: false,
    }
}

#[test]
fn loadouts_list_the_vessels_and_presets_of_a_real_save_without_writing() {
    let (Some(game), Some(save)) = (std::env::var_os("NR_GAME_DIR"), std::env::var_os("NR_SAVE"))
    else {
        eprintln!("NR_GAME_DIR / NR_SAVE not set, skipping");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let co2 = dir.path().join("NR0000.co2");
    fs::copy(&save, &co2).unwrap();
    let mut st = build_state(&args(game.into(), co2.clone()), Box::new(|| false)).unwrap();
    let loaded = st.load(co2.to_str().unwrap()).unwrap();
    let profile = loaded["profiles"][0]["index"].as_u64().unwrap();
    let before = fs::read(&co2).unwrap();

    let mut seen_relic = false;
    for hero in 1..=10u8 {
        let req = HttpRequest {
            method: "GET".into(),
            path: "/api/loadouts".into(),
            query: format!("profile={profile}&hero={hero}"),
            host: Some("127.0.0.1:7878".into()),
            ..Default::default()
        };
        let resp = route(&mut st, &req, 7878);
        assert_eq!(resp.status, 200);
        let v: Value = serde_json::from_slice(&resp.body).unwrap();
        for vessel in v["vessels"].as_array().unwrap() {
            assert!(vessel["label"].as_str().is_some_and(|l| !l.is_empty()));
            let slots = vessel["slots"].as_array().unwrap();
            assert_eq!(slots.len(), 6);
            for (i, s) in slots.iter().enumerate() {
                assert_eq!(s["deep"], i >= 3);
                if s["empty"] == false {
                    seen_relic = true;
                    assert!(s["name"].as_str().is_some() || s["missing"] == true);
                }
            }
        }
        for preset in v["presets"].as_array().unwrap() {
            assert_eq!(preset["slots"].as_array().unwrap().len(), 6);
        }
    }
    assert!(
        seen_relic,
        "a real save equips at least one relic somewhere"
    );
    assert_eq!(fs::read(&co2).unwrap(), before, "the save must not change");
}
