//! Read-only view of the configurations a save already holds for a hero:
//! what each vessel currently carries and the saved presets. Nothing here
//! writes to the save, the game or the settings.

use nr_core::save::profile::{Preset, Profile, RELIC_SLOTS, Relic};
use serde_json::{Value, json};

use crate::api::{
    ApiError, AppState, GameData, colour_json, find_profile, hero_key, not_loaded, vessel_report,
};
use nr_core::weights::Hero;

/// JSON of the six slots of a loadout. `colours` are the slot colours of the
/// vessel (normal ones, then deep ones) when it is known; each entry has the
/// slot index, whether it is a deep slot, the slot colour and, when a relic
/// sits in it, its handle, name, colour and deep flag. A handle the save no
/// longer has a relic for is reported as `missing`.
fn slots_json(
    profile: &Profile,
    data: &GameData,
    colours: Option<&[Value]>,
    relics: &[u32; RELIC_SLOTS],
) -> Vec<Value> {
    relics
        .iter()
        .enumerate()
        .map(|(slot, &handle)| {
            let mut v = json!({
                "slot": slot,
                "deep": slot >= 3,
                "slot_colour": colours.and_then(|c| c.get(slot)).cloned(),
                "empty": handle == 0,
            });
            if handle != 0 {
                v["handle"] = json!(handle);
                match profile.relic(handle) {
                    Some(r) => relic_fields(&mut v, r, data),
                    None => v["missing"] = json!(true),
                }
            }
            v
        })
        .collect()
}

fn relic_fields(v: &mut Value, relic: &Relic, data: &GameData) {
    let id = relic.real_item_id;
    v["name"] = json!(
        data.texts
            .relic_name(id as i32)
            .map_or_else(|| format!("Relic #{id}"), str::to_owned)
    );
    v["colour"] = json!(
        data.regulation
            .relic(id as i32)
            .map(|p| colour_json(&data.texts, p.color.into()))
    );
    v["is_deep"] = json!(relic.is_deep);
}

fn preset_json(preset: &Preset, profile: &Profile, data: &GameData, vessels: &[Value]) -> Value {
    let vessel = vessels.iter().find(|v| v["vessel_id"] == preset.vessel_id);
    let colours = vessel.map(slot_colours);
    json!({
        "index": preset.index,
        "name": preset.name,
        "vessel_id": preset.vessel_id,
        "vessel_label": vessel.map(|v| v["label"].clone()),
        "slots": slots_json(profile, data, colours.as_deref(), &preset.relics),
    })
}

