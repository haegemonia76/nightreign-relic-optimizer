//! Developer tool: seeds `core/data/weights/base.toml` from the player's own game data.
//!
//! ```text
//! NR_GAME_DIR=".../Game" cargo run -p nr-core --example seed_weights > vocab.tsv
//! ```
//!
//! * stdout: an inspectable TSV of every effect id that can appear on a relic
//!   (id, name, tier, category, allowed heroes, debuff flag, final weights).
//!   Names are read from the player's install and only ever printed here, never
//!   written to the generated profile.
//! * stderr: summary (category sizes, the `other` bucket and its members).
//! * file: `core/data/weights/base.toml` (override with `NR_OUT=<path>`).
//!
//! The classification rules, hero archetypes and weights below are first
//! guesses; tune them here and regenerate.

use nr_core::gamedata::regulation::Regulation;
use nr_core::gamedata::texts::Texts;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;

// ---------------------------------------------------------------------------
// Heroes and objectives
// ---------------------------------------------------------------------------

const HEROES: [&str; 10] = [
    "wylder",
    "guardian",
    "ironeye",
    "duchess",
    "raider",
    "revenant",
    "recluse",
    "executor",
    "scholar",
    "undertaker",
];
const OBJECTIVES: [&str; 4] = ["damage", "survivability", "support", "exploration"];
/// Index of the exploration objective. Its category weights live in
/// [`EXPLORE`] (the three-column [`SPECS`] only describe the fighting objectives).
const EXPLORATION: usize = 3;

/// Hero traits (0..1) that modulate category weights.
#[derive(Clone, Copy)]
enum T {
    Melee,
    Ranged,
    Sorcery,
    Incant,
    Guard,
    Status,
    Crit,
    Ally,
    Fp,
    Heavy,
    Tool,
    ElMagic,
    ElFire,
    ElLightning,
    ElHoly,
    StVigor,
    StMind,
    StEndurance,
    StStrength,
    StDexterity,
    StIntelligence,
    StFaith,
    StArcane,
    /// max(sorcery, incantation)
    Caster,
    /// max of the four element preferences
    ElMax,
}
const N_STORED: usize = 23;

#[rustfmt::skip]
const TRAITS: [[f64; N_STORED]; 10] = [
    // melee ranged sorc incant guard status crit ally fp heavy tool | mg fi li ho | vig mind end str dex int fai arc
    [0.9, 0.0, 0.0, 0.0, 0.2, 0.3, 0.3, 0.2, 0.3, 0.4, 0.2,  0.2, 0.4, 0.2, 0.1,  0.6, 0.1, 0.4, 0.5, 0.7, 0.0, 0.0, 0.0], // wylder
    [0.6, 0.0, 0.0, 0.2, 1.0, 0.1, 0.2, 0.8, 0.3, 0.4, 0.1,  0.1, 0.1, 0.4, 0.4,  0.7, 0.2, 0.5, 0.6, 0.4, 0.0, 0.3, 0.0], // guardian
    [0.2, 1.0, 0.0, 0.0, 0.0, 0.4, 0.8, 0.1, 0.3, 0.0, 0.5,  0.2, 0.2, 0.2, 0.2,  0.5, 0.2, 0.3, 0.2, 0.8, 0.0, 0.0, 0.6], // ironeye
    [0.7, 0.1, 0.2, 0.0, 0.1, 0.5, 0.6, 0.2, 0.4, 0.0, 0.4,  0.4, 0.1, 0.2, 0.1,  0.5, 0.3, 0.4, 0.3, 0.8, 0.2, 0.2, 0.4], // duchess
    [1.0, 0.0, 0.0, 0.0, 0.4, 0.1, 0.3, 0.1, 0.1, 1.0, 0.1,  0.1, 0.4, 0.4, 0.1,  0.8, 0.0, 0.6, 1.0, 0.2, 0.0, 0.0, 0.0], // raider
    [0.2, 0.0, 0.5, 0.6, 0.1, 0.1, 0.1, 0.6, 1.0, 0.0, 0.2,  0.5, 0.3, 0.2, 0.5,  0.5, 0.8, 0.4, 0.3, 0.0, 0.3, 0.8, 0.3], // revenant
    [0.1, 0.0, 1.0, 0.6, 0.0, 0.1, 0.1, 0.1, 1.0, 0.0, 0.3,  1.0, 0.5, 0.5, 0.5,  0.3, 0.8, 0.2, 0.0, 0.2, 0.9, 0.8, 0.0], // recluse
    [0.8, 0.0, 0.0, 0.1, 0.3, 0.8, 1.0, 0.1, 0.2, 0.1, 0.1,  0.1, 0.2, 0.2, 0.1,  0.5, 0.1, 0.4, 0.3, 0.9, 0.0, 0.0, 0.6], // executor
    [0.3, 0.1, 0.2, 0.3, 0.1, 0.2, 0.1, 1.0, 0.5, 0.0, 1.0,  0.3, 0.3, 0.2, 0.5,  0.5, 0.5, 0.4, 0.1, 0.3, 0.3, 0.5, 0.5], // scholar
    [0.7, 0.0, 0.0, 0.7, 0.3, 0.2, 0.2, 0.3, 0.6, 0.4, 0.1,  0.1, 0.3, 0.2, 0.6,  0.6, 0.4, 0.4, 0.6, 0.2, 0.0, 0.7, 0.2], // undertaker
];

fn tr(hero: usize, t: T) -> f64 {
    let row = &TRAITS[hero];
    match t {
        T::Caster => row[T::Sorcery as usize].max(row[T::Incant as usize]),
        T::ElMax => (T::ElMagic as usize..=T::ElHoly as usize)
            .map(|i| row[i])
            .fold(0.0, f64::max),
        other => row[other as usize],
    }
}

