# Hero-restricted effects on relics: the relic is equippable, the effect is inert

Status: accepted. Findings are marked VERIFIED (measured on the player's install and saves with `core/examples/off_hero_report.rs`), INFERRED (consistent evidence, no direct proof) or UNKNOWN. The in-game test that settles the INFERRED parts is at the end.

## Question

5 of the 81 relic slots in the maintainer's vessels hold a relic with an effect that `AttachEffectParam.allow<Hero>` does not allow for the hero it is equipped on (issue #16). The optimiser used to drop every relic carrying such an effect. Does the game allow equipping them (effect inert), or are those loadouts stale?

## Decision

1. `EffectParam::allows_hero` gates the **effect**, not the equipping. A relic with an effect or curse the hero may not use stays a candidate.
2. Such an effect is **inert**: score `0`, no stacking group, flagged `inert` on `ScoredEffect` and `EffectContribution`. The relic's other effects count normally.
3. `Optimiser::with_allow_inert_effects(bool)` (default `true`) selects the rule; `false` restores the strict one (relic dropped).
4. The build JSON consumer should expose `effects[].inert` (`EffectContribution::inert`) so the UI can mark the dimmed effect.

## Evidence

All counts: reference install, `NR0000.sl2` (531 relics, profile 0) and a copy of the live `NR0000.co2` (565 relics); both agree on every finding below.

| # | Finding | Status | Evidence |
| --- | --- | --- | --- |
| 1 | `allow<Hero>` bits are ten 1-bit fields of `AttachEffectParam` (offset after `displayPercentageSymbol`), no other semantics in the paramdef | VERIFIED | Smithbox `Defs/AttachEffectParam.xml` (`allowWylder:1` .. `allowUndertaker:1`); no `Param Meta` description exists for them. |
| 2 | 1961 of 2079 effects allow all 10 heroes; 92 allow exactly one hero (the "Character-exclusive" effects); 26 allow 2-9 heroes; none allows zero | VERIFIED | `off_hero_report`: allowed-hero histogram `{1: 92, 2: 2, 3: 2, 4: 1, 5: 1, 6: 2, 7: 4, 8: 7, 9: 7, 10: 1961}`. Rollable effects (in `AttachEffectTableParam`): same 92 / 26, 779 for all heroes. |
| 3 | Relic rolls do not look at the hero. The effect tables of 821 of 1397 relic types can roll a hero-restricted effect, and 241 of 531 owned relics (259 of 565) carry a single-hero effect | VERIFIED | `off_hero_report` (table membership; owned relic effects). So the flags cannot be a pool gate for rolling: a hero gets relics it can never use fully. |
| 4 | An owned relic is off-hero for about 46 % of (relic, hero) pairs (2417/5310 sl2, 2582/5650 co2) | VERIFIED | `off_hero_report`. |
| 5 | The player equips off-hero relics rarely: 5 of 76 unique (hero, relic) pairs (6.6 %) on the sl2, 5 of 80 (6.2 %) on the co2, against 46 % in the pool | VERIFIED | Same tool. Expect ~35 off-hero pairs if the flag were ignored; the player avoids them, as the game's UI invites by dimming them (finding 8), and kept 5 on purpose or by accident. |
| 6 | The 5 slots are in 4 vessels of 4 heroes, and 3 of them are in the hero's **current** vessel (`cur_vessel_id`: the live loadout, not a stored alternative): hero 1 relic `0xc08001a8` (type 2003022, effect 6641000 allowed for hero 2), hero 2 `0xc08000c9` (1005012, 7034600 -> hero 3), hero 10 `0xc0800229` (1009302, 7123600 -> heroes 4, 8, 9); the other two are in the shared vessel 19000 on hero 3: `0xc0800094` (1000212, 7220000 -> hero 6) and `0xc08000d5` (1004221, 7012000 -> hero 2) | VERIFIED | `off_hero_report`. All 5 handles exist in the inventory; nothing is equipped that is not owned (0 missing of 90 / 96 equipped slots). The 9 saved presets hold none (0 of 9; a preset is created through the in-game preset UI). |
| 7 | These loadouts are not stale in the sense "the relic changed after equipping": a relic's effects are fixed when it is generated, there is no re-roll in the save format (the relic item state stores effect ids once), and the handles resolve | INFERRED | A staleness story needs a game patch that changed an `allow<Hero>` flag after equipping; the data cannot exclude it (UNKNOWN). The in-game test below settles the equip question regardless. |
| 8 | The game documents the behaviour: "If a Nightfarer's relic contains an incompatible ability, that ability will be dimmed out." Relics are equipped regardless; clashing abilities (same starting-armament affinity / skill) are the only red-exclamation case, and the left-most relic wins | INFERRED (wiki, no screenshot test) | [Nightreign:Relics, wiki.gg](https://eldenring.wiki.gg/wiki/Nightreign:Relics) intro; its effect table has a per-effect "Character compatibility" column ([Relic Effects](https://eldenring.wiki.gg/wiki/Nightreign:Effects/Relic_Effects)) and the roll rules allow "one ability from the Character-exclusive category" on any random relic. |
| 9 | `AttachEffectFilterParam` / `...CategoryParam` / `...SubCategoryParam` carry no hero fields (search-UI filters only) | VERIFIED | ADR 0006 row 11. |
| 10 | No owned curse is hero-restricted (0 of the owned curses in both saves), so only effects go inert in practice; a restricted curse would also be inert (score `0`, not a penalty) | VERIFIED | `off_hero_report`: "owned curses restricted to some heroes: 0". |
| 11 | Whether an inert effect really has no in-game effect (INFERRED from "dimmed out") and whether it still occupies a stacking / exclusivity slot | UNKNOWN | See the in-game test. The optimiser ignores the group of an inert effect (it scores `0` anyway, so it can only under-count, never hide a positive score). |

## Cost of the strict rule (and effect of relaxing)

Candidate pool per hero (damage objective, weights `base.toml`, value 1) and best score, strict -> relaxed, on `NR0000.sl2` (531 relics). Strict numbers equal ADR 0006. "inert in best" = relics of the best build with at least one inert effect.

| Hero | candidates | Damage | Survivability | Support |
| --- | --- | --- | --- | --- |
| Wylder | 315 -> 531 | 7.95 -> 8.04 (1) | 8.30 -> 8.30 | 7.13 -> 7.20 (1) |
| Guardian | 317 -> 531 | 5.87 -> 5.89 (1) | 9.29 -> 9.29 | 8.14 -> 8.14 |
| Ironeye | 268 -> 531 | 8.46 -> 8.46 | 6.80 -> 7.29 (2) | 6.92 -> 7.00 (1) |
| Duchess | 304 -> 531 | 7.14 -> 7.37 (2) | 7.60 -> 7.89 (1) | 6.66 -> 6.88 (3) |
| Raider | 285 -> 531 | 8.33 -> 8.36 (1) | 8.91 -> 8.91 | 6.40 -> 6.45 (1) |
| Revenant | 282 -> 531 | 6.89 -> 7.19 (1) | 7.53 -> 8.13 (1) | 7.32 -> 7.62 (1) |
| Recluse | 236 -> 531 | 8.65 -> 8.65 | 6.82 -> 7.37 (2) | 6.60 -> 6.65 (1) |
| Executor | 306 -> 531 | 6.83 -> 7.08 (1) | 8.34 -> 8.93 (1) | 6.12 -> 6.44 (1) |
| Scholar | 298 -> 531 | 6.17 -> 6.17 | 7.09 -> 7.59 (2) | 8.02 -> 8.45 (1) |
| Undertaker | 282 -> 531 | 6.24 -> 6.35 (1) | 7.57 -> 8.16 (1) | 7.36 -> 7.36 |

The co2 gives the same pattern (for example Ironeye survivability 6.80 -> 7.29, Scholar support 8.02 -> 8.90). Relaxing never lowers a score (`real_data_strict_against_inert_allowed`). The pool grows from 40-60 % of the relics to all of them because every relic carries an effect some hero may not use or none does: the loss from strictness is real, up to +9 % on a score and in 24 of 30 cells a different build.

## Why relax by default

- The only way the relaxed rule proposes something useless is if the game refuses to equip such a relic. 5 live loadouts (3 in current vessels) say it does not.
- If the inert effect is in fact active, the tool under-counts; if it is inert, the count is exact. The score never over-states.
- The score of a proposed build only counts the relic's usable effects, so a relic is never picked for an effect it cannot use. A relic whose effects are all inert scores `0` and, as before for any zero-score relic, may only fill a slot on the tie-break.
- The strict rule discarded the best relic for the hero whenever one of three effects belonged to another hero.

`with_allow_inert_effects(false)` remains for a maintainer whose in-game test (below) shows that the effect or the equip is refused.

## In-game test

Use a hero and a relic from the list in finding 6, for example hero 1 (Wylder) with relic type 2003022 (handle `0xc08001a8`, carries effect 6641000 of hero 2):

1. Pick a vessel and unequip all relics; open the hero's status screen and note the stats the relic's other effects change (attribute, max HP/FP/stamina, attack rating).
2. Equip only that relic. Check: (a) the game lets you equip it (no refusal message); (b) the effect text for 6641000 is shown dimmed or greyed; (c) the status screen changes by exactly the other effects of the relic, not by the dimmed one.
3. For an effect with a measurable stat (e.g. a +N attribute, a damage negation) take a relic whose off-hero effect is a stat and compare the stats screen with the relic equipped and removed: a dimmed effect must add nothing.
4. Equip the same relic on the hero the effect is allowed for (hero 2 for 6641000) and confirm the effect is now undimmed and applies.
5. Reload the game, check the loadout is still saved as equipped (the live save shows 3 such slots persisted in current vessels).

If (a) fails or (b) shows the effect as active, switch the default with `with_allow_inert_effects(false)`.

## Consequences

- `ScoredEffect` and `EffectContribution` gain the field `inert` (public struct literals in `app` tests must set it; the build JSON should emit `effects[].inert`).
- Default behaviour changes: the pool is every owned relic whose params resolve. Scores in ADR 0006's table are the strict numbers; the new ones are above.
- `core/examples/off_hero_report.rs` reproduces every number; run `NR_GAME_DIR=".../Game" cargo run --release -p nr-core --example off_hero_report -- NR0000.sl2 [copy-of-NR0000.co2]`. It reads only.
