//! Developer tool: evidence for ADR 0010 (relic effect tables without rows). Read-only.
//!
//! ```text
//! NR_GAME_DIR=".../Game" cargo run -p nr-core --example orphan_tables_report -- [SAVE ...]
//! ```
//!
//! Prints, to stdout:
//!
//! * the shape of `AttachEffectTableParam` (rows, distinct ids, rows per id) and
//!   the id families;
//! * every `EquipParamAntique` table reference without a table, with the relic
//!   types behind it (colour, deep, `isSalable`, slot) and whether the effect
//!   and nearby ids exist;
//! * a scan of every param for the orphan ids;
//! * with save files (`.sl2` / `.co2`, opened read-only, every populated
//!   profile): does the effect stored in each owned relic belong to a table
//!   of its relic type, and how many owned relics have an orphan table.
//!
//! Only ids and numbers are printed; no game text.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use aes::Aes256;
use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::NoPadding};
use nr_core::gamedata::archive::read_bnd4;
use nr_core::gamedata::regulation::Regulation;
use nr_core::save::container::Container;
use nr_core::save::profile::Profile;

/// AES-256 key of `regulation.bin` (public, from modding tools; see `regulation.rs`).
const KEY: [u8; 32] = [
    0x9A, 0x8E, 0xE9, 0x0C, 0x4C, 0x01, 0xA4, 0x31, 0x68, 0xA1, 0x7D, 0x9D, 0x75, 0xE4, 0xA7, 0xD0,
    0x21, 0x07, 0xEB, 0xCF, 0x43, 0xD5, 0xAC, 0xB0, 0x55, 0x4F, 0x94, 0x16, 0x01, 0xB5, 0x79, 0x18,
];