/// The six slot colours of a vessel entry of [`vessel_report`].
fn slot_colours(vessel: &Value) -> Vec<Value> {
    ["normal", "deep"]
        .iter()
        .flat_map(|k| {
            vessel["slot_colours"][k]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .collect()
}

impl AppState {
    /// `GET /api/loadouts`: for `hero` in `profile`, every vessel the hero can
    /// use with the relic in each of its six slots as the save has it, and the
    /// save's valid presets for the hero. Read-only.
    pub fn loadouts(&self, profile: usize, hero: Hero) -> Result<Value, ApiError> {
        let data = self.data()?;
        let loaded = self.loaded.as_ref().ok_or_else(not_loaded)?;
        let lp = find_profile(loaded, profile)?;
        let p = &lp.profile;
        let hero_json =
            json!({"id": hero.hero_type(), "key": hero_key(hero), "name": format!("{hero:?}")});
        let Some(loadout) = p.hero(hero.hero_type()) else {
            return Ok(json!({
                "profile": profile,
                "hero": hero_json,
                "hero_in_profile": false,
                "vessels": [],
                "presets": [],
            }));
        };
        let (vessels, _) = vessel_report(p, data, &self.weights, hero);
        let entries: Vec<Value> = vessels
            .iter()
            .map(|v| {
                let id = v["vessel_id"].as_u64().unwrap_or(0) as u32;
                let relics = loadout
                    .vessels()
                    .find(|e| e.vessel_id == id)
                    .map_or([0; RELIC_SLOTS], |e| e.relics);
                let colours = slot_colours(v);
                json!({
                    "vessel_id": id,
                    "label": v["label"],
                    "universal": v["universal"],
                    "ownership": v["ownership"],
                    "slot_colours": v["slot_colours"],
                    "slots": slots_json(p, data, Some(&colours), &relics),
                })
            })
            .collect();
        let presets: Vec<Value> = p
            .presets_for(hero.hero_type())
            .map(|pr| preset_json(pr, p, data, &vessels))
            .collect();
        Ok(json!({
            "profile": profile,
            "hero": hero_json,
            "hero_in_profile": true,
            "vessels": entries,
            "presets": presets,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{GameData, LoadedProfile, LoadedSave, WeightsInfo};
    use nr_core::gamedata::regulation::Regulation;
    use nr_core::gamedata::speffect::EffectValues;
    use nr_core::gamedata::texts::Texts;
    use nr_core::locate::{Located, SaveKind};
    use nr_core::save::apply::GameProbe;
    use nr_core::save::profile::{HeroLoadout, LoadoutLayout, Vessel};
    use nr_core::weights::WeightProfile;
    use std::path::PathBuf;

    fn state() -> AppState {
        let (weights, _) = WeightProfile::builtin(None).unwrap();
        let probe: Box<dyn GameProbe + Send> = Box::new(|| false);
        let mut st = AppState::new(
            Located::default(),
            Ok(GameData {
                regulation: Regulation::default(),
                texts: Texts::default(),
                values: EffectValues::build(&Regulation::default()),
            }),
            weights,
            WeightsInfo::default(),
            probe,
        );
        let relic = |handle, id| Relic {
            ga_handle: handle,
            real_item_id: id,
            is_deep: id >= 2_000_000,
            effects: [Some(1), None, None],
            curses: [None; 3],
            state_offset: 0,
        };
        let preset = |index, valid, hero_id, relics| Preset {
            index,
            valid,
            hero_id,
            counter: 0,
            name: format!("P{index}"),
            vessel_id: 1000,
            relics,
            filetime: 0,
            offset: 0,
        };
        let profile = Profile {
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
                    relics: [0xC000_0001, 0, 0, 0xC000_0002, 0, 0xDEAD],
                }],
            }],
            presets: vec![
                preset(0, true, 3, [0xC000_0002, 0, 0, 0, 0, 0]),
                preset(1, true, 4, [0; 6]),
                preset(2, false, 3, [0; 6]),
            ],
            layout: LoadoutLayout {
                chunk_offset: 0,
                payload_size: 0,
                presets_offset: 0,
                preset_count: 0,
            },
            name_offset: 0,
            ownership: Default::default(),
        };
        st.loaded = Some(LoadedSave::new(
            PathBuf::from("/x/NR0000.co2"),
            SaveKind::Co2,
            None,
            vec![LoadedProfile { index: 2, profile }],
            vec![],
        ));
        st
    }

    #[test]
    fn loadouts_need_a_loaded_save_and_a_known_profile() {
        let mut st = state();
        assert_eq!(
            st.loadouts(7, Hero::Ironeye).unwrap_err().code,
            "no_such_profile"
        );
        st.loaded = None;
        assert_eq!(
            st.loadouts(2, Hero::Ironeye).unwrap_err().code,
            "not_loaded"
        );
    }

    #[test]
    fn a_hero_without_a_loadout_has_nothing_to_list() {
        let st = state();
        let v = st.loadouts(2, Hero::Wylder).unwrap();
        assert_eq!(v["hero_in_profile"], false);
        assert_eq!(v["vessels"], json!([]));
        assert_eq!(v["presets"], json!([]));
    }

    #[test]
    fn only_the_heros_valid_presets_are_listed_with_their_relics() {
        let st = state();
        let v = st.loadouts(2, Hero::Ironeye).unwrap();
        assert_eq!(v["hero_in_profile"], true);
        let presets = v["presets"].as_array().unwrap();
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0]["name"], "P0");
        let slots = presets[0]["slots"].as_array().unwrap();
        assert_eq!(slots.len(), 6);
        assert_eq!(slots[0]["handle"], 0xC000_0002u32);
        assert_eq!(slots[0]["is_deep"], true);
        assert_eq!(slots[0]["name"], "Relic #2000100");
        assert_eq!(slots[1]["empty"], true);
    }

    #[test]
    fn loadouts_never_change_the_loaded_save() {
        let st = state();
        let before = format!("{:?}", st.loaded.as_ref().unwrap().profiles[0].profile);
        st.loadouts(2, Hero::Ironeye).unwrap();
        assert_eq!(
            format!("{:?}", st.loaded.as_ref().unwrap().profiles[0].profile),
            before
        );
    }

    #[test]
    fn slots_flag_empty_known_and_missing_relics() {
        let st = state();
        let data = st.data().unwrap();
        let p = &st.loaded.as_ref().unwrap().profiles[0].profile;
        let relics = [0xC000_0001, 0, 0, 0xC000_0002, 0, 0xDEAD];
        let slots = slots_json(p, data, None, &relics);
        assert_eq!(slots[0]["name"], "Relic #100");
        assert_eq!(slots[0]["deep"], false);
        assert_eq!(slots[1]["empty"], true);
        assert!(slots[1].get("handle").is_none());
        assert_eq!(slots[3]["deep"], true);
        assert_eq!(slots[3]["is_deep"], true);
        assert_eq!(slots[5]["missing"], true);
        assert_eq!(slots[5]["handle"], 0xDEADu32);
    }
}