/// Weapon classes each hero favours (0..1). First guess from the starting
/// weapons and signature skills; unsure entries are kept moderate.
const PREFS: [&[(&str, f64)]; 10] = [
    &[
        ("greatsword", 1.0),
        ("straight sword", 0.7),
        ("colossal sword", 0.6),
        ("curved greatsword", 0.5),
        ("spear", 0.3),
    ],
    &[
        ("halberd", 1.0),
        ("spear", 0.6),
        ("great spear", 0.6),
        ("small shield", 0.7),
        ("medium shield", 0.8),
        ("greatshield", 0.9),
        ("greatsword", 0.3),
    ],
    &[
        ("bow", 1.0),
        ("greatbow", 0.6),
        ("crossbow", 0.4),
        ("dagger", 0.3),
        ("katana", 0.2),
    ],
    &[
        ("dagger", 1.0),
        ("curved sword", 0.6),
        ("claw", 0.4),
        ("thrusting sword", 0.4),
        ("whip", 0.2),
    ],
    &[
        ("greataxe", 1.0),
        ("colossal weapon", 1.0),
        ("great hammer", 0.8),
        ("colossal sword", 0.7),
        ("axe", 0.6),
        ("hammer", 0.5),
    ],
    &[
        ("staff", 0.6),
        ("sacred seal", 0.6),
        ("curved sword", 0.3),
        ("spear", 0.3),
    ],
    &[("staff", 1.0), ("sacred seal", 0.8), ("dagger", 0.2)],
    &[
        ("katana", 1.0),
        ("thrusting sword", 0.5),
        ("curved sword", 0.4),
        ("twinblade", 0.4),
    ],
    &[
        ("sacred seal", 0.5),
        ("staff", 0.5),
        ("dagger", 0.3),
        ("whip", 0.3),
    ],
    &[
        ("hammer", 0.6),
        ("spear", 0.5),
        ("sacred seal", 0.6),
        ("axe", 0.5),
        ("great hammer", 0.5),
    ],
];

// ---------------------------------------------------------------------------
// Category weight table: base [damage, survivability, support] plus
// trait-scaled additions. Negative categories ("curse_*") are magnitudes,
// negated on output.
// ---------------------------------------------------------------------------

struct Spec {
    name: &'static str,
    base: [f64; 3],
    mods: &'static [(T, [f64; 3])],
}

const fn s(name: &'static str, base: [f64; 3], mods: &'static [(T, [f64; 3])]) -> Spec {
    Spec { name, base, mods }
}

