//! Developer tool: evidence for ADR 0009 (relics carrying an effect that is
//! restricted to another hero). Read-only.
//!
//! ```text
//! NR_GAME_DIR=".../Game" cargo run -p nr-core --example off_hero_report -- NR0000.sl2 [NR0000.co2 ...]
//! ```
//!
//! Prints counts, ids and handles only (no game text). Per save file and
//! populated profile:
//!
//! * how many relics are equipped (vessels and presets, per hero) and how many
//!   of those carry an effect or curse that `AttachEffectParam.allow<Hero>`
//!   does not allow for the hero they are equipped on;
//! * whether those relics are in the inventory (handle exists), and whether
//!   the same relic is also equipped by a hero that does allow the effect;
//! * how many owned relics carry such effects, per hero (strict candidate pool
//!   against the pool when off-hero effects are allowed as inert);
//! * the best build score per hero and objective with the strict rule, and with
//!   `Optimiser::with_allow_inert_effects(true)`.
//!
//! The `.co2` is the live Seamless Co-op file: copy it away before use, this
//! tool only reads the path it is given.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use nr_core::gamedata::regulation::Regulation;
use nr_core::optimise::{OBJECTIVES, Optimiser};
use nr_core::save::container::Container;
use nr_core::save::profile::{Profile, ProfileError, Relic};
use nr_core::weights::{Hero, WeightProfile};

/// Heroes whose flag allows the effect, as 1-based hero types.
fn allowed(reg: &Regulation, id: u32) -> Vec<u8> {
    reg.effect(id as i32).map_or_else(Vec::new, |e| {
        (1..=10u8).filter(|h| e.allows_hero(*h)).collect()
    })
}

/// Effects and curses of `relic` that `hero` is not allowed to use.
fn off_hero_effects(reg: &Regulation, relic: &Relic, hero: u8) -> Vec<u32> {
    relic
        .effects
        .iter()
        .chain(&relic.curses)
        .flatten()
        .copied()
        .filter(|id| reg.effect(*id as i32).is_some_and(|e| !e.allows_hero(hero)))
        .collect()
}

fn main() {
    let dir = PathBuf::from(std::env::var_os("NR_GAME_DIR").expect("set NR_GAME_DIR"));
    let reg = Regulation::open(dir.join("regulation.bin")).expect("regulation.bin");
    let (weights, _) = WeightProfile::builtin(None).expect("weights");
    let saves: Vec<String> = std::env::args().skip(1).collect();
    assert!(!saves.is_empty(), "pass one or more save files");

    // ---- Game data -------------------------------------------------------
    // How many effects fall in each "allowed heroes" population.
    let mut by_count: BTreeMap<usize, usize> = BTreeMap::new();
    let mut rollable: BTreeSet<i32> = BTreeSet::new();
    for r in reg.effect_table_rows() {
        rollable.insert(r.attach_effect_id);
    }
    let mut rollable_by_count: BTreeMap<usize, usize> = BTreeMap::new();
    for e in reg.effects() {
        let n = e.allow_heroes.iter().filter(|a| **a).count();
        *by_count.entry(n).or_default() += 1;
        if rollable.contains(&e.id) {
            *rollable_by_count.entry(n).or_default() += 1;
        }
    }
    println!(
        "AttachEffectParam rows by number of allowed heroes (all / rollable): {:?} / {:?}",
        by_count, rollable_by_count
    );
    // Relic types whose three effect tables can roll an effect that is not
    // allowed for every hero: the roll does not know the hero.
    let mut table_effects: HashMap<i32, Vec<i32>> = HashMap::new();
    for r in reg.effect_table_rows() {
        table_effects
            .entry(r.id)
            .or_default()
            .push(r.attach_effect_id);
    }
    let (mut types, mut types_with_restricted) = (0, 0);
    for rp in reg.relics() {
        types += 1;
        let restricted = rp.effect_tables.iter().chain(&rp.curse_tables).any(|t| {
            table_effects.get(t).is_some_and(|v| {
                v.iter().any(|id| {
                    reg.effect(*id)
                        .is_some_and(|e| e.allow_heroes.iter().any(|a| !a))
                })
            })
        });
        types_with_restricted += usize::from(restricted);
    }
    println!(
        "relic types: {types}; with a table that can roll a hero-restricted effect: {types_with_restricted}"
    );

    // ---- Saves -----------------------------------------------------------
    for path in &saves {
        let bytes = std::fs::read(path).expect("save");
        let container = Container::from_bytes(bytes).expect("container");
        for (index, entry) in container.entries().enumerate().take(10) {
            let profile = match Profile::parse(entry) {
                Ok(p) => p,
                Err(ProfileError::Empty) => continue,
                Err(e) => {
                    println!("== {path} entry {index}: unreadable ({e})");
                    continue;
                }
            };
            report(path, index, &profile, &reg, &weights);
        }
    }
}

