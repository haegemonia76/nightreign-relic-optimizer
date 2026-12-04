//! Developer tool: evidence for the effect stacking rules (ADR 0006). Read-only.
//!
//! ```text
//! NR_GAME_DIR=".../Game" [NR_SAVE=".../NR0000.sl2"] cargo run -p nr-core --example stacking_report
//! NR_GAME_DIR=".../Game" cargo run -p nr-core --example stacking_report -- --tsv > effects.tsv
//! ```
//!
//! * stderr: statistics over every effect that can roll on a relic
//!   (`AttachEffectTableParam`): how many effects carry each stacking-related
//!   `AttachEffectParam` field, exclusivity and compatibility group sizes, the
//!   `isStrongestEffect` flag against tier families, the stacking-category
//!   fields of the passive `SpEffectParam` rows, the filter params, and (with
//!   `NR_SAVE`) how often the player's own relics and loadouts contain
//!   effects sharing a group.
//! * `--tsv` additionally prints one row per effect on stdout (ids, flags and
//!   the game's name; names are only ever printed, never stored).
//!
//! The raw rows are decoded here with offsets derived from the Smithbox
//! Nightreign paramdefs (`AttachEffectParam` 68 bytes, `SpEffectParam` 1024
//! bytes), the same layouts `gamedata::regulation` and `gamedata::speffect` use.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use aes::Aes256;
use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::NoPadding};
use nr_core::gamedata::archive::read_bnd4;
use nr_core::gamedata::regulation::Regulation;
use nr_core::gamedata::texts::Texts;
use nr_core::save::container::Container;
use nr_core::save::profile::Profile;

/// AES-256 key of `regulation.bin` (public, from modding tools; see `regulation.rs`).
const KEY: [u8; 32] = [
    0x9A, 0x8E, 0xE9, 0x0C, 0x4C, 0x01, 0xA4, 0x31, 0x68, 0xA1, 0x7D, 0x9D, 0x75, 0xE4, 0xA7, 0xD0,
    0x21, 0x07, 0xEB, 0xCF, 0x43, 0xD5, 0xAC, 0xB0, 0x55, 0x4F, 0x94, 0x16, 0x01, 0xB5, 0x79, 0x18,
];

/// A decoded `AttachEffectParam` row (fields named as in the paramdef).
struct Effect {
    id: i32,
    passive: [i32; 3],
    compat: i32,
    persistent: bool,
    numeric: bool,
    strongest: bool,
    lower_stronger: bool,
    count_type: u8,
    override_base: i32,
    filter: i32,
    excl: i32,
    perm_sp: i32,
}