#[rustfmt::skip]
static SPECS: &[Spec] = &[
    // --- offence ---
    s("physical_attack", [0.5, 0.05, 0.1], &[(T::Melee, [0.5, 0.0, 0.0]), (T::Ranged, [0.4, 0.0, 0.0]), (T::Caster, [-0.25, 0.0, 0.0])]),
    s("magic_attack", [0.15, 0.03, 0.08], &[(T::ElMagic, [0.75, 0.0, 0.0])]),
    s("fire_attack", [0.15, 0.03, 0.08], &[(T::ElFire, [0.75, 0.0, 0.0])]),
    s("lightning_attack", [0.15, 0.03, 0.08], &[(T::ElLightning, [0.75, 0.0, 0.0])]),
    s("holy_attack", [0.15, 0.03, 0.08], &[(T::ElHoly, [0.75, 0.0, 0.0])]),
    s("affinity_attack", [0.25, 0.03, 0.08], &[(T::ElMax, [0.5, 0.0, 0.0])]),
    s("attack_generic", [0.8, 0.1, 0.15], &[]),
    s("condition_attack", [0.35, 0.05, 0.05], &[]),
    s("weapon_attack", [0.04, 0.01, 0.01], &[]),
    s("weapon_set_attack", [0.03, 0.01, 0.01], &[]),
    s("weapon_hp_restore", [0.02, 0.05, 0.02], &[]),
    s("weapon_fp_restore", [0.02, 0.02, 0.02], &[]),
    s("weapon_set_fp", [0.02, 0.01, 0.02], &[]),
    s("weapon_set_hp", [0.01, 0.05, 0.02], &[]),
    s("weapon_discover", [0.03, 0.03, 0.03], &[]),
    s("crit", [0.35, 0.05, 0.05], &[(T::Crit, [0.5, 0.0, 0.0])]),
    s("guard_counter", [0.1, 0.1, 0.03], &[(T::Guard, [0.5, 0.2, 0.0]), (T::Crit, [0.2, 0.0, 0.0])]),
    s("thrust_counter", [0.1, 0.05, 0.03], &[(T::Crit, [0.5, 0.0, 0.0])]),
    s("attack_technique", [0.3, 0.02, 0.03], &[(T::Melee, [0.35, 0.0, 0.0])]),
    s("wield_style", [0.25, 0.03, 0.03], &[(T::Heavy, [0.35, 0.0, 0.0]), (T::Melee, [0.1, 0.0, 0.0])]),
    s("stance_break", [0.2, 0.03, 0.15], &[(T::Heavy, [0.25, 0.0, 0.15])]),
    s("attack_proc", [0.3, 0.05, 0.1], &[(T::Melee, [0.2, 0.0, 0.0])]),
    s("walking_proc", [0.15, 0.05, 0.05], &[]),
    s("ranged_proc", [0.05, 0.02, 0.05], &[(T::Ranged, [0.5, 0.0, 0.0])]),
    s("status_proc", [0.15, 0.03, 0.1], &[(T::Status, [0.15, 0.0, 0.1])]),
    s("weapon_infusion", [0.2, 0.03, 0.05], &[(T::Melee, [0.3, 0.0, 0.0])]),
    s("status_buildup", [0.15, 0.02, 0.15], &[(T::Status, [0.6, 0.0, 0.2])]),
    s("starting_armament", [0.25, 0.03, 0.05], &[(T::Melee, [0.3, 0.0, 0.0])]),
    s("throwables", [0.1, 0.0, 0.05], &[(T::Tool, [0.3, 0.0, 0.1])]),
    s("ranged_attack", [0.05, 0.02, 0.02], &[(T::Ranged, [0.95, 0.0, 0.0])]),
    // --- spells ---
    s("spell_sorcery", [0.05, 0.02, 0.05], &[(T::Sorcery, [0.95, 0.0, 0.1])]),
    s("spell_incant", [0.05, 0.02, 0.05], &[(T::Incant, [0.95, 0.0, 0.2])]),
    s("spell_any", [0.05, 0.02, 0.05], &[(T::Caster, [0.85, 0.0, 0.15])]),
    s("spell_utility", [0.05, 0.05, 0.05], &[(T::Caster, [0.4, 0.15, 0.3])]),
    s("spell_school", [0.03, 0.02, 0.03], &[(T::Caster, [0.4, 0.0, 0.1])]),
    // --- defence ---
    s("phys_negation", [0.03, 0.7, 0.1], &[(T::Guard, [0.0, 0.3, 0.0])]),
    s("elem_negation", [0.02, 0.45, 0.1], &[]),
    s("cond_defense", [0.05, 0.5, 0.1], &[(T::Guard, [0.0, 0.2, 0.0])]),
    s("poise", [0.1, 0.3, 0.1], &[(T::Melee, [0.0, 0.2, 0.0]), (T::Guard, [0.0, 0.2, 0.0]), (T::Heavy, [0.0, 0.1, 0.0])]),
    s("guard_ability", [0.05, 0.1, 0.1], &[(T::Guard, [0.0, 0.7, 0.3])]),
    s("aggro", [0.02, 0.1, 0.3], &[(T::Guard, [0.0, 0.0, 0.5])]),
    s("status_resist", [0.02, 0.35, 0.1], &[]),
    s("all_resist", [0.03, 0.6, 0.15], &[]),
    s("max_hp", [0.05, 0.8, 0.15], &[]),
    s("max_fp", [0.05, 0.05, 0.05], &[(T::Fp, [0.3, 0.1, 0.25])]),
    s("max_stamina", [0.15, 0.3, 0.05], &[(T::Melee, [0.15, 0.2, 0.0])]),
    s("fp_efficiency", [0.05, 0.03, 0.05], &[(T::Fp, [0.3, 0.0, 0.2])]),
    // --- recovery ---
    s("hp_regen", [0.03, 0.6, 0.15], &[]),
    s("hp_on_hit", [0.05, 0.55, 0.1], &[(T::Melee, [0.0, 0.15, 0.0])]),
    s("hp_on_kill", [0.05, 0.45, 0.1], &[]),
    s("flask", [0.03, 0.55, 0.15], &[]),
    s("fp_restore", [0.05, 0.05, 0.05], &[(T::Fp, [0.3, 0.0, 0.25])]),
    s("stamina_recovery", [0.1, 0.2, 0.05], &[(T::Melee, [0.1, 0.15, 0.0])]),
    // --- skill / art ---
    s("art_gauge", [0.4, 0.25, 0.4], &[(T::Ally, [0.0, 0.0, 0.15])]),
    s("skill_cooldown", [0.5, 0.2, 0.35], &[]),
    // --- ally / economy / items ---
    s("ally_support", [0.02, 0.1, 0.7], &[(T::Ally, [0.0, 0.0, 0.3])]),
    s("economy", [0.05, 0.05, 0.1], &[]),
    s("start_item", [0.1, 0.08, 0.08], &[]),
    s("start_tear", [0.1, 0.2, 0.15], &[]),
    s("skill_swap", [0.1, 0.05, 0.05], &[]),
    s("misc_utility", [0.03, 0.08, 0.08], &[]),
    // --- attributes ---
    s("stat_vigor", [0.1, 0.5, 0.1], &[(T::StVigor, [0.1, 0.3, 0.1])]),
    s("stat_mind", [0.03, 0.03, 0.03], &[(T::StMind, [0.5, 0.1, 0.3])]),
    s("stat_endurance", [0.05, 0.2, 0.03], &[(T::StEndurance, [0.2, 0.2, 0.02])]),
    s("stat_strength", [0.03, 0.03, 0.03], &[(T::StStrength, [0.9, 0.1, 0.1])]),
    s("stat_dexterity", [0.03, 0.03, 0.03], &[(T::StDexterity, [0.9, 0.1, 0.1])]),
    s("stat_intelligence", [0.03, 0.03, 0.03], &[(T::StIntelligence, [0.9, 0.1, 0.1])]),
    s("stat_faith", [0.03, 0.03, 0.03], &[(T::StFaith, [0.9, 0.1, 0.1])]),
    s("stat_arcane", [0.03, 0.03, 0.03], &[(T::StArcane, [0.9, 0.1, 0.1])]),
    // --- hero-specific (only occur for their own hero) ---
    s("hero_offense", [0.9, 0.2, 0.2], &[]),
    s("hero_defense", [0.2, 0.8, 0.3], &[]),
    s("hero_utility", [0.35, 0.35, 0.6], &[]),
    s("hero_unknown", [0.5, 0.4, 0.4], &[]),
    // hero_stat is computed per id from the stat categories (see `hero_stat_weight`).
    s("hero_stat", [0.0, 0.0, 0.0], &[]),
    // --- curses and other debuffs: magnitudes, negated on output ---
    s("curse_status_buildup", [0.1, 0.5, 0.3], &[]),
    s("curse_max_hp", [0.15, 0.9, 0.3], &[]),
    s("curse_max_fp", [0.05, 0.05, 0.05], &[(T::Fp, [0.3, 0.1, 0.25])]),
    s("curse_max_stamina", [0.15, 0.35, 0.1], &[]),
    s("curse_vulnerability", [0.1, 0.8, 0.3], &[]),
    s("curse_resist", [0.05, 0.5, 0.2], &[]),
    s("curse_flask", [0.03, 0.45, 0.15], &[]),
    s("curse_hp_loss", [0.1, 0.8, 0.3], &[]),
    s("curse_art_gauge", [0.35, 0.2, 0.35], &[]),
    s("curse_attack", [0.8, 0.1, 0.2], &[]),
    s("curse_economy", [0.05, 0.05, 0.05], &[]),
    s("curse_nighttide", [0.1, 0.7, 0.25], &[]),
    s("curse_aggro", [0.02, 0.05, 0.2], &[]),
    // curse_stat is computed per id from the stat categories.
    s("curse_stat", [0.0, 0.0, 0.0], &[]),
    s("curse_other", [0.3, 0.3, 0.3], &[]),
    s("other", [0.0, 0.0, 0.0], &[]),
    // --- exploration only; weights of the other objectives come from the
    // effect's pre-exploration category (see `id_weight`) ---
    s("evergaol", [0.0, 0.0, 0.0], &[]),
];