fn i32_at(b: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(b[at..at + 4].try_into().unwrap())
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

/// Row count stored in the PARAM header.
fn row_count(data: &[u8]) -> usize {
    usize::from(u16::from_le_bytes([data[0x0a], data[0x0b]]))
}

/// `(row id, row bytes)` of a PARAM file (24-byte row table entries at 0x40).
fn rows(data: &[u8]) -> Vec<(i32, &[u8])> {
    let n = row_count(data);
    let at = |i: usize| {
        let o = 0x40 + i * 24;
        let off = i64::from_le_bytes(data[o + 8..o + 16].try_into().unwrap()) as usize;
        (i32_at(data, o), off)
    };
    let stride = if n > 1 { at(1).1 - at(0).1 } else { 0 };
    (0..n)
        .map(|i| {
            let (id, off) = at(i);
            (id, &data[off..off + stride])
        })
        .collect()
}

/// Compact `a-b, c, d-e` rendering of a sorted id list.
fn ranges(ids: &BTreeSet<i32>) -> String {
    let mut out = Vec::new();
    let mut it = ids.iter().copied();
    let Some(mut start) = it.next() else {
        return String::new();
    };
    let mut prev = start;
    for id in it {
        if id != prev + 1 {
            out.push(if start == prev {
                start.to_string()
            } else {
                format!("{start}-{prev}")
            });
            start = id;
        }
        prev = id;
    }
    out.push(if start == prev {
        start.to_string()
    } else {
        format!("{start}-{prev}")
    });
    out.join(", ")
}

/// Whether the effects can be assigned to distinct tables of `tables`
/// (any slot order), `effects[i]` belonging to the table it is assigned to.
fn assignable(effects: &[i32], tables: &[BTreeSet<i32>]) -> bool {
    fn go(effects: &[i32], tables: &[BTreeSet<i32>], used: &mut Vec<bool>) -> bool {
        let Some((first, rest)) = effects.split_first() else {
            return true;
        };
        for (i, t) in tables.iter().enumerate() {
            if !used[i] && t.contains(first) {
                used[i] = true;
                if go(rest, tables, used) {
                    return true;
                }
                used[i] = false;
            }
        }
        false
    }
    go(effects, tables, &mut vec![false; tables.len()])
}

fn main() {
    let dir = PathBuf::from(std::env::var_os("NR_GAME_DIR").expect("set NR_GAME_DIR"));
    let reg = Regulation::open(dir.join("regulation.bin")).expect("regulation.bin");
    let files = param_files(&dir.join("regulation.bin"));
    let file = |n: &str| &files.iter().find(|(k, _)| k == n).expect("param").1;

    // ---- 1. Shape of AttachEffectTableParam -------------------------------
    let raw_table = file("AttachEffectTableParam");
    let raw_rows = rows(raw_table);
    let ids: BTreeSet<i32> = raw_rows.iter().map(|(id, _)| *id).collect();
    println!("== AttachEffectTableParam");
    println!(
        "header row count {}, row-table entries {}, decoded rows {}, distinct ids {}",
        row_count(raw_table),
        raw_rows.len(),
        reg.effect_table_rows().count(),
        ids.len()
    );
    let sizes: BTreeMap<usize, usize> = ids.iter().fold(BTreeMap::new(), |mut m, id| {
        *m.entry(reg.effect_table(*id).len()).or_default() += 1;
        m
    });
    println!("tables by row count (rows -> tables): {sizes:?}");
    let sorted = raw_rows.windows(2).all(|w| w[0].0 <= w[1].0);
    println!("row ids ascending in file order: {sorted}");
    let mut families: BTreeMap<i32, (usize, usize, usize, usize)> = BTreeMap::new();
    for r in reg.effect_table_rows() {
        let f = if r.id < 100_000 { 0 } else { r.id / 1_000_000 };
        let e = families.entry(f).or_default();
        e.0 += 1;
        e.1 += usize::from(r.chance_weight == 0);
        e.2 += usize::from(r.chance_weight_dlc >= 0);
        e.3 += usize::from(r.attach_effect_id == 6_647_100);
    }
    println!("family (id/1e6, 0 = id<100000): rows, weight==0, dlc weight>=0, effect 6647100");
    for (f, (n, z, d, p)) in &families {
        println!("  {f:>4}: {n:>6} {z:>6} {d:>6} {p:>6}");
    }
    let distinct_weights: BTreeSet<u16> =
        reg.effect_table_rows().map(|r| r.chance_weight).collect();
    println!("distinct chanceWeight values: {distinct_weights:?}");
    let dup_effect = ids.iter().filter(|id| {
        let t = reg.effect_table(**id);
        let set: BTreeSet<i32> = t.iter().map(|r| r.attach_effect_id).collect();
        set.len() < t.len()
    });
    println!("tables listing one effect twice: {}", dup_effect.count());

    // Rows naming an effect that has no AttachEffectParam row.
    let dangling: Vec<_> = reg
        .effect_table_rows()
        .filter(|r| r.attach_effect_id >= 0 && reg.effect(r.attach_effect_id).is_none())
        .collect();
    let dangling_ids: BTreeSet<i32> = dangling.iter().map(|r| r.attach_effect_id).collect();
    let dangling_tables: BTreeSet<i32> = dangling.iter().map(|r| r.id).collect();
    let used_tables: BTreeSet<i32> = reg
        .relics()
        .flat_map(|r| r.effect_tables.into_iter().chain(r.curse_tables))
        .collect();
    println!(
        "rows whose attachEffectId has no AttachEffectParam row: {} (distinct effect ids {}, with chanceWeight > 0: {}, in tables referenced by a relic type: {}, negative effect ids: {})",
        dangling.len(),
        dangling_ids.len(),
        dangling.iter().filter(|r| r.chance_weight > 0).count(),
        dangling
            .iter()
            .filter(|r| used_tables.contains(&r.id))
            .count(),
        reg.effect_table_rows()
            .filter(|r| r.attach_effect_id < 0)
            .count()
    );
    println!(
        "  dangling effect ids {:?}; tables [{}]",
        dangling_ids.iter().take(12).collect::<Vec<_>>(),
        ranges(&dangling_tables)
    );
    let rollable: BTreeSet<i32> = reg
        .effect_table_rows()
        .filter(|r| used_tables.contains(&r.id))
        .map(|r| r.attach_effect_id)
        .collect();
    let rollable_all: BTreeSet<i32> = reg
        .effect_table_rows()
        .map(|r| r.attach_effect_id)
        .collect();
    println!(
        "distinct effects in tables referenced by relic types {}, in any table {} (AttachEffectParam rows {})",
        rollable.len(),
        rollable_all.len(),
        reg.effects().count()
    );
    println!(
        "  of the effects in any table, existing in AttachEffectParam: {}",
        rollable_all
            .iter()
            .filter(|e| reg.effect(**e).is_some())
            .count()
    );

    // ---- 2. Relic references without a table ------------------------------
    let antique = file("EquipParamAntique");
    let salable: BTreeMap<i32, bool> = rows(antique)
        .into_iter()
        .map(|(id, b)| (id, b[6] != 0))
        .collect();
    let (mut refs, mut orphan_refs, mut curse_refs, mut curse_orphans) = (0, 0, 0, 0);
    let mut by_table: BTreeMap<i32, Vec<(i32, usize)>> = BTreeMap::new();
    for r in reg.relics() {
        for (slot, t) in r.effect_tables.into_iter().enumerate() {
            if t < 0 {
                continue;
            }
            refs += 1;
            if reg.effect_table(t).is_empty() {
                orphan_refs += 1;
                by_table.entry(t).or_default().push((r.id, slot));
            }
        }
        for t in r.curse_tables.into_iter().filter(|t| *t >= 0) {
            curse_refs += 1;
            curse_orphans += usize::from(reg.effect_table(t).is_empty());
        }
    }
    println!(
        "\n== relic types (EquipParamAntique): {}",
        reg.relics().count()
    );
    println!(
        "effect-table references {refs}, without a table {orphan_refs}; curse references {curse_refs}, without a table {curse_orphans}"
    );
    let all_effect_tables: BTreeSet<i32> = reg
        .relics()
        .flat_map(|r| r.effect_tables)
        .filter(|t| *t >= 0)
        .collect();
    println!(
        "distinct effect tables referenced {}, of which without rows {}",
        all_effect_tables.len(),
        by_table.len()
    );
    let by_eff: BTreeMap<i32, Vec<i32>> =
        reg.effect_table_rows().fold(BTreeMap::new(), |mut m, r| {
            m.entry(r.attach_effect_id).or_default().push(r.id);
            m
        });
    for (t, users) in &by_table {
        let types: BTreeSet<i32> = users.iter().map(|(id, _)| *id).collect();
        let relic = |id: i32| reg.relic(id).unwrap();
        let colors: BTreeSet<u8> = types.iter().map(|i| relic(*i).color).collect();
        let deep: BTreeSet<bool> = types.iter().map(|i| relic(*i).is_deep).collect();
        let sal: BTreeSet<bool> = types.iter().map(|i| salable[i]).collect();
        let slots: BTreeSet<usize> = users.iter().map(|(_, s)| *s).collect();
        let sole = types
            .iter()
            .filter(|i| {
                relic(**i)
                    .effect_tables
                    .iter()
                    .all(|x| *x < 0 || reg.effect_table(*x).is_empty())
            })
            .count();
        println!(
            "table {t}: {} refs in {} relic types [{}]; colours {colors:?} deep {deep:?} isSalable {sal:?} slots {slots:?}; types whose every table is missing: {sole}",
            users.len(),
            types.len(),
            ranges(&types)
        );
        let t_u = *t;
        println!(
            "    AttachEffectParam row {t_u}: {}; as an effect id of the same number minus 700000000: {}; rows with that effect in any table: {:?}; table ids within +-100: {:?}",
            reg.effect(t_u).is_some(),
            reg.effect(t_u - 700_000_000).is_some(),
            by_eff
                .get(&(t_u - 700_000_000))
                .map(|v| &v[..v.len().min(6)]),
            ids.range(t_u - 100..=t_u + 100).collect::<Vec<_>>()
        );
    }
    // Relic types that are fully "table 1" (the 20000..30xxx block).
    let fully_missing: Vec<i32> = reg
        .relics()
        .filter(|r| {
            r.effect_tables.iter().any(|t| *t >= 0)
                && r.effect_tables
                    .iter()
                    .all(|t| *t < 0 || reg.effect_table(*t).is_empty())
        })
        .map(|r| r.id)
        .collect();
    let some_missing: Vec<i32> = reg
        .relics()
        .filter(|r| {
            r.effect_tables
                .iter()
                .any(|t| *t >= 0 && reg.effect_table(*t).is_empty())
                && r.effect_tables
                    .iter()
                    .any(|t| *t >= 0 && !reg.effect_table(*t).is_empty())
        })
        .map(|r| r.id)
        .collect();
    println!(
        "relic types with every effect table missing: {} [{}]; with some but not all missing: {} {:?}",
        fully_missing.len(),
        ranges(&fully_missing.iter().copied().collect()),
        some_missing.len(),
        some_missing
    );
    let empty_types: Vec<i32> = reg
        .relics()
        .filter(|r| r.effect_tables.iter().all(|t| *t < 0))
        .map(|r| r.id)
        .collect();
    println!(
        "relic types with no effect table at all: {} [{}]",
        empty_types.len(),
        ranges(&empty_types.iter().copied().collect())
    );
    let sal_all: BTreeMap<bool, usize> = reg.relics().fold(BTreeMap::new(), |mut m, r| {
        *m.entry(salable[&r.id]).or_default() += 1;
        m
    });
    let sal_missing: BTreeMap<bool, usize> =
        fully_missing.iter().fold(BTreeMap::new(), |mut m, id| {
            *m.entry(salable[id]).or_default() += 1;
            m
        });
    println!(
        "isSalable over all relic types {sal_all:?}, over fully-missing types {sal_missing:?}"
    );

    // ---- 3. Scan every param for the orphan ids ---------------------------
    println!("\n== other params holding an orphan table id (4-byte aligned scan of row data)");
    let orphan_ids: BTreeSet<i32> = by_table.keys().copied().filter(|t| *t > 1).collect();
    for (name, data) in &files {
        if data.len() < 0x40 {
            continue;
        }
        let mut hits: BTreeMap<i32, usize> = BTreeMap::new();
        let mut where_: BTreeSet<(i32, usize)> = BTreeSet::new();
        for (rid, b) in &rows(data) {
            if orphan_ids.contains(rid) {
                *hits.entry(*rid).or_default() += 1;
                where_.insert((*rid, usize::MAX));
            }
            for (i, w) in b.chunks_exact(4).enumerate() {
                let v = i32::from_le_bytes(w.try_into().unwrap());
                if orphan_ids.contains(&v) {
                    *hits.entry(v).or_default() += 1;
                    where_.insert((*rid, i * 4));
                }
            }
        }
        if !hits.is_empty() {
            let sample: Vec<_> = where_.iter().take(6).collect();
            println!(
                "  {name}: {hits:?}; (row id, byte offset in row; MAX = the row id itself) {sample:?}"
            );
        }
    }
    // The ids 41000000x also occur as item ids in the drop params: which item category?
    let mut cats: BTreeMap<(&str, i32), BTreeSet<i32>> = BTreeMap::new();
    for (name, id_off, cat_off, slots) in
        [("ItemTableParam", 8, 4, 1), ("ItemLotParam_map", 0, 32, 8)]
    {
        for (_, b) in rows(file(name)) {
            for k in 0..slots {
                let id = i32_at(b, id_off + 4 * k);
                if orphan_ids.contains(&id) {
                    cats.entry((name, id))
                        .or_default()
                        .insert(i32_at(b, cat_off + 4 * k));
                }
            }
        }
    }
    println!("  item category of those drop references: {cats:?}");
    for (id, b) in rows(file("ItemTableParam")) {
        if (410_000_001..=410_000_003).contains(&id) {
            println!(
                "  ItemTableParam {id}: itemCategory {} itemId {} chanceWeight {}",
                i32_at(b, 4),
                i32_at(b, 8),
                u16::from_le_bytes([b[12], b[13]])
            );
        }
    }
    for name in ["ItemTableParam", "ItemLotParam_map"] {
        let near: Vec<i32> = rows(file(name))
            .into_iter()
            .map(|(id, _)| id)
            .filter(|id| (410_000_000..410_001_000).contains(id))
            .collect();
        println!("  {name} rows with id in 410000000..410001000: {near:?}");
    }
    // Are the relic types without tables dropped anywhere (item category 5)?
    let mut dropped: BTreeMap<String, BTreeSet<i32>> = BTreeMap::new();
    for (name, data) in &files {
        let (id_off, cat_off, slots) = if name.starts_with("ItemLotParam") {
            (0, 32, 8)
        } else if name == "ItemTableParam" {
            (8, 4, 1)
        } else {
            continue;
        };
        for (_, b) in rows(data) {
            for k in 0..slots {
                if i32_at(b, cat_off + 4 * k) == 5 {
                    dropped
                        .entry(name.clone())
                        .or_default()
                        .insert(i32_at(b, id_off + 4 * k));
                }
            }
        }
    }
    let missing_types: BTreeSet<i32> = fully_missing.iter().copied().collect();
    let all_types: BTreeSet<i32> = reg.relics().map(|r| r.id).collect();
    for (name, set) in &dropped {
        let with_tables = all_types
            .difference(&missing_types)
            .filter(|i| set.contains(i))
            .count();
        let missing_hit: BTreeSet<i32> = missing_types.intersection(set).copied().collect();
        println!(
            "  {name}: {} distinct relic types dropped; of {} types with tables {with_tables}; of the {} types without tables {} [{}]",
            set.len(),
            all_types.len() - missing_types.len(),
            missing_types.len(),
            missing_hit.len(),
            ranges(&missing_hit)
        );
    }
    let t1_in: Vec<&str> = files
        .iter()
        .filter(|(_, d)| d.len() >= 0x40)
        .filter(|(n, _)| n.contains("Antique") || n.contains("AttachEffect"))
        .map(|(n, _)| n.as_str())
        .collect();
    println!("  (params with Antique / AttachEffect in the name: {t1_in:?})");

    // ---- 4. Saves ---------------------------------------------------------
    for path in std::env::args().skip(1) {
        let container =
            Container::from_bytes(std::fs::read(&path).expect("save")).expect("container");
        println!("\n== save {path}");
        for entry in 0..container.len() {
            let Ok(profile) = Profile::parse(container.entry(entry).unwrap()) else {
                continue;
            };
            let (mut relics, mut unknown_type, mut orphan_type, mut no_effect_table) = (0, 0, 0, 0);
            let (mut slots, mut slot_exact, mut all_ok, mut relic_checked, mut weighted_ok) =
                (0, 0, 0, 0, 0);
            let mut mismatches: Vec<(u32, u32, Vec<u32>)> = Vec::new();
            let (mut curse_slots, mut curse_ok) = (0, 0);
            let mut orphan_owned: BTreeMap<u32, usize> = BTreeMap::new();
            let mut mismatch_types: BTreeSet<i32> = BTreeSet::new();
            for r in &profile.relics {
                relics += 1;
                let Some(t) = reg.relic(r.real_item_id as i32) else {
                    unknown_type += 1;
                    continue;
                };
                if t.effect_tables.iter().all(|x| *x < 0) {
                    no_effect_table += 1;
                }
                let tables: Vec<BTreeSet<i32>> = t
                    .effect_tables
                    .iter()
                    .filter(|x| **x >= 0)
                    .map(|x| {
                        reg.effect_table(*x)
                            .iter()
                            .map(|row| row.attach_effect_id)
                            .collect()
                    })
                    .collect();
                if t.effect_tables
                    .iter()
                    .any(|x| *x >= 0 && reg.effect_table(*x).is_empty())
                {
                    orphan_type += 1;
                    *orphan_owned.entry(r.real_item_id).or_default() += 1;
                    continue;
                }
                let stored: Vec<i32> = r.effects.iter().flatten().map(|e| *e as i32).collect();
                relic_checked += 1;
                for (slot, e) in r.effects.iter().enumerate() {
                    let Some(e) = e else { continue };
                    slots += 1;
                    let own = t.effect_tables[slot];
                    slot_exact += usize::from(
                        own >= 0
                            && reg
                                .effect_table(own)
                                .iter()
                                .any(|row| row.attach_effect_id == *e as i32),
                    );
                }
                let positive: Vec<BTreeSet<i32>> = t
                    .effect_tables
                    .iter()
                    .filter(|x| **x >= 0)
                    .map(|x| {
                        reg.effect_table(*x)
                            .iter()
                            .filter(|row| row.chance_weight > 0)
                            .map(|row| row.attach_effect_id)
                            .collect()
                    })
                    .collect();
                weighted_ok += usize::from(assignable(&stored, &positive));
                if assignable(&stored, &tables) {
                    all_ok += 1;
                } else {
                    mismatch_types.insert(t.id);
                    if mismatches.len() < 12 {
                        mismatches.push((
                            r.ga_handle,
                            r.real_item_id,
                            stored.iter().map(|e| *e as u32).collect(),
                        ));
                    }
                }
                for (slot, c) in r.curses.iter().enumerate() {
                    let Some(c) = c else { continue };
                    curse_slots += 1;
                    let own = t.curse_tables[slot];
                    curse_ok += usize::from(t.curse_tables.iter().any(|x| {
                        *x >= 0
                            && reg
                                .effect_table(*x)
                                .iter()
                                .any(|row| row.attach_effect_id == *c as i32)
                    }));
                    let _ = own;
                }
            }
            println!(
                "profile {entry}: {relics} relics; unknown type {unknown_type}; type with no effect table {no_effect_table}; type with a missing table {orphan_type} {orphan_owned:?}"
            );
            println!(
                "    checked {relic_checked} relics ({slots} effects): effect found in the table of its own slot {slot_exact}/{slots}; effects assignable to distinct tables of the type (any order) {all_ok}/{relic_checked}, using only rows with chanceWeight > 0 {weighted_ok}/{relic_checked}; curses in a curse table of the type {curse_ok}/{curse_slots}"
            );
            if !mismatches.is_empty() {
                println!(
                    "    mismatching relic types {mismatch_types:?}; examples (handle, type, stored effects): {mismatches:?}"
                );
            }
        }
    }
}
