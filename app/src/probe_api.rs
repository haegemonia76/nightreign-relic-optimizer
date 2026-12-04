//! `GET /api/mod/probe`: the in-game mod's latest read-only memory probe
//! (ADR 0007, slice 5) and its comparison with a parsed save.
//!
//! The comparison is pure ([`compare`]): it lines the snapshot up against one
//! [`Profile`] and returns rows of `{field, in_game, in_save, match}` plus a
//! verdict. The save only reflects what the game last wrote, so differences
//! are expected when the player changed something since; the response says so.

use std::thread::sleep;
use std::time::{Duration, Instant};

use nr_core::save::profile::{HeroLoadout, Profile, Vessel};
use nr_proto::{ProbePreset, ProbeSnapshot, ProbeVessel};
use serde::Serialize;
use serde_json::{Value, json};

pub mod handle_map;

use handle_map::HandleMap;

use crate::api::{ApiError, AppState, find_profile, not_loaded};

/// How long `refresh=1` waits for the mod's answer.
const REFRESH_WAIT: Duration = Duration::from_secs(3);

/// What the verdict of a comparison says.
pub const EXPLANATION: &str = "The save file only holds what the game last wrote to disk. \
Differences are expected if you changed the loadout, hero, presets or vessels since the game \
last saved (it saves on its own schedule, for example when you leave an area or quit). For a \
meaningful check, save in game (change area or return to the title), reload the save in the \
app, then probe again. A systematic difference in every row means the mod reads the wrong \
memory.";

/// Shown instead of a comparison while the game has no loaded character.
pub const UNLOADED_MESSAGE: &str = "game data looks unloaded: load a character (Roundtable) \
and probe again. Until a character is loaded the game holds defaults (no presets, empty \
vessels, default current vessels), so comparing them with the save would only list \
mismatches.";

/// One compared value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    /// What is compared, for example `hero 4 current vessel`.
    pub field: String,
    /// The value read from game memory; `None` when the mod could not read it.
    pub in_game: Option<String>,
    /// The value in the save; `None` when the save has no such entry.
    pub in_save: Option<String>,
    /// Both values are present and equal.
    #[serde(rename = "match")]
    pub matched: bool,
}

/// Overall result of a comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Every compared value is equal.
    Match,
    /// At least one compared value differs.
    Differences,
    /// Nothing could be compared (the probe read no usable value).
    NoData,
    /// The game holds no loaded character yet; nothing was compared.
    Unloaded,
}

/// The comparison of one snapshot with one profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Overall result.
    pub verdict: Verdict,
    /// Rows where both sides have a value.
    pub compared: usize,
    /// Compared rows that differ.
    pub mismatches: usize,
    /// Rows where the game side could not be read.
    pub unreadable: usize,
    /// Every row.
    pub rows: Vec<Row>,
    /// Why differences can be harmless.
    pub explanation: &'static str,
}

fn handles(h: &[u32; 6]) -> String {
    let parts: Vec<String> = h
        .iter()
        .map(|&v| {
            if v == 0 {
                "0".to_owned()
            } else {
                format!("{v:#010x}")
            }
        })
        .collect();
    format!("[{}]", parts.join(", "))
}

/// Sorted, comma separated ids.
fn ids(it: impl Iterator<Item = u32>) -> String {
    let mut v: Vec<u32> = it.collect();
    v.sort_unstable();
    v.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
}

fn opt_idx(v: Option<u8>) -> String {
    v.map_or_else(|| "unset".to_owned(), |i| i.to_string())
}

/// Equal values give a matching row; a missing side never matches.
fn row(field: impl Into<String>, in_game: Option<String>, in_save: Option<String>) -> Row {
    let matched = in_game.is_some() && in_game == in_save;
    Row {
        field: field.into(),
        in_game,
        in_save,
        matched,
    }
}

fn vessel_rows(rows: &mut Vec<Row>, label: &str, game: &ProbeVessel, save: Option<&Vessel>) {
    rows.push(row(
        format!("{label} vessel {} relics", game.vessel_id),
        Some(handles(&game.relics)),
        save.map(|v| handles(&v.relics)),
    ));
}