/// Exploration weights (themes in priority order: Evergaol and great-enemy
/// rewards, runes and loot, stamina and poise while exploring, starting items,
/// light survival). Categories not listed weigh 0; curse categories not listed
/// weigh `CURSE_EXPLORE_DEFAULT`. Hero traits add to the weight.
const CURSE_EXPLORE_DEFAULT: f64 = 0.15;
/// (category, base weight, trait additions)
type ExploreSpec = (&'static str, f64, &'static [(T, f64)]);
#[rustfmt::skip]
static EXPLORE: &[ExploreSpec] = &[
    // (a) Evergaol / great enemy counters and rewards
    ("evergaol", 1.0, &[]),
    // (b) runes, item discovery, shop discounts, treasure on the map
    ("economy", 0.9, &[]),
    // (c) stamina and poise while exploring
    ("stamina_recovery", 0.6, &[(T::Melee, 0.1), (T::Heavy, 0.1)]),
    ("max_stamina", 0.5, &[(T::Melee, 0.1), (T::StEndurance, 0.1)]),
    ("poise", 0.5, &[(T::Heavy, 0.1), (T::Guard, 0.1)]),
    // (d) starting gear and items
    ("start_item", 0.5, &[(T::Tool, 0.15)]),
    ("start_tear", 0.5, &[(T::Fp, 0.1)]),
    // (e) light survival
    ("max_hp", 0.3, &[(T::StVigor, 0.1)]),
    ("flask", 0.3, &[]),
    ("hp_regen", 0.2, &[]),
    ("stat_vigor", 0.15, &[(T::StVigor, 0.1)]),
    ("stat_endurance", 0.2, &[(T::StEndurance, 0.1)]),
    // hero-specific effects: small, they only exist for their own hero
    ("hero_defense", 0.15, &[]),
    ("hero_utility", 0.2, &[]),
    ("hero_offense", 0.1, &[]),
    ("hero_unknown", 0.1, &[]),
    // curses that hurt exploring
    ("curse_max_hp", 0.3, &[]),
    ("curse_hp_loss", 0.3, &[]),
    ("curse_flask", 0.3, &[]),
    ("curse_max_stamina", 0.5, &[]),
    ("curse_economy", 0.9, &[]),
    ("curse_vulnerability", 0.3, &[]),
    ("curse_nighttide", 0.3, &[]),
];

fn explore_weight(cat: &str, hero: usize) -> f64 {
    match EXPLORE.iter().find(|(c, _, _)| *c == cat) {
        Some((_, base, mods)) => base + mods.iter().map(|(t, d)| tr(hero, *t) * d).sum::<f64>(),
        None if cat.starts_with("curse_") => CURSE_EXPLORE_DEFAULT,
        None => 0.0,
    }
}

fn spec(cat: &str) -> &'static Spec {
    SPECS
        .iter()
        .find(|s| s.name == cat)
        .unwrap_or_else(|| panic!("no spec for category {cat}"))
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Category weight for a hero and objective (curse categories are negative).
fn cat_weight(cat: &str, hero: usize, obj: usize) -> f64 {
    let sp = spec(cat);
    let mut w = if obj == EXPLORATION {
        explore_weight(cat, hero)
    } else {
        sp.base[obj]
    };
    if obj != EXPLORATION {
        for (t, d) in sp.mods {
            w += tr(hero, *t) * d[obj];
        }
    }
    let w = round2(w.max(0.0));
    if cat.starts_with("curse_") {
        -w.max(0.02)
    } else {
        w
    }
}

// ---------------------------------------------------------------------------
// Classification
// ---------------------------------------------------------------------------