fn report(path: &str, index: usize, profile: &Profile, reg: &Regulation, weights: &WeightProfile) {
    println!(
        "\n== {path} profile {index}: {} relics",
        profile.relics.len()
    );

    // Every (source, hero, vessel, handle) the save equips.
    struct Equip {
        hero: u8,
        source: String,
        handle: u32,
        counter: Option<u8>,
    }
    let mut equips: Vec<Equip> = Vec::new();
    for h in &profile.heroes {
        for v in h.vessels() {
            let current = v.vessel_id == h.cur_vessel_id;
            for &handle in v.relics.iter().filter(|x| **x != 0) {
                equips.push(Equip {
                    hero: h.hero_type,
                    source: format!(
                        "vessel {}{}",
                        v.vessel_id,
                        if current { " (current)" } else { "" }
                    ),
                    handle,
                    counter: None,
                });
            }
        }
    }
    for p in profile.presets.iter().filter(|p| p.valid) {
        for &handle in p.relics.iter().filter(|x| **x != 0) {
            equips.push(Equip {
                hero: p.hero_id,
                source: format!("preset {} (vessel {})", p.index, p.vessel_id),
                handle,
                counter: Some(p.counter),
            });
        }
    }
    let missing = equips
        .iter()
        .filter(|e| profile.relic(e.handle).is_none())
        .count();
    let unique_handles: BTreeSet<u32> = equips.iter().map(|e| e.handle).collect();
    let unique_pairs: BTreeSet<(u8, u32)> = equips.iter().map(|e| (e.hero, e.handle)).collect();
    println!(
        "equipped slots: {} (vessels {}, presets {}); unique relics {}; unique (hero, relic) pairs {}; handles missing from inventory: {missing}",
        equips.len(),
        equips.iter().filter(|e| e.counter.is_none()).count(),
        equips.iter().filter(|e| e.counter.is_some()).count(),
        unique_handles.len(),
        unique_pairs.len()
    );
    let (mut off_slots, mut off_vessel_slots, mut off_current) = (0, 0, 0);
    let mut off_pairs: BTreeMap<(u8, u32), BTreeSet<String>> = BTreeMap::new();
    for e in &equips {
        let Some(r) = profile.relic(e.handle) else {
            continue;
        };
        if off_hero_effects(reg, r, e.hero).is_empty() {
            continue;
        }
        off_slots += 1;
        if e.counter.is_none() {
            off_vessel_slots += 1;
        }
        if e.source.ends_with("(current)") {
            off_current += 1;
        }
        off_pairs
            .entry((e.hero, e.handle))
            .or_default()
            .insert(e.source.clone());
    }
    println!(
        "equipped slots carrying an off-hero effect: {off_slots} (in vessels {off_vessel_slots}, in the hero's current vessel {off_current}); unique (hero, relic) pairs {}",
        off_pairs.len()
    );
    for ((hero, handle), sources) in &off_pairs {
        let r = profile.relic(*handle).unwrap();
        let off = off_hero_effects(reg, r, *hero);
        let detail: Vec<String> = off
            .iter()
            .map(|id| format!("{id} allowed for heroes {:?}", allowed(reg, *id)))
            .collect();
        // Does a hero that allows every off-hero effect also equip it?
        let owners: BTreeSet<u8> = equips
            .iter()
            .filter(|e| e.handle == *handle)
            .map(|e| e.hero)
            .collect();
        let ok_owner: Vec<u8> = owners
            .iter()
            .copied()
            .filter(|h| off_hero_effects(reg, r, *h).is_empty())
            .collect();
        println!(
            "  hero {hero} relic {handle:#x} type {}: {}; equipped by heroes {:?}, by a hero allowing everything: {:?}; in {:?}",
            r.real_item_id,
            detail.join(", "),
            owners,
            ok_owner,
            sources
        );
    }
    // Relics equipped by exactly one hero, how many are off-hero.
    let mut by_handle: HashMap<u32, BTreeSet<u8>> = HashMap::new();
    for e in &equips {
        by_handle.entry(e.handle).or_default().insert(e.hero);
    }
    let off_unique = unique_handles
        .iter()
        .filter(|h| {
            profile.relic(**h).is_some_and(|r| {
                by_handle[h]
                    .iter()
                    .any(|hero| !off_hero_effects(reg, r, *hero).is_empty())
            })
        })
        .count();
    println!(
        "unique equipped relics that are off-hero for at least one equipping hero: {off_unique}"
    );

    // Owned relics: per hero, how many have an off-hero effect.
    println!(
        "owned relics with at least one effect/curse not allowed, per hero (of {}):",
        profile.relics.len()
    );
    let mut line = Vec::new();
    for hero in 1..=10u8 {
        let n = profile
            .relics
            .iter()
            .filter(|r| !off_hero_effects(reg, r, hero).is_empty())
            .count();
        line.push(format!("{hero}:{n}"));
    }
    println!("  {}", line.join(" "));
    // Selection bias: share of off-hero relics in the pool against the share
    // among the relics the player equipped on that hero.
    let (mut pool_off, mut pool_all, mut eq_off, mut eq_all) = (0usize, 0usize, 0usize, 0usize);
    for hero in 1..=10u8 {
        pool_all += profile.relics.len();
        pool_off += profile
            .relics
            .iter()
            .filter(|r| !off_hero_effects(reg, r, hero).is_empty())
            .count();
    }
    for (hero, handle) in &unique_pairs {
        if let Some(r) = profile.relic(*handle) {
            eq_all += 1;
            eq_off += usize::from(!off_hero_effects(reg, r, *hero).is_empty());
        }
    }
    println!(
        "off-hero share: owned relic x hero {pool_off}/{pool_all} = {:.1}%, equipped (hero, relic) pairs {eq_off}/{eq_all} = {:.1}%",
        100.0 * pool_off as f64 / pool_all as f64,
        100.0 * eq_off as f64 / eq_all.max(1) as f64
    );
    let curse_off = profile
        .relics
        .iter()
        .flat_map(|r| &r.curses)
        .flatten()
        .filter(|id| {
            reg.effect(**id as i32)
                .is_some_and(|e| e.allow_heroes.iter().any(|a| !a))
        })
        .count();
    println!("owned curses restricted to some heroes: {curse_off}");
    // Those with a restricted effect of another single hero (hero-specific).
    let hero_specific = |id: u32| {
        reg.effect(id as i32)
            .is_some_and(|e| e.allow_heroes.iter().filter(|a| **a).count() == 1)
    };
    let carrying = profile
        .relics
        .iter()
        .filter(|r| {
            r.effects
                .iter()
                .chain(&r.curses)
                .flatten()
                .any(|i| hero_specific(*i))
        })
        .count();
    println!("owned relics with a single-hero effect or curse: {carrying}");

    // Optimiser: strict against allow-inert.
    let strict = Optimiser::new(profile, reg, weights);
    let relaxed = Optimiser::new(profile, reg, weights).with_allow_inert_effects(true);
    for hero in Hero::ALL {
        let c_strict = strict.candidates(hero, OBJECTIVES[0]).len();
        let c_relaxed = relaxed.candidates(hero, OBJECTIVES[0]).len();
        let mut cells = Vec::new();
        for objective in OBJECTIVES {
            let a = strict.optimise(hero, objective);
            let b = relaxed.optimise(hero, objective);
            let (sa, sb) = (
                a.first().map_or(0.0, |x| x.score),
                b.first().map_or(0.0, |x| x.score),
            );
            let inert_used = b
                .first()
                .map(|x| {
                    x.slots
                        .iter()
                        .flatten()
                        .filter(|p| p.effects.iter().any(|e| e.inert))
                        .count()
                })
                .unwrap_or(0);
            cells.push(format!(
                "{objective:?} {sa:.2} -> {sb:.2} (inert relics in best: {inert_used})"
            ));
        }
        println!(
            "  {hero:?}: candidates {c_strict} -> {c_relaxed}; {}",
            cells.join("; ")
        );
    }
}