fn preset_rows(rows: &mut Vec<Row>, game: &ProbePreset, profile: &Profile) {
    let i = game.index;
    let save = profile
        .presets
        .get(i as usize)
        .filter(|p| p.valid && p.index == i as usize);
    rows.push(row(
        format!("preset {i} name"),
        Some(game.name.clone()),
        save.map(|p| p.name.clone()),
    ));
    rows.push(row(
        format!("preset {i} hero"),
        Some(game.hero_id.to_string()),
        save.map(|p| p.hero_id.to_string()),
    ));
    rows.push(row(
        format!("preset {i} vessel"),
        Some(game.vessel_id.to_string()),
        save.map(|p| p.vessel_id.to_string()),
    ));
    rows.push(row(
        format!("preset {i} relics"),
        Some(handles(&game.relics)),
        save.map(|p| handles(&p.relics)),
    ));
}

/// Compares `snapshot` with `profile`. Pure.
pub fn compare(snapshot: &ProbeSnapshot, profile: &Profile) -> Report {
    if snapshot.character_loaded == Some(false) {
        return Report {
            verdict: Verdict::Unloaded,
            compared: 0,
            mismatches: 0,
            unreadable: 0,
            rows: Vec::new(),
            explanation: UNLOADED_MESSAGE,
        };
    }
    let loaded = snapshot.character_loaded == Some(true);
    let mut rows: Vec<Row> = Vec::new();
    let save_heroes: Vec<u8> = profile.heroes.iter().map(|h| h.hero_type).collect();
    let list = save_heroes
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    // The save has no "current hero"; the best check is that the hero is one
    // the save knows about.
    rows.push(Row {
        field: "current hero is a hero of the save".into(),
        in_game: snapshot.hero_type.map(|h| h.to_string()),
        in_save: Some(format!("heroes in save: {list}")),
        matched: snapshot.hero_type.is_some_and(|h| save_heroes.contains(&h)),
    });

    for h in &snapshot.per_hero {
        let n = h.hero_type;
        let save: Option<&HeroLoadout> = profile.heroes.iter().find(|s| s.hero_type == n);
        rows.push(row(
            format!("hero {n} current vessel"),
            h.cur_vessel_id.map(|v| v.to_string()),
            save.map(|s| s.cur_vessel_id.to_string()),
        ));
        rows.push(row(
            format!("hero {n} current preset index"),
            Some(opt_idx(h.cur_preset_idx)),
            save.map(|s| opt_idx(s.cur_preset_idx)),
        ));
        rows.push(row(
            format!("hero {n} universal vessel ids"),
            Some(ids(h.universal_vessels.iter().map(|v| v.vessel_id))),
            save.map(|s| ids(s.universal_vessels.iter().map(|v| v.vessel_id))),
        ));
        if loaded {
            for v in &h.universal_vessels {
                let found = save.and_then(|s| {
                    s.universal_vessels
                        .iter()
                        .find(|x| x.vessel_id == v.vessel_id)
                });
                vessel_rows(&mut rows, &format!("hero {n} universal"), v, found);
            }
        }
    }

    // Hero vessels (x000-x006 of every hero) live in one tree off the
    // container; the save keeps them per hero block. Only compared once the
    // container was reached.
    if snapshot.preset_count.is_some() {
        rows.push(row(
            "hero vessel ids",
            Some(ids(snapshot.hero_vessels.iter().map(|v| v.vessel_id))),
            Some(ids(profile
                .heroes
                .iter()
                .flat_map(|h| &h.hero_vessels)
                .map(|v| v.vessel_id))),
        ));
        if loaded {
            for v in &snapshot.hero_vessels {
                let found = profile
                    .heroes
                    .iter()
                    .flat_map(|h| &h.hero_vessels)
                    .find(|x| x.vessel_id == v.vessel_id);
                vessel_rows(&mut rows, "hero", v, found);
            }
        }
    }

    rows.push(row(
        "preset slot count",
        snapshot.preset_count.map(|c| c.to_string()),
        Some(profile.presets.len().to_string()),
    ));
    if snapshot.preset_count.is_some() {
        let save_valid = profile.presets.iter().filter(|p| p.valid).count();
        rows.push(row(
            "valid preset count",
            Some(snapshot.presets.len().to_string()),
            Some(save_valid.to_string()),
        ));
        for p in &snapshot.presets {
            preset_rows(&mut rows, p, profile);
        }
        for p in profile.presets.iter().filter(|p| p.valid) {
            if !snapshot.presets.iter().any(|g| g.index as usize == p.index) {
                rows.push(row(
                    format!("preset {} exists", p.index),
                    Some("free slot".into()),
                    Some(format!("valid: {}", p.name)),
                ));
            }
        }
    }

    let compared = rows
        .iter()
        .filter(|r| r.in_game.is_some() && r.in_save.is_some())
        .count();
    let mismatches = rows
        .iter()
        .filter(|r| !r.matched && r.in_game.is_some())
        .count();
    let unreadable = rows.iter().filter(|r| r.in_game.is_none()).count();
    let verdict = if compared == 0 {
        Verdict::NoData
    } else if mismatches > 0 {
        Verdict::Differences
    } else {
        Verdict::Match
    };
    Report {
        verdict,
        compared,
        mismatches,
        unreadable,
        rows,
        explanation: EXPLANATION,
    }
}