/// Weapon class stems, longest/most specific first.
const CLASSES: &[(&str, &str)] = &[
    ("heavy thrusting sword", "heavy thrusting sword"),
    ("thrusting sword", "thrusting sword"),
    ("curved greatsword", "curved greatsword"),
    ("curved sword", "curved sword"),
    ("straight sword", "straight sword"),
    ("colossal sword", "colossal sword"),
    ("colossal weapon", "colossal weapon"),
    ("greatsword", "greatsword"),
    ("great hammer", "great hammer"),
    ("hammer", "hammer"),
    ("greataxe", "greataxe"),
    ("axe", "axe"),
    ("great spear", "great spear"),
    ("spear", "spear"),
    ("halberd", "halberd"),
    ("reaper", "reaper"),
    ("katana", "katana"),
    ("twinblade", "twinblade"),
    ("dagger", "dagger"),
    ("flail", "flail"),
    ("fist", "fist"),
    ("claw", "claw"),
    ("whip", "whip"),
    ("crossbow", "crossbow"),
    ("greatbow", "greatbow"),
    ("ballista", "ballista"),
    ("bow", "bow"),
    ("small shield", "small shield"),
    ("medium shield", "medium shield"),
    ("greatshield", "greatshield"),
    ("staves", "staff"),
    ("staff", "staff"),
    ("sacred seal", "sacred seal"),
    ("torch", "torch"),
];

fn class_of(name: &str) -> Option<&'static str> {
    CLASSES
        .iter()
        .find(|(stem, _)| name.contains(stem))
        .map(|(_, k)| *k)
}

struct Rule {
    cat: &'static str,
    /// All of these substrings must occur.
    all: &'static [&'static str],
    /// At least one of these must occur (ignored when empty).
    any: &'static [&'static str],
}

const fn r(cat: &'static str, all: &'static [&'static str], any: &'static [&'static str]) -> Rule {
    Rule { cat, all, any }
}

/// Ordered rules over the lowercase English name without the `+N` suffix.
#[rustfmt::skip]
static RULES: &[Rule] = &[
    r("start_tear", &["in possession at start"], &["tear"]),
    r("start_item", &["in possession at start"], &[]),
    r("skill_swap", &["changes compatible armament"], &[]),
    r("weapon_discover", &["dormant power helps discover"], &[]),
    r("starting_armament", &["starting armament"], &[]),
    r("weapon_set_attack", &["attack power with 3+"], &[]),
    r("weapon_set_fp", &["max fp up with 3+"], &[]),
    r("weapon_set_hp", &["max hp up with 3+"], &[]),
    r("economy", &[], &["rune", "item discovery", "treasure"]),
    r("art_gauge", &[], &["art gauge", "ultimate art"]),
    r("skill_cooldown", &["character skill cooldown"], &[]),
    r("ally_support", &[], &["allies", "ally "]),
    r("aggro", &["draw enemy attention"], &[]),
    r("spell_utility", &["guarding ups sorceries"], &[]),
    r("status_proc", &["produces a"], &[]),
    r("status_buildup", &["attacks inflict"], &[]),
    r("weapon_infusion", &["add ", "to weapon"], &[]),
    r("walking_proc", &[], &["while walking", "sprint"]),
    r("ranged_proc", &["precision aiming"], &[]),
    r("attack_proc", &[], &["follows charge attacks", "upon charge attacks", "invoke sleep mist", "attacks summon", "attacks release", "attacks call", "attacks generate", "attacks unleash"]),
    r("poise", &["poise"], &[]),
    r("phys_negation", &["physical damage negation"], &[]),
    r("elem_negation", &[], &["magic damage negation", "fire damage negation", "lightning damage negation", "holy damage negation", "affinity damage negation"]),
    r("cond_defense", &[], &["negation", "negate damage", "holy ground", "activates endure"]),
    r("all_resist", &["resistances up"], &[]),
    r("status_resist", &["resistance"], &[]),
    r("flask", &[], &["flask hp restoration", "flask healing also", "medicinal bolus"]),
    r("fp_restore", &[], &["restores fp", "recovers fp", "fp restoration", "restores fp"]),
    r("fp_efficiency", &[], &["reduced fp consumption", "skill fp cost"]),
    r("hp_regen", &[], &["continuous hp recovery", "slowly restore hp"]),
    r("hp_on_kill", &["hp", "defeat"], &["restor", "recover"]),
    r("hp_on_hit", &["hp"], &["restor", "recover"]),
    r("stamina_recovery", &["stamina recovery"], &[]),
    r("max_stamina", &[], &["maximum stamina", "max stamina"]),
    r("max_hp", &[], &["maximum hp", "max hp"]),
    r("max_fp", &[], &["maximum fp", "max fp"]),
    r("stat_vigor", &["vigor"], &[]),
    r("stat_arcane", &["arcane increased"], &[]),
    r("spell_any", &["sorceries & incantations"], &[]),
    r("spell_utility", &["sorcery & incantation duration"], &[]),
    r("throwables", &[], &["throwing", "glintstone and gravity"]),
    r("spell_utility", &[], &["spell"]),
    r("spell_school", &[], &["sorcery", "incantations", "roar & breath", "perfuming", "communion"]),
    r("attack_proc", &["glintblades"], &[]),
    r("stance_break", &[], &["stance-breaking", "guard breaking"]),
    r("wield_style", &[], &["two-handing", "two armaments"]),
    r("physical_attack", &["physical attack"], &[]),
    r("magic_attack", &["magic attack"], &[]),
    r("fire_attack", &["fire attack"], &[]),
    r("lightning_attack", &["lightning attack"], &[]),
    r("holy_attack", &["holy attack"], &[]),
    r("affinity_attack", &[], &["affinity attack", "affinity attacks"]),
    r("attack_generic", &[], &["taking attacks improves attack power", "improved attack power at", "successive attacks boost attack power"]),
    r("attack_technique", &[], &["charge attacks", "jump attacks", "chain attack", "initial standard", "skill attack"]),
    r("condition_attack", &[], &["attack power", "attack up"]),
    r("crit", &["critical"], &[]),
    r("guard_counter", &["guard counter"], &[]),
    r("thrust_counter", &["thrusting counter"], &[]),
    r("guard_ability", &[], &["guarding", "guard"]),
    r("ranged_attack", &[], &["ranged", "projectile"]),
    r("misc_utility", &[], &["gesture", "conceals self"]),
];

/// `Improved <classes>`-style special cases evaluated before the generic rules.
fn special(name: &str) -> Option<&'static str> {
    match name {
        "improved sorceries" => return Some("spell_sorcery"),
        "improved incantations" => return Some("spell_incant"),
        "mind" => return Some("stat_mind"),
        "endurance" => return Some("stat_endurance"),
        "strength" => return Some("stat_strength"),
        "dexterity" => return Some("stat_dexterity"),
        "intelligence" => return Some("stat_intelligence"),
        "faith" => return Some("stat_faith"),
        "arcane" => return Some("stat_arcane"),
        _ => {}
    }
    if name.starts_with("improved charged sorcer") {
        return Some("spell_sorcery");
    }
    if name.starts_with("improved charged incantation") {
        return Some("spell_incant");
    }
    if class_of(name).is_some() {
        if name.starts_with("improved ") && name.ends_with("attack power") {
            return Some("weapon_attack");
        }
        if name.starts_with("hp restoration upon ") && name.ends_with("attacks") {
            return Some("weapon_hp_restore");
        }
        if name.starts_with("fp restoration upon ") && name.ends_with("attacks") {
            return Some("weapon_fp_restore");
        }
    }
    None
}

fn rule_category(name: &str) -> Option<&'static str> {
    special(name).or_else(|| {
        RULES
            .iter()
            .find(|r| {
                r.all.iter().all(|k| name.contains(k))
                    && (r.any.is_empty() || r.any.iter().any(|k| name.contains(k)))
            })
            .map(|r| r.cat)
    })
}

