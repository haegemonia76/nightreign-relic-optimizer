//! Developer tool: how much a Nightlord target changes the top-1 build.
//! Read-only. `NR_GAME_DIR=... cargo run --release -p nr-core --example target_effect -- COPY.co2 [mix] [names]`
//! `mix` is e.g. `damage:100` (default), `damage:50,survivability:30,support:20` or the
//! app's default `damage:40,survivability:20,support:20,exploration:20`.
//! `TE_FIT=1` prints instead, per target, the relics of the ten top-1 builds that carry a
//! weak / resisted damage type or a low / medium / resisted status, without and with the
//! target, and the price under the untargeted weights (add `names` for the effect names).
//! `TE_EXP`, `TE_CAP`, `TE_FLOOR`, `TE_LOW`, `TE_GAIN` (mix_gain), `TE_AVOID` (avoid_from),
//! `TE_AVOIDF` (avoid_factor), `TE_IMMUNE` or `TE_FILE` try other parameters.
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
    for (var, key) in [
        ("TE_GAIN", "mix_gain"),
        ("TE_AVOID", "avoid_from"),
        ("TE_AVOIDF", "avoid_factor"),
        ("TE_IMMUNE", "immune"),
    ] {
        if let Ok(v) = std::env::var(var) {
            let at = text.find(&format!("\n{key} = ")).expect(key) + 1;
            let end = at + text[at..].find('\n').unwrap();
            text.replace_range(at..end, &format!("{key} = {v}"));
        }
    }
    if let Ok(f) = std::env::var("TE_FILE") {
        text = std::fs::read_to_string(f).unwrap();
    }
    let loaded = TargetSet::load(&text).unwrap();
    let set = &loaded;
    let top = |w: &WeightProfile, hero: Hero| -> Build {
        let mixed = w.mixed(hero, &mix);
        // The target steers the normal relics only; the deep ones keep the base weights.
        let deep = base.mixed(hero, &mix);
        Optimiser::new(&profile, &reg, &mixed)
            .with_deep_weights(&deep)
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
    if std::env::var_os("TE_FIT").is_some() {
        fit_report(
            set,
            &base,
            &mix,
            &none,
            &top,
            |h, b| {
                let mixed = base.mixed(h, &mix);
                Optimiser::new(&profile, &reg, &mixed)
                    .with_owned_vessels(owned.clone())
                    .with_values(values.as_fn())
                    .with_rates(values.rate_fn())
                    .with_stacking(&stacking)
                    .score_builds(h, CARRIER, std::slice::from_ref(b))[0]
                    .unwrap_or(f64::NAN)
            },
            names.then_some(&name as &dyn Fn(u32) -> String),
        );
        return;
    }
    println!("mix {:?}", mix.active());
    println!(
        "{:<20} {:>9} {:>8} {:>7}  distinct relics moved; then damage modifiers",
        "target", "heroes>=2", "avg-diff", "gain%"
    );
    for t in &set.targets {
        let w = set.scale(&base, t, mix.share(nr_core::weights::Objective::Damage));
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
            let deep = base.mixed(*h, &mix);
            let s_none_under_t = Optimiser::new(&profile, &reg, &mixed)
                .with_deep_weights(&deep)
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

/// Per target: how many relics of the ten top-1 builds carry a weak / resisted
/// damage type or a low / medium / high-or-immune status effect (a relic is
/// counted once per class), without and with the target, at the given mix, and
/// the price of the target build under the untargeted weights.
/// `TE_FIT=1 [names]`.
fn fit_report(
    set: &TargetSet,
    base: &WeightProfile,
    mix: &Mix,
    none: &[(Hero, Build)],
    top: &dyn Fn(&WeightProfile, Hero) -> Build,
    untargeted_score: impl Fn(Hero, &Build) -> f64,
    name: Option<&dyn Fn(u32) -> String>,
) {
    use nr_core::target::{FitKind, StatusLevel};
    #[derive(Default, Clone, Copy)]
    struct Count {
        weak: usize,
        resisted: usize,
        s_low: usize,
        s_med: usize,
        s_bad: usize,
        neutral: usize,
        builds_bad: usize,
    }
    println!("mix {:?}", mix.active());
    println!(
        "{:<20} {:<7} {:>5} {:>8} {:>5} {:>5} {:>6} {:>7} {:>9} {:>8}",
        "target", "", "weak", "resisted", "sLow", "sMed", "sBad", "neutral", "bld>=1bad", "score%"
    );
    let mut sum_price = 0.0;
    for t in &set.targets {
        let fits = set.fits(base, t);
        let w = set.scale(base, t, mix.share(nr_core::weights::Objective::Damage));
        let classify = |hero_builds: &[(Hero, &Build)], deep: bool| -> Count {
            let mut c = Count::default();
            for (_, b) in hero_builds {
                let mut bad = false;
                for r in b
                    .slots
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| (*i >= 3) == deep)
                    .filter_map(|(_, r)| r.as_ref())
                {
                    let mut flags = [false; 5];
                    for e in r.effects.iter().filter(|e| !e.curse) {
                        if let Some(f) = fits.get(&e.effect_id) {
                            match f.kind {
                                FitKind::Weak => flags[0] = true,
                                FitKind::Resisted => flags[1] = true,
                                FitKind::StatusLow => flags[2] = true,
                                FitKind::StatusResisted => flags[4] = true,
                                FitKind::Neutral => {}
                            }
                        } else if let Some((st, _)) = set
                            .status_effects
                            .iter()
                            .find(|(_, ids)| ids.contains(&e.effect_id))
                            && set.level(t.status[st]) == StatusLevel::Medium
                        {
                            flags[3] = true;
                        }
                    }
                    c.weak += flags[0] as usize;
                    c.resisted += flags[1] as usize;
                    c.s_low += flags[2] as usize;
                    c.s_med += flags[3] as usize;
                    c.s_bad += flags[4] as usize;
                    c.neutral += (!flags.iter().any(|f| *f)) as usize;
                    bad |= flags[1] || flags[4];
                }
                c.builds_bad += bad as usize;
            }
            c
        };
        let nb: Vec<(Hero, &Build)> = none.iter().map(|(h, b)| (*h, b)).collect();
        let tbs: Vec<(Hero, Build)> = Hero::ALL.iter().map(|&h| (h, top(&w, h))).collect();
        let tb: Vec<(Hero, &Build)> = tbs.iter().map(|(h, b)| (*h, b)).collect();
        let price: f64 = none
            .iter()
            .zip(&tbs)
            .map(|((h, n), (_, t))| (untargeted_score(*h, t) / n.score - 1.0) * 100.0)
            .sum::<f64>()
            / none.len() as f64;
        sum_price += price;
        let deep_same = none
            .iter()
            .zip(&tbs)
            .filter(|((_, n), (_, t))| n.slots[3..] == t.slots[3..])
            .count();
        println!(
            "{:<20} deep slots identical to the untargeted build: {deep_same}/10",
            t.id
        );
        for (label, c) in [
            ("none", classify(&nb, false)),
            ("target", classify(&tb, false)),
            ("none-D", classify(&nb, true)),
            ("targ-D", classify(&tb, true)),
        ] {
            println!(
                "{:<20} {:<7} {:>5} {:>8} {:>5} {:>5} {:>6} {:>7} {:>9} {:>8}",
                t.id,
                label,
                c.weak,
                c.resisted,
                c.s_low,
                c.s_med,
                c.s_bad,
                c.neutral,
                c.builds_bad,
                if label == "target" {
                    format!("{price:+.1}")
                } else {
                    String::new()
                }
            );
        }
        if let (Some(name), Some(_)) = (name, std::env::var_os("TE_DEEPDIFF")) {
            for ((h, n), (_, t)) in none.iter().zip(&tbs) {
                for (label, b) in [("none", n), ("targ", t)] {
                    let deep: Vec<String> = b.slots[3..]
                        .iter()
                        .flatten()
                        .map(|r| {
                            let es: Vec<String> = r
                                .effects
                                .iter()
                                .map(|e| format!("{}:{:.2}", name(e.effect_id), e.counted))
                                .collect();
                            format!("[{}]", es.join(" | "))
                        })
                        .collect();
                    if n.slots[3..] != t.slots[3..] {
                        println!("  {h:?} deep {label}: {}", deep.join(" "));
                    }
                }
            }
        }
        if let Some(name) = name {
            for (h, b) in &tb {
                let list: Vec<String> = b
                    .slots
                    .iter()
                    .flatten()
                    .map(|r| {
                        let es: Vec<String> = r
                            .effects
                            .iter()
                            .map(|e| {
                                let tag = fits.get(&e.effect_id).map_or("", |f| match f.kind {
                                    FitKind::Weak => "+W",
                                    FitKind::Resisted => "-R",
                                    FitKind::StatusLow => "+S",
                                    FitKind::StatusResisted => "-S",
                                    FitKind::Neutral => "",
                                });
                                format!("{}{tag}", name(e.effect_id))
                            })
                            .collect();
                        format!("[{}]", es.join(" | "))
                    })
                    .collect();
                println!("    {h:?}: {}", list.join("\n        "));
            }
        }
    }
    println!(
        "mean score change under untargeted weights: {:+.2} %",
        sum_price / set.targets.len() as f64
    );
}
