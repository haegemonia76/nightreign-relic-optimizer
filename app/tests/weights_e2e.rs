//! Weight overrides against real game data and a temp copy of a real save.
//! Skipped unless `NR_GAME_DIR` and `NR_SAVE` are set.

use std::fs;
use std::path::PathBuf;

use nr_app::cli::{Args, build_state};
use serde_json::json;

fn args(game: PathBuf, save: PathBuf, weights: PathBuf) -> Args {
    Args {
        port: 0,
        game_dir: Some(game),
        save: Some(save),
        weights: Some(weights),
        link_dir: None,
        link_port: 0,
        no_open: true,
        help: false,
    }
}

#[test]
fn an_override_changes_the_shown_builds_and_survives_a_restart() {
    let (Some(game), Some(save)) = (std::env::var_os("NR_GAME_DIR"), std::env::var_os("NR_SAVE"))
    else {
        eprintln!("NR_GAME_DIR / NR_SAVE not set, skipping");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let co2 = dir.path().join("NR0000.co2");
    fs::copy(&save, &co2).unwrap();
    let weights = dir.path().join("cfg").join("weights.toml");

    let mut st = build_state(
        &args(game.clone().into(), co2.clone(), weights.clone()),
        Box::new(|| false),
    )
    .unwrap();
    let loaded = st.load(co2.to_str().unwrap()).unwrap();
    let profile = loaded["profiles"][0]["index"].as_u64().unwrap() as usize;
    let hero = nr_app::api::parse_hero(
        &loaded["profiles"][0]["heroes"][0]
            .as_u64()
            .unwrap()
            .to_string(),
    )
    .unwrap();
    let objective = nr_core::weights::Objective::Damage;
    let mix = nr_core::mix::Mix::single(objective);
    let score = |st: &mut nr_app::api::AppState| {
        st.builds(profile, hero, &mix).unwrap()["builds"][0]["score"]
            .as_f64()
            .unwrap_or(0.0)
    };
    let before = score(&mut st);
    let rows = st
        .weight_contributions(profile, hero, objective, &mix)
        .unwrap();
    let top = rows["rows"][0].clone();
    assert!(top["contribution"].as_f64().unwrap() != 0.0 || before == 0.0);

    st.set_weight_override(&json!({
        "hero": nr_app::api::hero_key(hero), "objective": "damage",
        "kind": top["kind"], "key": top["key"], "weight": 500.0,
    }))
    .unwrap();
    let after = score(&mut st);
    assert_ne!(before, after, "the build score must follow the weight");
    let rows = st
        .weight_contributions(profile, hero, objective, &mix)
        .unwrap();
    let row = rows["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["key"] == top["key"])
        .unwrap();
    assert_eq!(
        (row["weight"].as_f64(), row["overridden"].as_bool()),
        (Some(500.0), Some(true))
    );

    let mut again =
        build_state(&args(game.into(), co2.clone(), weights), Box::new(|| false)).unwrap();
    again.load(co2.to_str().unwrap()).unwrap();
    assert_eq!(score(&mut again), after);
}