fn curse_category(name: &str) -> &'static str {
    let any = |ks: &[&str]| ks.iter().any(|k| name.contains(k));
    if any(&["buildup", "ailments cause"]) {
        "curse_status_buildup"
    } else if any(&["reduced maximum hp", "near death reduces max hp"]) {
        if name.starts_with("near death") {
            "curse_hp_loss"
        } else {
            "curse_max_hp"
        }
    } else if name.contains("maximum fp") {
        "curse_max_fp"
    } else if name.contains("maximum stamina") {
        "curse_max_stamina"
    } else if any(&["damage negation", "dmg negation"]) {
        "curse_vulnerability"
    } else if name.contains("resistances down") {
        "curse_resist"
    } else if name.contains("flask") {
        "curse_flask"
    } else if any(&["continuous hp loss"]) {
        "curse_hp_loss"
    } else if any(&["art gauge", "ultimate art"]) {
        "curse_art_gauge"
    } else if any(&["lower attack", "attacks impaired"]) {
        "curse_attack"
    } else if name.contains("rune") {
        "curse_economy"
    } else if any(&["night's tide", "night's encroachment"]) {
        "curse_nighttide"
    } else if name.contains("targeted") {
        "curse_aggro"
    } else if name.starts_with("reduced ") && STAT_WORDS.iter().any(|(w, _)| name.contains(w)) {
        "curse_stat"
    } else {
        "curse_other"
    }
}

const STAT_WORDS: [(&str, usize); 8] = [
    ("vigor", 0),
    ("mind", 1),
    ("endurance", 2),
    ("strength", 3),
    ("dexterity", 4),
    ("intelligence", 5),
    ("faith", 6),
    ("arcane", 7),
];

fn stat_category(i: usize) -> &'static str {
    [
        "stat_vigor",
        "stat_mind",
        "stat_endurance",
        "stat_strength",
        "stat_dexterity",
        "stat_intelligence",
        "stat_faith",
        "stat_arcane",
    ][i]
}

fn stats_in(text: &str) -> Vec<usize> {
    STAT_WORDS
        .iter()
        .filter(|(w, _)| text.contains(w))
        .map(|(_, i)| *i)
        .collect()
}

fn hero_category(name: &str) -> &'static str {
    let any = |ks: &[&str]| ks.iter().any(|k| name.contains(k));
    if any(&[
        "negation",
        "invulnerab",
        "restore",
        "heal",
        "hp",
        "guard",
        "shockwave",
    ]) && !any(&["attack power"])
    {
        "hero_defense"
    } else if any(&[
        "attack",
        "damage",
        "fire",
        "explosion",
        "inflict",
        "poison",
        "blood",
        "whirlwind",
        "reprise",
        "cursed sword",
        "terra magica",
        "ghostflame",
        "power up",
        "weak point",
        "thrusting",
    ]) {
        "hero_offense"
    } else {
        "hero_utility"
    }
}

// ---------------------------------------------------------------------------
// Vocabulary
// ---------------------------------------------------------------------------

struct Eff {
    id: i32,
    name: String,
    base: String,
    allows: [bool; 10],
    debuff: bool,
    category: &'static str,
    /// Category before the exploration overlay; the fighting objectives keep
    /// weighing the effect through it.
    legacy: &'static str,
    tier: u32,
}

fn clean(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Splits a trailing ` +N` off a cleaned name.
fn split_suffix(name: &str) -> (&str, Option<u32>) {
    if let Some((head, tail)) = name.rsplit_once(" +")
        && let Ok(n) = tail.parse::<u32>()
    {
        return (head, Some(n));
    }
    (name, None)
}

fn classify(e: &Eff) -> &'static str {
    let single_hero = e.allows.iter().filter(|b| **b).count() == 1;
    let lower = e.base.to_lowercase();
    if e.name == "?" {
        return if single_hero { "hero_unknown" } else { "other" };
    }
    if e.debuff {
        return curse_category(&lower);
    }
    if single_hero {
        if lower.contains("improved") && lower.contains("reduced") {
            return "hero_stat";
        }
        return hero_category(&lower);
    }
    rule_category(&lower).unwrap_or("other")
}