/// Value of `key` in a query string (the keys used here need no decoding).
fn param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (k == key).then_some(v)
    })
}

impl AppState {
    /// The save-to-game relic handle map of `profile_index` built from the
    /// mod's latest relic inventory (use [`HandleMap::translate`] on it).
    /// Errors: no save loaded or no such profile, mod not connected, no
    /// inventory received yet.
    pub fn handle_map(&self, profile_index: usize) -> Result<HandleMap, ApiError> {
        let loaded = self.loaded.as_ref().ok_or_else(not_loaded)?;
        let profile = &find_profile(loaded, profile_index)?.profile;
        let state = self
            .modlink
            .link
            .as_ref()
            .map(|l| l.state())
            .filter(|s| s.connected)
            .ok_or_else(|| {
                ApiError::new(409, "mod_not_connected", "the in-game mod is not connected")
            })?;
        let relics = state.relics.ok_or_else(|| {
            ApiError::new(
                409,
                "no_relics",
                "the mod has not sent its relic inventory yet",
            )
        })?;
        Ok(HandleMap::build(&profile.relics, &relics.relics))
    }

    /// `GET /api/mod/probe?profile=<n>&refresh=1`.
    ///
    /// Returns the latest probe the mod sent. With `profile` (the index
    /// passed to `/api/load`'s profiles) it also compares the probe with that
    /// parsed Profile, and, once the mod has sent its relic inventory, maps the
    /// save's relic handles to the game's by content (`handle_map`). With
    /// `refresh=1` it first asks the mod for a fresh probe and relic inventory
    /// and waits a few seconds for the answers.
    pub fn mod_probe(&self, query: &str) -> Result<Value, ApiError> {
        let profile_index = match param(query, "profile") {
            None | Some("") => None,
            Some(s) => Some(
                s.parse::<usize>()
                    .map_err(|_| ApiError::bad("`profile` must be a number"))?,
            ),
        };
        let refresh = matches!(param(query, "refresh"), Some("1" | "true"));
        let profile = match profile_index {
            Some(index) => {
                let loaded = self.loaded.as_ref().ok_or_else(not_loaded)?;
                Some((index, &find_profile(loaded, index)?.profile))
            }
            None => None,
        };

        let Some(link) = self.modlink.link.as_ref() else {
            return Ok(json!({
                "status": "no_link",
                "message": "the app did not start the mod link (see /api/state, `mod`)",
                "snapshot": null,
                "comparison": null,
            }));
        };
        let before = link.state();
        if !before.connected {
            return Ok(json!({
                "status": "mod_not_connected",
                "message": "the in-game mod is not connected",
                "snapshot": null,
                "comparison": null,
            }));
        }
        let state = if refresh && link.request_probe() && link.request_relics() {
            let deadline = Instant::now() + REFRESH_WAIT;
            loop {
                let s = link.state();
                let both =
                    s.probe_count > before.probe_count && s.relics_count > before.relics_count;
                if !s.connected || both || Instant::now() >= deadline {
                    break s;
                }
                sleep(Duration::from_millis(25));
            }
        } else {
            before
        };
        let Some(snapshot) = state.probe.as_ref() else {
            return Ok(json!({
                "status": "no_probe_yet",
                "message": "the mod is connected but has not sent a probe yet; it retries until the game data is readable (title screen)",
                "snapshot": null,
                "comparison": null,
            }));
        };
        let comparison = profile.map(|(_, p)| compare(snapshot, p));
        let (handle_map, handle_map_note) = match (profile, state.relics.as_ref()) {
            (Some((_, p)), Some(relics)) => {
                let map = HandleMap::build(&p.relics, &relics.relics);
                let (verification, note) = if snapshot.character_loaded == Some(true) {
                    (Some(map.verify(snapshot, p, &relics.relics)), None)
                } else {
                    (
                        None,
                        Some("verification against vessels and presets skipped: no loaded character in the game".to_owned()),
                    )
                };
                (json!(map.report(verification, note)), Value::Null)
            }
            (None, _) => (
                Value::Null,
                json!("add ?profile=<index> to map the save's relics"),
            ),
            (_, None) => (
                Value::Null,
                json!("no relic inventory received yet; load a character, or add refresh=1"),
            ),
        };
        Ok(json!({
            "status": "ok",
            "probe_count": state.probe_count,
            "snapshot": snapshot,
            "profile": profile.map(|(i, _)| i),
            "comparison": comparison,
            "relics": state.relics.as_ref().map(|r| json!({
                "count": r.relics.len(),
                "inventories_received": state.relics_count,
                "slots_scanned": r.slots_scanned,
                "other_objects": r.other_objects,
                "notes": r.notes,
            })),
            "handle_map": handle_map,
            "handle_map_note": handle_map_note,
            "comparison_note": if profile.is_some() {
                Value::Null
            } else {
                json!("add ?profile=<index> to compare with a loaded save profile")
            },
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nr_core::save::profile::{LoadoutLayout, OwnershipData, Preset};
    use nr_proto::ProbeHero;

    fn vessel(id: u32, base: u32) -> Vessel {
        Vessel {
            vessel_id: id,
            relics: [base, base + 1, base + 2, 0, 0, 0],
        }
    }

    fn pv(id: u32, base: u32) -> ProbeVessel {
        let v = vessel(id, base);
        ProbeVessel {
            vessel_id: v.vessel_id,
            relics: v.relics,
        }
    }

    fn save_preset(index: usize, valid: bool, name: &str, hero: u8, vessel: u32) -> Preset {
        Preset {
            index,
            valid,
            hero_id: hero,
            counter: 0,
            name: name.into(),
            vessel_id: vessel,
            relics: [0xC000_0001 + index as u32, 0, 0, 0, 0, 0],
            filetime: 0,
            offset: 0,
        }
    }

    /// Hero 3 and 4; presets 0 (valid, hero 4), 1 (free), 2 (valid, hero 3).
    fn profile() -> Profile {
        let universal = vec![vessel(19000, 50)];
        Profile {
            player_name: "T".into(),
            murk: 0,
            relics: vec![],
            heroes: vec![
                HeroLoadout {
                    hero_type: 3,
                    cur_preset_idx: Some(2),
                    cur_vessel_id: 2000,
                    universal_vessels: universal.clone(),
                    hero_vessels: vec![vessel(2000, 20)],
                },
                HeroLoadout {
                    hero_type: 4,
                    cur_preset_idx: None,
                    cur_vessel_id: 1000,
                    universal_vessels: universal,
                    hero_vessels: vec![vessel(1000, 10), vessel(1001, 11)],
                },
            ],
            presets: vec![
                save_preset(0, true, "Duchess", 4, 1000),
                save_preset(1, false, "", 0, 0),
                save_preset(2, true, "Ironeye", 3, 2000),
            ],
            layout: LoadoutLayout {
                chunk_offset: 0,
                payload_size: 0,
                presets_offset: 0,
                preset_count: 3,
            },
            name_offset: 0,
            ownership: OwnershipData::default(),
        }
    }

    /// A snapshot identical to `profile()`.
    fn matching() -> ProbeSnapshot {
        ProbeSnapshot {
            game_data_man_ok: true,
            hero_type: Some(4),
            per_hero: vec![
                ProbeHero {
                    hero_type: 3,
                    cur_vessel_id: Some(2000),
                    cur_preset_idx: Some(2),
                    universal_vessels: vec![pv(19000, 50)],
                },
                ProbeHero {
                    hero_type: 4,
                    cur_vessel_id: Some(1000),
                    cur_preset_idx: None,
                    universal_vessels: vec![pv(19000, 50)],
                },
            ],
            hero_vessels: vec![pv(2000, 20), pv(1000, 10), pv(1001, 11)],
            preset_count: Some(3),
            character_loaded: Some(true),
            presets: vec![
                ProbePreset {
                    index: 0,
                    hero_id: 4,
                    name: "Duchess".into(),
                    vessel_id: 1000,
                    relics: [0xC000_0001, 0, 0, 0, 0, 0],
                },
                ProbePreset {
                    index: 2,
                    hero_id: 3,
                    name: "Ironeye".into(),
                    vessel_id: 2000,
                    relics: [0xC000_0003, 0, 0, 0, 0, 0],
                },
            ],
            notes: vec![],
        }
    }

    fn find<'a>(r: &'a Report, field: &str) -> &'a Row {
        r.rows
            .iter()
            .find(|x| x.field == field)
            .unwrap_or_else(|| panic!("no row {field}: {:?}", r.rows))
    }

    #[test]
    fn identical_state_matches_everywhere() {
        let r = compare(&matching(), &profile());
        assert_eq!(r.verdict, Verdict::Match, "{:#?}", r.rows);
        assert_eq!((r.mismatches, r.unreadable), (0, 0));
        assert_eq!(r.compared, r.rows.len());
        assert!(find(&r, "current hero is a hero of the save").matched);
        assert!(find(&r, "hero 4 current preset index").matched);
        assert_eq!(find(&r, "valid preset count").in_save.as_deref(), Some("2"));
        assert_eq!(
            find(&r, "preset 2 relics").in_game.as_deref(),
            Some("[0xc0000003, 0, 0, 0, 0, 0]")
        );
        assert!(r.explanation.contains("last wrote"));
    }

    #[test]
    fn each_kind_of_difference_is_reported() {
        let mut s = matching();
        s.hero_type = Some(7); // not in the save
        s.per_hero[0].cur_vessel_id = Some(2001);
        s.per_hero[1].cur_preset_idx = Some(0);
        s.hero_vessels[2].relics[0] = 999;
        s.hero_vessels.push(pv(1005, 1)); // not in the save
        s.per_hero[1].universal_vessels[0].relics[1] = 5;
        s.presets[0].name = "Other".into();
        s.presets[1].relics[2] = 1;
        s.presets.push(ProbePreset {
            index: 1, // free in the save
            hero_id: 4,
            name: "New".into(),
            vessel_id: 1000,
            relics: [0; 6],
        });
        let r = compare(&s, &profile());
        assert_eq!(r.verdict, Verdict::Differences);
        for bad in [
            "current hero is a hero of the save",
            "hero 3 current vessel",
            "hero 4 current preset index",
            "hero vessel 1001 relics",
            "hero vessel 1005 relics",
            "hero vessel ids",
            "hero 4 universal vessel 19000 relics",
            "preset 0 name",
            "preset 2 relics",
            "preset 1 name",
            "valid preset count",
        ] {
            assert!(!find(&r, bad).matched, "{bad}");
        }
        assert_eq!(find(&r, "hero vessel 1005 relics").in_save, None);
        assert_eq!(find(&r, "preset 1 name").in_save, None);
        // Untouched rows still match.
        assert!(find(&r, "hero 3 current preset index").matched);
        assert!(find(&r, "hero vessel 1000 relics").matched);
        assert!(find(&r, "preset 0 vessel").matched);
        assert!(find(&r, "preset slot count").matched);
        assert!(find(&r, "hero 3 universal vessel ids").matched);
        assert!(find(&r, "hero 3 universal vessel 19000 relics").matched);
    }

    #[test]
    fn unloaded_game_gives_one_message_instead_of_mismatches() {
        let mut s = matching();
        s.character_loaded = Some(false);
        // Defaults everywhere: would be dozens of mismatches if compared.
        s.presets.clear();
        s.per_hero[0].cur_vessel_id = Some(3000);
        let r = compare(&s, &profile());
        assert_eq!(r.verdict, Verdict::Unloaded);
        assert!(r.rows.is_empty());
        assert!(r.explanation.contains("load a character (Roundtable)"));
        assert_eq!(serde_json::to_value(&r).unwrap()["verdict"], "unloaded");
    }

    #[test]
    fn relic_handle_rows_only_exist_for_a_loaded_character() {
        let mut s = matching();
        s.character_loaded = None; // structures read, loaded state unknown
        let r = compare(&s, &profile());
        assert!(
            r.rows
                .iter()
                .all(|x| !x.field.ends_with("relics") || x.field.starts_with("preset"))
        );
        assert!(r.rows.iter().any(|x| x.field == "hero vessel ids"));
        let r = compare(&matching(), &profile());
        assert!(r.rows.iter().any(|x| x.field == "hero vessel 2000 relics"));
    }

    #[test]
    fn save_preset_missing_in_game_is_flagged() {
        let mut s = matching();
        s.presets.remove(1); // game has no preset 2 any more
        let r = compare(&s, &profile());
        let row = find(&r, "preset 2 exists");
        assert!(!row.matched);
        assert_eq!(row.in_game.as_deref(), Some("free slot"));
        assert_eq!(row.in_save.as_deref(), Some("valid: Ironeye"));
    }

    #[test]
    fn unreadable_probe_gives_no_data_not_a_false_match() {
        let s = ProbeSnapshot {
            notes: vec!["GameDataMan: pointer at 0x1 is null".into()],
            ..ProbeSnapshot::default()
        };
        let r = compare(&s, &profile());
        assert_eq!(r.verdict, Verdict::NoData);
        assert!(r.unreadable > 0);
        assert!(r.rows.iter().all(|x| !x.matched));
        // No preset rows when the slot count is unknown.
        assert!(
            r.rows
                .iter()
                .all(|x| !x.field.starts_with("preset ") || x.field == "preset slot count")
        );
    }

    #[test]
    fn partially_readable_probe_compares_only_what_it_has() {
        let mut s = matching();
        s.per_hero.clear();
        s.hero_vessels.clear();
        s.preset_count = None;
        s.presets.clear();
        let r = compare(&s, &profile());
        // Only the hero check and the slot count (unreadable) are left.
        assert!(find(&r, "current hero is a hero of the save").matched);
        assert_eq!(find(&r, "preset slot count").in_game, None);
        assert_eq!(r.unreadable, 1);
        assert_eq!((r.compared, r.verdict), (1, Verdict::Match));
    }

    #[test]
    fn rows_serialise_with_the_documented_keys() {
        let r = compare(&matching(), &profile());
        let v = serde_json::to_value(&r.rows[0]).unwrap();
        assert_eq!(
            v,
            json!({
                "field": "current hero is a hero of the save",
                "in_game": "4",
                "in_save": "heroes in save: 3, 4",
                "match": true,
            })
        );
        assert_eq!(serde_json::to_value(&r).unwrap()["verdict"], "match");
    }

    #[test]
    fn query_parsing() {
        assert_eq!(param("profile=2&refresh=1", "refresh"), Some("1"));
        assert_eq!(param("profile=2", "refresh"), None);
        assert_eq!(param("profile", "profile"), Some(""));
    }

    mod handler {
        use super::*;
        use crate::api::{GameData, LoadedProfile, LoadedSave, WeightsInfo};
        use crate::modlink::{ModLink, ModLinkConfig};
        use nr_core::gamedata::regulation::Regulation;
        use nr_core::gamedata::speffect::EffectValues;
        use nr_core::gamedata::texts::Texts;
        use nr_core::locate::{Located, SaveKind};
        use nr_core::weights::WeightProfile;
        use nr_proto::{AppMessage, LINK_FILE_NAME, ModMessage, PROTOCOL_VERSION};
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpStream;

        fn app() -> AppState {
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
            st
        }

        struct FakeMod {
            w: TcpStream,
            r: BufReader<TcpStream>,
        }

        impl FakeMod {
            fn send(&mut self, m: &ModMessage) {
                self.w.write_all(&nr_proto::encode(m).unwrap()).unwrap();
            }
            fn recv(&mut self) -> AppMessage {
                let mut l = String::new();
                self.r.read_line(&mut l).unwrap();
                nr_proto::decode_app(l.as_bytes()).unwrap()
            }
        }

        fn connect(st: &mut AppState, dir: &std::path::Path) -> FakeMod {
            let path = dir.join(LINK_FILE_NAME);
            let link = ModLink::start(ModLinkConfig::new(&path, "app-test")).unwrap();
            let s = TcpStream::connect(("127.0.0.1", link.port())).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut f = FakeMod {
                w: s.try_clone().unwrap(),
                r: BufReader::new(s),
            };
            f.send(&ModMessage::Hello {
                protocol: PROTOCOL_VERSION,
                mod_version: "m".into(),
                game_version: "g".into(),
                build_hash: "h".into(),
                token: link.token().into(),
            });
            assert!(matches!(f.recv(), AppMessage::Welcome { .. }));
            let t0 = Instant::now();
            while !link.state().connected {
                assert!(t0.elapsed() < Duration::from_secs(5));
                sleep(Duration::from_millis(5));
            }
            st.modlink.attach(link, path);
            f
        }

        fn wait_for_count(st: &AppState, n: u64) {
            let t0 = Instant::now();
            while st.modlink.link.as_ref().unwrap().state().probe_count < n {
                assert!(t0.elapsed() < Duration::from_secs(5));
                sleep(Duration::from_millis(5));
            }
        }

        #[test]
        fn statuses_without_link_or_mod() {
            let st = app();
            let v = st.mod_probe("").unwrap();
            assert_eq!(v["status"], "no_link");
            let dir = tempfile::tempdir().unwrap();
            let mut st = app();
            let path = dir.path().join(LINK_FILE_NAME);
            let link = ModLink::start(ModLinkConfig::new(&path, "app-test")).unwrap();
            st.modlink.attach(link, path);
            assert_eq!(
                st.mod_probe("profile=2").unwrap()["status"],
                "mod_not_connected"
            );
        }

        #[test]
        fn query_errors() {
            let st = app();
            assert_eq!(st.mod_probe("profile=x").unwrap_err().status, 400);
            let e = st.mod_probe("profile=7").unwrap_err();
            assert_eq!(e.status, 404);
            let mut none = app();
            none.loaded = None;
            assert_eq!(none.mod_probe("profile=2").unwrap_err().code, "not_loaded");
        }

        #[test]
        fn probe_is_returned_and_compared_and_refresh_asks_the_mod() {
            let dir = tempfile::tempdir().unwrap();
            let mut st = app();
            let mut m = connect(&mut st, dir.path());
            assert_eq!(st.mod_probe("profile=2").unwrap()["status"], "no_probe_yet");

            m.send(&ModMessage::Probe {
                snapshot: matching(),
            });
            wait_for_count(&st, 1);
            let v = st.mod_probe("profile=2").unwrap();
            assert_eq!(v["status"], "ok");
            assert_eq!(v["snapshot"]["hero_type"], 4);
            assert_eq!(v["profile"], 2);
            assert_eq!(v["comparison"]["verdict"], "match");
            // Without a profile: snapshot only, with a hint.
            let v = st.mod_probe("").unwrap();
            assert_eq!(v["comparison"], Value::Null);
            assert!(v["comparison_note"].as_str().unwrap().contains("profile"));

            let v = st.mod_probe("profile=2").unwrap();
            assert_eq!(v["handle_map"], Value::Null);
            assert!(v["handle_map_note"].as_str().unwrap().contains("refresh=1"));
            assert_eq!(v["relics"], Value::Null);
            assert_eq!(st.handle_map(2).unwrap_err().code, "no_relics");

            // refresh=1: the mod is asked for both and the newer data is returned.
            let relics = nr_proto::RelicsSnapshot {
                relics: vec![nr_proto::RelicEntry {
                    handle: 0xC000_0001,
                    item_id: 0x8000_0001,
                    effects: [1, 2, 3],
                    curses: [u32::MAX; 3],
                    aux: [0; 4],
                }],
                slots_scanned: 5120,
                other_objects: 4,
                notes: vec![],
            };
            let sent = relics.clone();
            let answer = std::thread::spawn(move || {
                assert_eq!(m.recv(), AppMessage::ProbeRequest);
                assert_eq!(m.recv(), AppMessage::RelicsRequest);
                let mut changed = matching();
                changed.per_hero[0].cur_vessel_id = Some(1);
                m.send(&ModMessage::Probe { snapshot: changed });
                for c in sent.to_chunks(1) {
                    m.send(&c);
                }
                m
            });
            let v = st.mod_probe("profile=2&refresh=1").unwrap();
            let _m = answer.join().unwrap();
            assert_eq!(v["probe_count"], 2);
            assert_eq!(v["relics"]["count"], 1);
            assert_eq!(v["relics"]["other_objects"], 4);
            let hm = &v["handle_map"];
            assert_eq!(hm["game_relics"], 1);
            assert_eq!(hm["save_relics"], 0);
            assert_eq!(hm["unmatched_game_count"], 1);
            assert_eq!(hm["verdict"], "incomplete");
            // The map is available to the apply path.
            let map = st.handle_map(2).unwrap();
            assert_eq!(map.translate(0xC000_0001), None);
            assert_eq!(map.unmatched_game().len(), 1);
            assert_eq!(st.handle_map(9).unwrap_err().status, 404);
            assert_eq!(v["comparison"]["verdict"], "differences");
        }
    }
}
