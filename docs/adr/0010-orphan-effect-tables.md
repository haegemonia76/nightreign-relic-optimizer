# Relic effect tables without rows: dangling data, plus a decoding bug in the table lookup

Status: accepted. Findings are marked VERIFIED (measured with `core/examples/orphan_tables_report.rs` on the player's install and saves), INFERRED (consistent evidence, no direct proof) or UNKNOWN.

## Question

Issue #19: 151 of the 2379 effect-table references of `EquipParamAntique` had no `AttachEffectTableParam` row (noted on issue #4). Is that dangling data, or a lookup rule that `regulation.rs` misses?

## Decision

1. **Both, in a way.** A real decoding bug was found while investigating: `AttachEffectTableParam` row IDs are not unique. A *table* is the set of rows that share one ID. `Regulation` kept one row per ID (the last), so 22088 rows were decoded as 1081. The decoder now keeps every row: `Regulation::effect_table(id) -> &[EffectTableRow]` replaces `effect_table_row(id)`, and `effect_table_rows()` yields all 22088 rows.
2. The 151 references were never caused by that bug. They are real and unchanged: 6 distinct table IDs have no row at all, and all are referenced only by relic types that cannot be obtained (no drop, none owned) or that carry sentinel or leftover IDs. They are dangling or unused data, not a rule we miss.
3. The optimiser and the weight profiles do not change. Candidates are the relics in the save, each carrying its `AttachEffectParam` IDs; effect tables never enter the scoring or the candidate set.

## Evidence

Reference install (game 1.03.x as installed by the maintainer), `NR0000.sl2` (531 relics) and a copy of the live `NR0000.co2` (565 relics), profile 0 in both. Counts come from `NR_GAME_DIR=... cargo run -p nr-core --example orphan_tables_report -- <save>...`.

### How the table is keyed

| # | Finding | Status | Evidence |
|---|---------|--------|----------|
| 1 | `AttachEffectTableParam` has 22088 rows but only 1081 distinct row IDs; a table is all rows with the same ID | VERIFIED | PARAM header row count 22088 = row-table entries; 972 tables have 1 row, 109 have 4-472 rows (e.g. 33 tables of 361 rows); rows are ascending by ID in the file |
| 2 | The paramdef has no table-ID field: `attachEffectId`, `chanceWeight`, `chanceWeight_dlc` only, so the row ID is the table ID | VERIFIED | Smithbox `PARAM/NR/Defs/AttachEffectTableParam.xml` and `Param Meta/AttachEffectTableParam.xml` (`attachEffectId Refs="AttachEffectParam"`); `EquipParamAntique.xml` meta marks `attachEffectTableId_1..3` and `_curse1..3` as `Refs="AttachEffectTableParam"` |
| 3 | Exact-ID lookup is enough: no range rule `[T .. T+N]` is needed to explain the saves | VERIFIED (sufficiency), INFERRED (no other rule exists) | every owned relic's effects are found in the tables named by its type under exact-ID lookup (row 7 below); of the 6 IDs without rows only `707033300` has neighbours, 100 apart |
| 4 | Pool tables are `1000000..1009002` (30 tables: 10 sets x `x000/x001/x002`, 361 rows each, 2130 of the 10830 rows with `chanceWeight` 0 and 3000 with `chanceWeight_dlc >= 0`), `100/200/300` and `110/210/310`, `2000000/2100000/2200000`, `501xxxxxx`, `505xxxxxx`; the tables `6xxxxxx`, `707xxxxxx`, `808xxxxxx` hold one row (one effect) per table (the fixed-effect relics) | VERIFIED | row counts per ID family in the report |
| 5 | The effect order stored in a save does not follow the slot order of the type. The effects of a relic are a permutation of one draw per table | VERIFIED (data), INFERRED (mechanism: rolled per table, then sorted) | only 1469/1513 (`.sl2`) and 1555/1594 (`.co2`) stored effects lie in the table of their own slot, but 531/531 and 565/565 relics have their effects assignable to distinct tables of their type in some order; the same reading is in community notes ([FearLess relic editor thread](https://fearlessrevolution.com/viewtopic.php?t=35266&start=45): "effects are sorted when placed into the slots", tables `x000`/`x001`/`x002` for 1/2/3-effect relics) |
| 6 | Table membership is not restricted by `chanceWeight`: 523/531 and 551/565 relics fit using only rows with weight above 0; the others use weight-0 rows (fixed relics from tables whose weights are 0) | VERIFIED (counts), INFERRED (cause) | report, "using only rows with chanceWeight > 0" |
| 7 | Cross-check with the saves: every owned relic (531 + 565) has its effects inside the tables of its relic type; every curse (1 + 13) is in one of the type's curse tables; 0 mismatches, 0 owned relics of a type with a missing table | VERIFIED | report, profile 0 of each save |

### The 151 references

Six distinct IDs, referenced by 77 relic types out of 1397 (`EquipParamAntique`); no type has only some of its tables missing (every type with a missing table has all its effect tables missing). Curse references (240) all resolve.

| Table ID | Refs | Relic types | Properties | What it is |
|----------|------|-------------|------------|------------|
| `1` | 144 | 72 types: 20000-20035 and 30000-30035, tables `[1,1,1]`-style, colours 0-3, `isDeepRelic` 0, `isSalable` 0 | no row, no neighbours (nearest IDs `0` and `100`) | INFERRED: a sentinel for "effects are granted, not rolled". The 72 types are a fixed block (2 x 36) and are not dropped (below) and not owned in either save |
| `410000001`, `410000002`, `410000003` | 1 + 1 + 3 | relic types 4, 5, 6 (colour 0, `isSalable` 1) | the same IDs are `ItemTableParam` rows (weapon tables, `itemCategory` 6: 1, 2 and 4 items) | INFERRED: leftover IDs of another table system copied into three placeholder types (unnamed `Antique` rows in the Smithbox row names); never dropped, never owned |
| `707033300` | 1 | relic type 7033300 | neighbouring table IDs `707033200` and `707033400` exist, `AttachEffectParam` row `7033300` does not exist, no table anywhere names that effect | INFERRED: the table of a removed or unreleased effect; type has no name in the Smithbox row names |
| `707999999` | 1 | relic type 7999999 | no neighbours, `AttachEffectParam` row `7999999` does not exist | INFERRED: test or placeholder entry (type ID and table ID follow the pattern "type = 7000000 + effect, table = 700000000 + effect") |

| # | Finding | Status | Evidence |
|---|---------|--------|----------|
| 8 | None of the 77 types without tables is a drop: 0 of them appear with `itemCategory` 5 in `ItemLotParam_map` (27 relic types dropped), `ItemTableParam` (659 relic types dropped) or any other `ItemLotParam*` | VERIFIED for these params | report, "dropped" lines |
| 9 | None of the 77 types is owned in the reference saves | VERIFIED (2 saves) | `type with a missing table 0` |
| 10 | The table IDs `410000001..3` occur in no param other than `EquipParamAntique` (as relic table fields) and `ItemTableParam`/`ItemLotParam_map` (as item table IDs, category 7) | VERIFIED | scan of every param, 4-byte aligned |
| 11 | How the game gives effects to the 72 `1` types (a separate mechanism, fixed effects on the item) | UNKNOWN | no param link found; shops, quests and scripted grants not checked |
| 12 | Whether the 72 types are released content | UNKNOWN | the Smithbox row names carry a name for them; no drop and no owned copy in the two saves |

### Other dangling data in the table param

| # | Finding | Status | Evidence |
|---|---------|--------|----------|
| 13 | 94 of 22088 rows name an `attachEffectId` that has no `AttachEffectParam` row (46 distinct IDs, 70 rows with `chanceWeight` above 0); 24 of them lie in tables that relic types reference; 2 rows have a negative effect ID | VERIFIED | report. A roll of such a row yields no effect; none occurs on an owned relic (row 7) |
| 14 | 897 of 2079 `AttachEffectParam` rows appear in some table (944 distinct effect IDs in tables, 47 of them without an `AttachEffectParam` row: 46 positive and -1); the figure in ADR 0006 (896) came from the last-row-per-ID decoding and is 897 with all rows | VERIFIED | `stacking_report`: "897 rollable on relics" |

## Consequences

- `Regulation::effect_table` and `effect_table_rows` are the supported access to the table param; `effect_table_row` is gone. No caller outside `regulation.rs` used the single-row lookup. Examples (`stacking_report`, `seed_weights`, `off_hero_report`) only iterate all rows and were wrongly limited to one row per ID before; their rollable sets are now complete.
- The optimiser ignores effect tables on purpose (candidates are owned relics; effects are read from the save). Nothing here changes scoring, weights or the stacking rules. If a later feature needs "what could this relic type roll" (for example to suggest rerolls), `effect_table(T).iter().filter(|r| r.chance_weight > 0)` is the pool and the 6 empty IDs above are the only types without one.
- A save may carry relics of a type whose tables are missing (the optimiser must keep treating its stored effects as the truth). No such relic exists in the reference saves.

## Sources

- Game data: `regulation.bin` of the reference install (`AttachEffectTableParam`, `EquipParamAntique`, `AttachEffectParam`, `ItemTableParam`, `ItemLotParam*`); the saves above.
- Field layouts and `Refs` metadata: Smithbox `src/Smithbox.Data/Assets/PARAM/NR/Defs` and `Param Meta` (`AttachEffectTableParam`, `EquipParamAntique`, `ItemTableParam`, `ItemLotParam`) at <https://github.com/vawser/Smithbox>.
- Community notes on rolling (tables per set, one table per effect slot, weights relative): <https://fearlessrevolution.com/viewtopic.php?t=35266&start=45>.