/// Effects whose meaning is an Evergaol, Night Invader or great-enemy counter
/// or reward (addendum T8: one-shot counters). They get the `evergaol` category.
fn is_evergaol(e: &Eff) -> bool {
    let lower = e.base.to_lowercase();
    !e.debuff
        && ["evergaol", "great enemy", "night invader"]
            .iter()
            .any(|k| lower.contains(k))
}

/// Weight of the hero-specific stat trade-off (`improved A, reduced B`): mean
/// of the improved stat weights minus mean of the reduced ones.
fn trade_weight(base: &str, hero: usize, obj: usize) -> f64 {
    let lower = base.to_lowercase();
    let (up, down) = lower.split_once("reduced").unwrap_or((&lower, ""));
    let mean = |text: &str| {
        let st = stats_in(text);
        if st.is_empty() {
            0.0
        } else {
            st.iter()
                .map(|i| cat_weight(stat_category(*i), hero, obj))
                .sum::<f64>()
                / st.len() as f64
        }
    };
    round2(mean(up) - mean(down))
}

fn curse_stat_weight(base: &str, hero: usize, obj: usize) -> f64 {
    let st = stats_in(&base.to_lowercase());
    let m = st
        .iter()
        .map(|i| cat_weight(stat_category(*i), hero, obj))
        .sum::<f64>()
        / st.len().max(1) as f64;
    -round2(m).max(0.05)
}

/// Per-id weight where the category is wrong for a specific hero.
fn legacy_weight(e: &Eff, hero: usize, obj: usize) -> f64 {
    let probe = Eff {
        id: e.id,
        name: e.name.clone(),
        base: e.base.clone(),
        allows: e.allows,
        debuff: e.debuff,
        category: e.legacy,
        legacy: e.legacy,
        tier: e.tier,
    };
    id_weight(&probe, hero, obj).unwrap_or_else(|| cat_weight(e.legacy, hero, obj))
}

fn id_weight(e: &Eff, hero: usize, obj: usize) -> Option<f64> {
    match e.category {
        // Fighting objectives keep the weight of the pre-exploration category.
        "evergaol" => (obj != EXPLORATION).then(|| legacy_weight(e, hero, obj)),
        "hero_stat" => e.allows[hero].then_some(trade_weight(&e.base, hero, obj)),
        "curse_stat" => Some(curse_stat_weight(&e.base, hero, obj)),
        cat @ ("weapon_attack" | "weapon_hp_restore" | "weapon_fp_restore"
        | "weapon_set_attack" | "weapon_set_fp" | "weapon_set_hp")
            if obj != EXPLORATION =>
        {
            let class = class_of(&e.base.to_lowercase())?;
            let pref = PREFS[hero].iter().find(|(c, _)| *c == class)?.1;
            let k: [f64; 3] = match cat {
                "weapon_attack" => [1.0, 0.15, 0.1],
                "weapon_set_attack" => [0.7, 0.1, 0.07],
                "weapon_hp_restore" => [0.05, 0.7, 0.1],
                "weapon_fp_restore" => [
                    0.1 + 0.2 * tr(hero, T::Fp),
                    0.03,
                    0.1 + 0.2 * tr(hero, T::Fp),
                ],
                "weapon_set_fp" => [0.4 * tr(hero, T::Fp), 0.05, 0.3 * tr(hero, T::Fp)],
                _ => [0.05, 0.6, 0.15], // weapon_set_hp
            };
            let w = round2(pref * k[obj]);
            Some(w.max(cat_weight(cat, hero, obj)))
        }
        _ => None,
    }
}

/// Tier of an effect: `+N` in the name (shifted by one when the series also
/// has an unsuffixed base) or, for ids >= 8,000,000 whose names do not carry a
/// suffix, the last two digits of the id.
fn tiers(effects: &mut [Eff]) {
    let has_base: BTreeSet<String> = effects
        .iter()
        .filter(|e| split_suffix(&e.name).1.is_none())
        .map(|e| e.name.clone())
        .collect();
    for e in effects.iter_mut() {
        let (head, n) = split_suffix(&e.name);
        e.tier = if e.debuff || e.category.starts_with("hero") {
            1
        } else if let Some(n) = n {
            n + u32::from(has_base.contains(head))
        } else if e.id >= 8_000_000 {
            let ones = (e.id % 10) as u32;
            let tens = ((e.id / 10) % 10) as u32;
            1 + ones.max(tens).min(3) * u32::from(ones <= 3 && tens <= 3)
        } else {
            1
        };
    }
}