fn i32_at(b: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn decode_effect(id: i32, b: &[u8]) -> Effect {
    Effect {
        id,
        passive: [i32_at(b, 12), i32_at(b, 16), i32_at(b, 20)],
        compat: i32_at(b, 24),
        persistent: b[32] & 1 != 0,
        numeric: b[32] & 2 != 0,
        strongest: b[32] & 4 != 0,
        lower_stronger: b[34] != 0,
        count_type: b[39],
        override_base: i32_at(b, 44),
        filter: i32_at(b, 56),
        excl: i32_at(b, 60),
        perm_sp: i32_at(b, 64),
    }
}

/// Stacking-relevant fields of a `SpEffectParam` row.
struct Sp {
    category: i16,
    priority: u8,
    state_info: u16,
    endurance: f32,
    replace: i32,
    cycle: i32,
}

fn decode_sp(b: &[u8]) -> Sp {
    Sp {
        category: i16::from_le_bytes([b[318], b[319]]),
        priority: b[320],
        state_info: u16::from_le_bytes([b[342], b[343]]),
        endurance: f32::from_bits(i32_at(b, 8) as u32),
        replace: i32_at(b, 292),
        cycle: i32_at(b, 296),
    }
}

/// Decrypts `regulation.bin` and returns `(param name, bytes)` per table.
fn param_files(path: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let raw = std::fs::read(path).expect("regulation.bin");
    let (iv, body) = raw.split_at(16);
    let mut plain = body.to_vec();
    cbc::Decryptor::<Aes256>::new(&KEY.into(), iv.into())
        .decrypt_padded_mut::<NoPadding>(&mut plain)
        .expect("decrypt");
    let be = |o: usize| u32::from_be_bytes(plain[o..o + 4].try_into().unwrap()) as usize;
    let (sizes, start) = (be(0x08), be(0x14));
    let stream = &plain[start..start + be(sizes + 8)];
    let bnd = zstd::stream::decode_all(stream).expect("zstd");
    read_bnd4(&bnd)
        .expect("bnd4")
        .into_iter()
        .map(|e| {
            let base = e.name.rsplit(['\\', '/']).next().unwrap_or("");
            (base.trim_end_matches(".param").to_string(), e.data)
        })
        .collect()
}

/// `(row id, row bytes)` of a PARAM file.
fn rows(data: &[u8]) -> Vec<(i32, &[u8])> {
    let n = usize::from(u16::from_le_bytes([data[0x0a], data[0x0b]]));
    let at = |i: usize| {
        let o = 0x40 + i * 24;
        let id = i32_at(data, o);
        let off = i64::from_le_bytes(data[o + 8..o + 16].try_into().unwrap()) as usize;
        (id, off)
    };
    let stride = if n > 1 { at(1).1 - at(0).1 } else { 0 };
    (0..n)
        .map(|i| {
            let (id, off) = at(i);
            (id, &data[off..off + stride])
        })
        .collect()
}

fn histogram<K: Ord + Copy>(it: impl Iterator<Item = K>) -> BTreeMap<K, usize> {
    let mut m = BTreeMap::new();
    for k in it {
        *m.entry(k).or_insert(0) += 1;
    }
    m
}

fn main() {
    let tsv = std::env::args().any(|a| a == "--tsv");
    let dir = PathBuf::from(std::env::var_os("NR_GAME_DIR").expect("set NR_GAME_DIR"));
    let reg = Regulation::open(dir.join("regulation.bin")).expect("regulation.bin");
    let texts = Texts::load(&dir).expect("texts");
    let files = param_files(&dir.join("regulation.bin"));
    let file = |n: &str| &files.iter().find(|(k, _)| k == n).expect("param").1;

    let rollable: BTreeSet<i32> = reg
        .effect_table_rows()
        .map(|r| r.attach_effect_id)
        .collect();
    let all: Vec<Effect> = rows(file("AttachEffectParam"))
        .into_iter()
        .map(|(id, b)| decode_effect(id, b))
        .collect();
    let effects: Vec<&Effect> = all.iter().filter(|e| rollable.contains(&e.id)).collect();
    let sp_rows: HashMap<i32, Sp> = rows(file("SpEffectParam"))
        .into_iter()
        .map(|(id, b)| (id, decode_sp(b)))
        .collect();
    let name = |e: &Effect| {
        reg.effect(e.id)
            .and_then(|p| texts.effect_name(p.attach_text_id))
            .unwrap_or("?")
            .replace(['\n', '\t'], " ")
    };

    if tsv {
        println!(
            "id\tname\tcompat\texcl\tstrongest\tlower_stronger\tpersistent\tnumeric\tcount_type\toverride_base\tfilter\tperm_sp\tsp_category\tsp_state_info"
        );
        for e in &effects {
            let sp = e.passive.iter().find_map(|p| sp_rows.get(p));
            println!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                e.id,
                name(e),
                e.compat,
                e.excl,
                u8::from(e.strongest),
                u8::from(e.lower_stronger),
                u8::from(e.persistent),
                u8::from(e.numeric),
                e.count_type,
                e.override_base,
                e.filter,
                e.perm_sp,
                sp.map_or(-1, |s| i32::from(s.category)),
                sp.map_or(-1, |s| i32::from(s.state_info)),
            );
        }
    }

    eprintln!(
        "== AttachEffectParam: {} rows, {} rollable on relics",
        all.len(),
        effects.len()
    );
    eprintln!(
        "persistent  {:?}",
        histogram(effects.iter().map(|e| e.persistent))
    );
    eprintln!(
        "numeric     {:?}",
        histogram(effects.iter().map(|e| e.numeric))
    );
    eprintln!(
        "strongest   {:?}",
        histogram(effects.iter().map(|e| e.strongest))
    );
    eprintln!(
        "lowerStrong {:?}",
        histogram(effects.iter().map(|e| e.lower_stronger))
    );
    eprintln!(
        "countType   {:?}",
        histogram(effects.iter().map(|e| e.count_type))
    );
    eprintln!(
        "permanentSp {:?}",
        histogram(effects.iter().map(|e| e.perm_sp > 0))
    );
    eprintln!(
        "overrideBase small values {:?}",
        histogram(
            effects
                .iter()
                .map(|e| e.override_base)
                .filter(|v| *v < 100_000)
        )
    );
    eprintln!(
        "overrideBase == base id of the tier family: {}",
        effects
            .iter()
            .filter(|e| e.override_base >= 100_000)
            .count()
    );

    // Exclusivity groups.
    let mut by_excl: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
    for e in effects.iter().filter(|e| e.excl >= 0) {
        by_excl.entry(e.excl).or_default().push(e.id);
    }
    eprintln!("== exclusivityId: {} groups", by_excl.len());
    eprintln!(
        "group sizes {:?}",
        histogram(by_excl.values().map(Vec::len))
    );
    for (g, ids) in by_excl.iter().filter(|(_, v)| v.len() > 1) {
        eprintln!(
            "  excl {g}: {} members, e.g. {:?}",
            ids.len(),
            &ids[..ids.len().min(4)]
        );
    }

    // Compatibility groups.
    let mut by_compat: BTreeMap<i32, Vec<&Effect>> = BTreeMap::new();
    for e in effects.iter().filter(|e| e.compat >= 0) {
        by_compat.entry(e.compat).or_default().push(e);
    }
    eprintln!(
        "== compatibilityId: {} groups ({} effects without one)",
        by_compat.len(),
        effects.iter().filter(|e| e.compat < 0).count()
    );
    let mut sizes: Vec<(usize, i32)> = by_compat.iter().map(|(g, v)| (v.len(), *g)).collect();
    sizes.sort_by(|a, b| b.cmp(a));
    eprintln!(
        "largest groups (size, id): {:?}",
        &sizes[..sizes.len().min(8)]
    );
    eprintln!(
        "group size histogram {:?}",
        histogram(by_compat.values().map(Vec::len))
    );

    // Strongest flag against tier families (same overrideBaseEffectId >= 100000).
    let mut fam: BTreeMap<i32, Vec<&Effect>> = BTreeMap::new();
    for e in effects.iter().filter(|e| e.override_base >= 100_000) {
        fam.entry(e.override_base).or_default().push(e);
    }
    let (mut flagged_fams, mut top_only, mut unflagged_fams) = (0, 0, 0);
    for members in fam.values() {
        let top = members.iter().map(|e| e.id).max().unwrap();
        let flagged: Vec<i32> = members
            .iter()
            .filter(|e| e.strongest)
            .map(|e| e.id)
            .collect();
        if flagged.is_empty() {
            unflagged_fams += 1;
        } else {
            flagged_fams += 1;
            if flagged == [top] {
                top_only += 1;
            }
        }
    }
    eprintln!(
        "== isStrongestEffect: {} tier families with a flag ({} flag exactly the highest id), {} without",
        flagged_fams, top_only, unflagged_fams
    );
    eprintln!(
        "strongest effects by compatibilityId: {:?}",
        histogram(effects.iter().filter(|e| e.strongest).map(|e| e.compat))
    );

    // SpEffect stacking-category fields of the passive rows.
    let passives: Vec<&Sp> = effects
        .iter()
        .flat_map(|e| e.passive.iter())
        .filter_map(|p| sp_rows.get(p))
        .collect();
    eprintln!("== passive SpEffectParam rows: {}", passives.len());
    eprintln!(
        "spCategory       {:?}",
        histogram(passives.iter().map(|s| s.category))
    );
    eprintln!(
        "categoryPriority {:?}",
        histogram(passives.iter().map(|s| s.priority))
    );
    eprintln!(
        "stateInfo != 0   {}",
        passives.iter().filter(|s| s.state_info != 0).count()
    );
    eprintln!(
        "effectEndurance  {:?}",
        histogram(passives.iter().map(|s| s.endurance.to_bits()))
            .into_iter()
            .map(|(k, v)| (f32::from_bits(k), v))
            .collect::<Vec<_>>()
    );
    eprintln!(
        "replaceSpEffectId set: {}, cycleOccurrenceSpEffectId set: {}",
        passives.iter().filter(|s| s.replace > 0).count(),
        passives.iter().filter(|s| s.cycle > 0).count()
    );

    // Filter params (relic search UI).
    let filter = rows(file("AttachEffectFilterParam"));
    let cats: BTreeSet<i32> = filter.iter().map(|(_, b)| i32_at(b, 8)).collect();
    eprintln!(
        "== AttachEffectFilterParam: {} rows, {} categories; CategoryParam {} rows, SubCategoryParam {} rows",
        filter.len(),
        cats.len(),
        rows(file("AttachEffectFilterCategoryParam")).len(),
        rows(file("AttachEffectFilterSubCategoryParam")).len()
    );
    eprintln!(
        "effects whose filter row is shared with another effect: {}",
        histogram(effects.iter().map(|e| e.filter))
            .values()
            .filter(|n| **n > 1)
            .count()
    );

    let Some(save) = std::env::var_os("NR_SAVE") else {
        eprintln!("NR_SAVE not set: skipping the save statistics");
        return;
    };
    let container = Container::from_bytes(std::fs::read(&save).expect("save")).expect("container");
    let profile = Profile::parse(container.entry(0).expect("entry 0")).expect("profile");
    let by_id: HashMap<i32, &Effect> = all.iter().map(|e| (e.id, e)).collect();
    let grouped = |ids: Vec<u32>| {
        let mut compat: Vec<i32> = Vec::new();
        let mut excl: Vec<i32> = Vec::new();
        for id in ids {
            if let Some(e) = by_id.get(&(id as i32)) {
                compat.push(e.compat);
                excl.push(e.excl);
            }
        }
        (compat, excl)
    };
    let dup = |v: &[i32]| {
        let mut seen = BTreeSet::new();
        v.iter().filter(|x| **x >= 0).any(|x| !seen.insert(*x))
    };
    // Inside one relic: can two effects share a compatibilityId / the same id?
    let (mut same_compat, mut same_id, mut same_excl) = (0, 0, 0);
    for r in &profile.relics {
        let ids: Vec<u32> = r.effects.iter().flatten().copied().collect();
        let (c, x) = grouped(ids.clone());
        same_compat += usize::from(dup(&c));
        same_excl += usize::from(dup(&x));
        same_id += usize::from(ids.len() > ids.iter().collect::<BTreeSet<_>>().len());
    }
    eprintln!(
        "== save {}: {} relics; with two effects sharing a compatibilityId: {same_compat}, an exclusivityId: {same_excl}, the same effect id: {same_id}",
        PathBuf::from(&save).display(),
        profile.relics.len()
    );
    // Across the relics of one equipped vessel or saved preset.
    let mut loadouts: Vec<[u32; 6]> = Vec::new();
    for h in &profile.heroes {
        loadouts.extend(h.vessels().map(|v| v.relics));
    }
    loadouts.extend(profile.presets.iter().filter(|p| p.valid).map(|p| p.relics));
    let (mut n, mut cross_same_id, mut cross_compat, mut cross_excl) = (0, 0, 0, 0);
    for l in loadouts.iter().filter(|l| l.iter().any(|h| *h != 0)) {
        n += 1;
        let ids: Vec<u32> = l
            .iter()
            .filter_map(|h| profile.relic(*h))
            .flat_map(|r| r.effects.iter().flatten().copied())
            .collect();
        let (c, x) = grouped(ids.clone());
        cross_compat += usize::from(dup(&c));
        cross_excl += usize::from(dup(&x));
        cross_same_id += usize::from(ids.len() > ids.iter().collect::<BTreeSet<_>>().len());
    }
    eprintln!(
        "loadouts (vessels and presets) with relics: {n}; two relics sharing a compatibilityId: {cross_compat}, an exclusivityId: {cross_excl}, the same effect id: {cross_same_id}"
    );
}
