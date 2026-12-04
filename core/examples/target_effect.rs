//! Developer tool: how much a Nightlord target changes the top-1 build.
//! Read-only. `NR_GAME_DIR=... cargo run --release -p nr-core --example target_effect -- COPY.co2 [mix] [names]`
//! `mix` is e.g. `damage:100` (default) or `damage:50,survivability:30,support:20`.
//! Prints ids, counts and (with `names`) effect names from the local game files; commit no output.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;

use nr_core::gamedata::regulation::Regulation;
use nr_core::gamedata::speffect::EffectValues;
use nr_core::gamedata::texts::Texts;
use nr_core::mix::{CARRIER, Mix};
use nr_core::optimise::{Build, Optimiser};
use nr_core::save::container::Container;
use nr_core::save::profile::{Ownership, Profile, VesselUnlock};
use nr_core::stacking::StackTable;
use nr_core::target::TargetSet;
use nr_core::weights::{Hero, WeightProfile};

const FAMILIES: [&str; 5] = [
    "physical_attack",
    "magic_attack",
    "fire_attack",
    "lightning_attack",
    "holy_attack",
];

fn main() {
    let dir = PathBuf::from(std::env::var_os("NR_GAME_DIR").expect("NR_GAME_DIR"));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let save = &args[0];
    let mix = Mix::parse(args.get(1).map_or("damage:100", String::as_str)).unwrap();
    let names = args.iter().any(|a| a == "names");
    let reg = Regulation::open(dir.join("regulation.bin")).unwrap();
    let texts = Texts::load(&dir).unwrap();
    let values = EffectValues::build(&reg);
    let stacking = StackTable::builtin().clone();
    let (base, _) = WeightProfile::builtin(None).unwrap();
    let container = Container::from_bytes(std::fs::read(save).unwrap()).unwrap();
    let profile = (0..10)
        .filter_map(|i| container.entry(i).and_then(|e| Profile::parse(e).ok()))
        .next()
        .expect("a populated profile");
    let unlocks: Vec<VesselUnlock> = reg
        .vessels()
        .map(|v| VesselUnlock {
            vessel_id: v.id as u32,
            unlock_flag: v.unlock_flag as u32,
            goods_id: v.goods_id as u32,
        })
        .collect();
    let owned: HashSet<u32> = profile
        .vessel_ownership(&unlocks)
        .into_iter()
        .filter(|&(_, s)| s == Ownership::Owned)
        .map(|(id, _)| id)
        .collect();
    // TE_EXP / TE_FLOOR / TE_CAP / TE_STATUS "immune,high,medium,low" try other parameters.
    let mut text = nr_core::target::BASE_TOML.to_owned();
    if let Ok(v) = std::env::var("TE_EXP") {
        text = text.replace("exponent = 4.0", &format!("exponent = {v}"));
    }
    if let Ok(v) = std::env::var("TE_FLOOR") {
        text = text.replace("floor = 0.2", &format!("floor = {v}"));
    }
    if let Ok(v) = std::env::var("TE_CAP") {
        text = text.replace("cap = 3.5", &format!("cap = {v}"));
    }
    if let Ok(v) = std::env::var("TE_LOW") {
        text = text.replace("low = 2.5", &format!("low = {v}"));
    }
    if let Ok(f) = std::env::var("TE_FILE") {
        text = std::fs::read_to_string(f).unwrap();
    }
    let loaded = TargetSet::load(&text).unwrap();
    let set = &loaded;
    let top = |w: &WeightProfile, hero: Hero| -> Build {
        let mixed = w.mixed(hero, &mix);
        Optimiser::new(&profile, &reg, &mixed)
            .with_owned_vessels(owned.clone())
            .with_values(values.as_fn())
            .with_rates(values.rate_fn())
            .with_stacking(&stacking)
            .with_limit(1)
            .optimise_checked(hero, CARRIER, None)
            .unwrap()
            .remove(0)
    };
    // Counted score of the effects of a build per damage family.
    let family = |b: &Build| -> [f64; 5] {
        let mut out = [0.0; 5];
        for r in b.slots.iter().flatten() {
            for e in r.effects.iter().filter(|e| !e.curse) {
                if let Some(c) = base.category_of(e.effect_id)
                    && let Some(i) = FAMILIES.iter().position(|f| *f == c)
                {
                    out[i] += e.counted;
                }
            }
        }
        out
    };
    let relic_fam = |b: &Build| -> [usize; 5] {
        let mut out = [0; 5];
        for r in b.slots.iter().flatten() {
            let mut seen = [false; 5];
            for e in &r.effects {
                if let Some(c) = base.category_of(e.effect_id)
                    && let Some(i) = FAMILIES.iter().position(|f| *f == c)
                {
                    seen[i] = true;
                }
            }
            for i in 0..5 {
                out[i] += seen[i] as usize;
            }
        }
        out
    };
    let name = |id: u32| {
        let t = reg.effect(id as i32).map(|e| e.attach_text_id).unwrap_or(0);
        texts.effect_name(t).unwrap_or("?").to_owned()
    };
    let none: Vec<(Hero, Build)> = Hero::ALL.iter().map(|&h| (h, top(&base, h))).collect();
    println!("mix {:?}", mix.active());
    println!(
        "{:<20} {:>9} {:>8} {:>7}  distinct relics moved; then damage modifiers",
        "target", "heroes>=2", "avg-diff", "gain%"
    );
    for t in &set.targets {
        let w = set.scale(&base, t);
        let mut diffs = Vec::new();
        let mut moved: BTreeSet<u32> = BTreeSet::new();
        let mut gains = Vec::new();
        let mut per_hero = Vec::new();
        let mut aggw = ([0.0; 5], [0.0; 5]);
        for (h, nb) in &none {
            let tb = top(&w, *h);
            let a: BTreeSet<u32> = nb.handles().into_iter().flatten().collect();
            let b: BTreeSet<u32> = tb.handles().into_iter().flatten().collect();
            let d = a.difference(&b).count();
            diffs.push(d);
            moved.extend(a.symmetric_difference(&b));
            // Untargeted build scored under the target weights.
            let mixed = w.mixed(*h, &mix);
            let s_none_under_t = Optimiser::new(&profile, &reg, &mixed)
                .with_owned_vessels(owned.clone())
                .with_values(values.as_fn())
                .with_rates(values.rate_fn())
                .with_stacking(&stacking)
                .score_builds(*h, CARRIER, std::slice::from_ref(nb))[0]
                .unwrap_or(f64::NAN);
            gains.push((tb.score / s_none_under_t - 1.0) * 100.0);
            let fa = family(nb);
            let fb = family(&tb);
            for i in 0..5 {
                aggw.0[i] += fa[i];
                aggw.1[i] += fb[i];
            }
            per_hero.push((*h, d, relic_fam(nb), relic_fam(&tb), nb.clone(), tb));
        }
        let ge2 = diffs.iter().filter(|d| **d >= 2).count();
        let avg = diffs.iter().sum::<usize>() as f64 / diffs.len() as f64;
        let g = gains.iter().sum::<f64>() / gains.len() as f64;
        println!(
            "{:<20} {:>6}/{} {:>8.2} {:>7.1}  {:>3} moved   mod: {}",
            t.id,
            ge2,
            diffs.len(),
            avg,
            g,
            moved.len(),
            t.damage
                .iter()
                .map(|(k, v)| format!("{}{:+}", &k.key()[..3], v))
                .collect::<Vec<_>>()
                .join(" ")
        );
        println!(
            "    per hero diff {:?}\n    family counted score none {:?} -> target {:?}",
            diffs.iter().collect::<Vec<_>>(),
            aggw.0.map(|v| (v * 100.0).round() / 100.0),
            aggw.1.map(|v| (v * 100.0).round() / 100.0)
        );
        for (h, d, fa, fb, nb, tb) in &per_hero {
            println!(
                "    {h:?}: {d} differ, relic families {fa:?} -> {fb:?}, score {:.2} -> {:.2}",
                nb.score, tb.score
            );
            if names && *d > 0 {
                let mut m: BTreeMap<u32, u32> = BTreeMap::new();
                for b in [nb, tb] {
                    for r in b.slots.iter().flatten() {
                        *m.entry(r.ga_handle).or_default() += 1;
                    }
                }
                for (label, b) in [("none", nb), ("targ", tb)] {
                    let list: Vec<String> = b
                        .slots
                        .iter()
                        .flatten()
                        .map(|r| {
                            let mark = if m[&r.ga_handle] == 1 { "*" } else { " " };
                            let es: Vec<String> = r
                                .effects
                                .iter()
                                .map(|e| format!("{}:{:.2}", name(e.effect_id), e.counted))
                                .collect();
                            format!("{mark}[{}]", es.join(" | "))
                        })
                        .collect();
                    println!("      {label}: {}", list.join("\n            "));
                }
            }
        }
    }
}