fn main() {
    let dir = PathBuf::from(
        std::env::var_os("NR_GAME_DIR").expect("set NR_GAME_DIR to the Nightreign `Game` folder"),
    );
    let reg = Regulation::open(dir.join("regulation.bin")).expect("regulation.bin");
    let texts = Texts::load(&dir).expect("texts");

    let ids: BTreeSet<i32> = reg
        .effect_table_rows()
        .map(|r| r.attach_effect_id)
        .filter(|id| *id >= 0)
        .collect();
    let mut effects = Vec::new();
    for id in ids {
        let Some(p) = reg.effect(id) else { continue };
        let name = clean(texts.effect_name(p.attach_text_id).unwrap_or("?"));
        let base = split_suffix(&name).0.to_string();
        let mut e = Eff {
            id,
            name,
            base,
            allows: p.allow_heroes,
            debuff: p.is_debuff,
            category: "other",
            legacy: "other",
            tier: 1,
        };
        e.category = classify(&e);
        e.legacy = e.category;
        if is_evergaol(&e) {
            e.category = "evergaol";
        }
        effects.push(e);
    }
    tiers(&mut effects);

    // ---- TSV ----
    println!("id\tname\ttier\tcategory\theroes\tdebuff");
    for e in &effects {
        let mask: String = e
            .allows
            .iter()
            .map(|b| if *b { '1' } else { '0' })
            .collect();
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            e.id, e.name, e.tier, e.category, mask, e.debuff
        );
    }

    // ---- summary ----
    let mut sizes: BTreeMap<&str, usize> = BTreeMap::new();
    for e in &effects {
        *sizes.entry(e.category).or_default() += 1;
    }
    eprintln!("{} effects, {} categories", effects.len(), sizes.len());
    for (c, n) in &sizes {
        eprintln!("  {c}: {n}");
    }
    eprintln!("other bucket:");
    for e in effects.iter().filter(|e| e.category == "other") {
        eprintln!("  {}\t{}", e.id, e.name);
    }

    // ---- base.toml ----
    let mut out = String::new();
    out.push_str(
        "# Base weight profile (format version 1).\n\
         #\n\
         # Generated by `cargo run -p nr-core --example seed_weights`. FIRST-GUESS weights,\n\
         # tune by use. Contains only effect ids, category names and numbers; no game text.\n\
         # Values are relative, not calibrated against game numbers. Players can layer their\n\
         # own file on top (same format, override wins).\n\
         #\n\
         # Lookup for (hero, objective, effect id), first hit wins:\n\
         #   1. [heroes.<hero>.<objective>.effects]    effect id\n\
         #   2. [heroes.<hero>.<objective>.categories] category of the effect\n\
         #   3. [default.<objective>.effects]          effect id\n\
         #   4. [default.<objective>.categories]       category of the effect\n\
         #   5. 0\n\
         # A category hit (2 or 4) is multiplied by the effect's [scale] entry (default 1):\n\
         # the tier of the effect when no numeric magnitude is derivable from the game\n\
         # data (otherwise the optimiser's effect value already carries the tier).\n\
         # Category of an effect: [effects] table, id = \"category\".\n\
         # Heroes: wylder guardian ironeye duchess raider revenant recluse executor scholar undertaker\n\
         # Objectives: damage survivability support exploration. Curse categories use negative weights.\n\n\
         version = 1\n\n",
    );
    out.push_str("[effects]\n");
    for e in &effects {
        let _ = writeln!(out, "{} = \"{}\"", e.id, e.category);
    }
    out.push_str("\n[scale]\n");
    // Effects with a derived magnitude get their tier from `EffectValues`
    // at scoring time; a name-based scale on top would count it twice.
    let values = nr_core::gamedata::speffect::EffectValues::build(&reg);
    for e in effects
        .iter()
        .filter(|e| e.tier > 1 && values.magnitude(e.id as u32).is_none())
    {
        let _ = writeln!(out, "{} = {}", e.id, e.tier);
    }

    let used: BTreeSet<&str> = effects.iter().map(|e| e.category).collect();
    let fmt = |w: f64| {
        let mut s = format!("{w:.2}");
        while s.ends_with('0') && !s.ends_with(".0") {
            s.pop();
        }
        s
    };
    for (o, obj) in OBJECTIVES.iter().enumerate() {
        // Default: mean over the heroes allowed to use the category.
        let mut default = BTreeMap::new();
        let _ = writeln!(out, "\n[default.{obj}.categories]");
        for cat in &used {
            let mean = round2((0..10).map(|h| cat_weight(cat, h, o)).sum::<f64>() / 10.0);
            let mean = if cat.starts_with("curse_") {
                mean.min(-0.02)
            } else {
                mean
            };
            default.insert(*cat, mean);
            let _ = writeln!(out, "{cat} = {}", fmt(mean));
        }
        // `evergaol` effects keep their pre-exploration weight in the fighting
        // objectives: a default per effect, hero entries only where it differs.
        let mut evergaol_default: BTreeMap<i32, f64> = BTreeMap::new();
        if o != EXPLORATION {
            let mut block = String::new();
            for e in effects.iter().filter(|e| e.category == "evergaol") {
                let mean = round2((0..10).map(|h| legacy_weight(e, h, o)).sum::<f64>() / 10.0);
                evergaol_default.insert(e.id, mean);
                let _ = writeln!(block, "{} = {}", e.id, fmt(mean));
            }
            if !block.is_empty() {
                let _ = write!(out, "\n[default.{obj}.effects]\n{block}");
            }
        }
        for (h, hero) in HEROES.iter().enumerate() {
            let mut cats = String::new();
            for cat in &used {
                let w = cat_weight(cat, h, o);
                if (w - default[cat]).abs() > 0.004 {
                    let _ = writeln!(cats, "{cat} = {}", fmt(w));
                }
            }
            let mut ids = String::new();
            for e in &effects {
                let reference = evergaol_default
                    .get(&e.id)
                    .copied()
                    .unwrap_or_else(|| cat_weight(e.category, h, o));
                if let Some(w) = id_weight(e, h, o)
                    && (w - reference).abs() > 0.004
                {
                    let _ = writeln!(ids, "{} = {}", e.id, fmt(w));
                }
            }
            if !cats.is_empty() {
                let _ = write!(out, "\n[heroes.{hero}.{obj}.categories]\n{cats}");
            }
            if !ids.is_empty() {
                let _ = write!(out, "\n[heroes.{hero}.{obj}.effects]\n{ids}");
            }
        }
    }
    let path = std::env::var_os("NR_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/weights/base.toml")
        });
    std::fs::write(&path, out).expect("write base.toml");
    eprintln!("wrote {}", path.display());
}
