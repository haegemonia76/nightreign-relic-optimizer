# Effect stacking: exclusivity counts once, character effects and counters count once, everything else adds

Status: accepted. Rules below are marked VERIFIED (read from the player's install or a measurement in this repo), INFERRED (consistent evidence, no direct proof) or UNKNOWN (no usable evidence; the model keeps its conservative default and the in-game test that would settle it is in the checklist).

## Decision

The optimiser (`core/src/optimise.rs`, `StackGroup::of`) scores a build with these rules:

1. Effects with the same `exclusivityId` (>= 0): only the best-scoring one counts. This includes a second copy of the same effect, because 27 of the 29 groups hold a single effect.
2. Otherwise, an effect that is restricted to exactly one hero (the `allow<Hero>` flags) or that has a `permanentSpEffectId` (> 0) counts once per effect id. A second copy adds nothing, a different tier (another effect id) adds.
3. Everything else adds up, including identical effect ids on several relics.
4. A score `<= 0` (curses, negative weights) always counts in full.
5. `compatibilityId` and `isStrongestEffect` are not stacking rules and are no longer used. The former rule "only the strongest effect of a compatibility group counts" is removed. `isLowerValueStronger` stays unused by the optimiser (it only tells which direction of a value is better; see `gamedata/speffect.rs`).

Effect of the change on the reference save (best build score per hero and objective, default weights, value 1 per effect; before -> after, measured with `cargo test --release -p nr-core optimise::tests::real_data_all_heroes -- --nocapture`). Removing the strongest rule alone changes no score on this save; every difference comes from rule 2 (duplicate character-exclusive or counter effects). Support scores are unchanged for all ten heroes.

| Hero | damage | survivability |
| --- | --- | --- |
| Wylder | 8.77 -> 7.95 | 8.74 -> 8.30 |
| Guardian | 5.87 (same) | 9.94 -> 9.29 |
| Ironeye | 9.07 -> 8.46 | 7.62 -> 6.80 |
| Duchess | 7.18 -> 7.14 | 7.78 -> 7.60 |
| Raider | 8.33 (same) | 9.23 -> 8.91 |
| Revenant | 6.89 (same) | 7.73 -> 7.53 |
| Recluse | 8.65 (same) | 7.35 -> 6.82 |
| Executor | 6.83 (same) | 8.51 -> 8.34 |
| Scholar | 6.17 (same) | 7.44 -> 7.09 |
| Undertaker | 6.24 (same) | 7.89 -> 7.57 |

## Evidence per rule

Measurements come from `cargo run -p nr-core --example stacking_report` (reads `regulation.bin`, optionally a save; prints counts only) on the reference install and save (531 relics). "Rollable" = the 897 of 2079 `AttachEffectParam` rows that appear in `AttachEffectTableParam`.

| # | Rule / question | Status | Evidence |
| --- | --- | --- | --- |
| 1 | Same `exclusivityId` is "only one applies" | VERIFIED (field and group structure), INFERRED (exact in-game resolution) | 29 groups, 27 with a single member, one of 7 (ids 7120000...: starting-armament affinity/status imbues) and one of 30 (ids 7122700...: starting-armament skill changes). Wiki.gg: clashing relic effects that change the starting armament's affinity or skill are resolved "left-most relic overrides all others", with a red exclamation mark ([Relics](https://eldenring.wiki.gg/wiki/Nightreign:Relics)); the same page lists exactly these two clashes. The 27 single-member groups (e.g. the "+100 max HP/FP/stamina" effects, per-hero stat trade-offs, the stonesword key) match the community "does not stack with itself" flag: Google sheet by Emerald Wolf et al., column "Stackable with self?" = No for all of them ([Relic Effects tab](https://docs.google.com/spreadsheets/d/1meXOw4jR1hh7YXVMeijWwSDIXnCw6Tk4hTZPq2qvyK4/edit?gid=754182815), [Deep Relic Effects tab](https://docs.google.com/spreadsheets/d/1meXOw4jR1hh7YXVMeijWwSDIXnCw6Tk4hTZPq2qvyK4/edit?gid=470274380)). None of the 31 loadouts in the reference save contains two relics sharing an exclusivity id. |
| 1a | The game keeps the left-most relic of a group, not the best | INFERRED | Same wiki sentence. The optimiser keeps the best-scoring one (optimistic if the best is not left-most). Irrelevant for the 27 single-member groups; for the two large ones the weights are mostly 0. |
| 2 | `compatibilityId` is not a cross-relic stacking rule | VERIFIED | 0 of 531 relics carry two effects with the same non-negative `compatibilityId` (group 100 alone covers 1128 of 2079 rows; if rolls ignored the id, hundreds of relics would), while 23 of 31 equipped loadouts (vessels and presets) contain two relics that share one. So the id constrains how effects are rolled onto one relic, and the game lets loadouts combine them. Wiki.gg describes the same thing as roll rules and "stacking categories": "There can never be more than one effect from each stacking-category on the same relic" ([Relic effects](https://eldenring.wiki.gg/wiki/Nightreign:Effects/Relic_Effects), [Relics](https://eldenring.wiki.gg/wiki/Nightreign:Relics) rules 1-5: no two effects of the same ability, attack-power category, character category, affinity, skill on one relic). Community sheets list the attack-power and negation effects, which all sit in the big shared groups (401000/401010/401020), as stacking across relics. |
| 3 | `isStrongestEffect` does not mean "only the best of the compatibility group counts" | INFERRED | It flags the highest-id tier of a tier family: in 79 families (effects sharing `overrideBaseEffectId` >= 100000) 74 flag exactly the highest id; 5 are two-ladder families flagging each ladder's top. 84 rollable effects carry it (none among the older 7xxxxxx effects). The old rule applied it across a whole compatibility group (e.g. 21 flagged effects in group 401020: melee, spell, skill, charge, jump, dash attack bonuses and more), which would let one effect hide all the others; the community sheet and guides report those as stacking ("Yes" for melee/skill/critical/element attack, [Reddit thread](https://www.reddit.com/r/Nightreign/comments/1l2oov1/do_relic_effects_stack/), [Switchblade guide](https://www.switchbladegaming.com/elden-ring-nightreign/relic-system-guide)). Nothing documents a best-of rule. On the reference save the removal changes no score. UNKNOWN: whether the flag has any in-game consequence (see test T5). |
| 4 | Identical effect ids on several relics add up | VERIFIED for the pure-modifier effects the optimiser cares most about, UNKNOWN per effect for triggered ones (see 8) | Sheet: "Stackable with self? = Yes" for stat bonuses, physical/element attack up, melee/skill attack, guard counters, damage negations, poise, resistances, regen, status curses; Switchblade: "equipping two 'Physical Attack Up' relics gives you double the bonus"; Reddit tester: "the normal ones stack". 5 of the player's 31 loadouts already hold the same effect id twice. |
| 5 | Different tiers of one effect (other ids) add | INFERRED | Wiki.gg: a "cannot stack" effect "cannot stack with duplicates of the exact same strength, but can with variants (a +1 will not stack with another +1, but takes effect along its +2)"; the effect table notes "Different tiers stack, but the same tier does not" for the damage-negation-on-trigger families. Sheet notes for the deep-relic tiers: "+0 stacks with +1". A random relic never holds two tiers of one effect (rule 2 evidence), but two relics can. Tiers have different effect ids, so a per-id rule (rule 2) models this. |
| 6 | Character-exclusive effects do not stack with a copy of themselves | INFERRED (community, consistent with data) | The `allow<Hero>` flags restrict 92 rollable effects to exactly one hero (66 of them in compatibility group 900, which is the wiki's "Character-exclusive category"). Sheet: "Stackable with self? = No" for all 70+ character rows; Reddit tester: "character specific ones do not stack"; Switchblade guide; wiki.gg roll rule 3. |
| 7 | Counter / permanent-state effects count once | INFERRED | 9 rollable effects have a `permanentSpEffectId`; 8 of them also have `permanentSpEffectCountType = 1` (progress counters per great enemy, evergaol, Night Invader, sorcerer's rise...). Sheet: "No" for all of them. The independent tool [Nightreign-Helper](https://github.com/DankYeeter/Nightreign-Helper) (reads the same params) states "a second relic carrying the same stack effect adds nothing". |
| 8 | Triggered / conditional effects (most "on hit", "after taking damage", "when X" effects) do not stack with a copy of themselves | UNKNOWN in the params, INFERRED from the community | Sheet, wiki.gg ("Stack" column), Switchblade and the Reddit/Steam threads call these non-stacking (e.g. 7032200, an attack buff after being hit, and 7090000, art gauge per kill; a Reddit tester confirms the art-gauge-on-kill effect does not stack). No `AttachEffectParam` or `SpEffectParam` field separates them cleanly (see below); the adopted data predicate (rules 1, 2) reproduces only 71% of the sheet's "No" effects, and a broader heuristic (below) hides 28% of its "Yes" effects. The model keeps "adds up" for them (conservative: it never hides a positive score without proof). Consequence: a build that repeats such an effect is over-scored here. |
| 9 | `isLowerValueStronger` | VERIFIED (semantics) | 6 rollable effects (target-priority reduction and spell/skill FP cost reductions). Orientation only; `speffect::EffectValues` already measures strength as distance from neutral. |
| 10 | `isPersistentEffect` / `isNumericEffect` / `overrideBaseEffectId` carry stacking information | VERIFIED (they do not) | 811/897 persistent, 642/897 numeric; both values occur on effects the sheet marks Yes and No (e.g. a +N stat effect and a trigger effect are both persistent and numeric). `overrideBaseEffectId` is the base id of the tier family for 351 effects (>= 100000) and a small number (1, 10, 100, 1000) for 536 older ones (8 have -1), which looks like a value scale; no stacking semantics found. |
| 11 | `AttachEffectFilterParam`, `...CategoryParam`, `...SubCategoryParam` | VERIFIED | 426 filter rows (`filterTextId`, `attachEffectFilterCategory`, `filterValue`, `eventFlagForDisplay`), 5 category rows, 61 sub-category rows: the relic-search UI filter, no stacking fields (Smithbox paramdef). 86 effects share a filter row with another effect. |
| 12 | `SpEffectParam` stacking-category fields of the passive rows | VERIFIED (distribution), UNKNOWN (meaning) | 993 passive rows: `spCategory` 10 (680), 20 (171), 0 (141), 203 (1); `categoryPriority` 0 except one row; `effectEndurance` -1 (infinite) for 982, 0 for 10; `replaceSpEffectId` set on 19, `cycleOccurrenceSpEffectId` on 51, `stateInfo` non-zero on 591. Category 10 contains both sheet-"Yes" effects (stat, attack up) and sheet-"No" effects, so it does not mark stacking. |

### Heuristic tested and not adopted (rule 8)

Using the sheet names matched to effect names (129 names), a predicate "a passive SpEffect has `stateInfo` != 0, or triggers another SpEffect, or the effect is a counter, exclusive, or in compatibility group 900" predicts "does not stack" correctly for 88 of 89 "No" rows but wrongly hides 11 of 40 "Yes" rows (for example 7012300, damage negation at low HP, and 7036000, FP restoration on successive attacks), and the matching itself is by display name. Adopted predicate (exclusive, one hero, permanent SpEffect): no genuine false positive (the 3 apparent ones are display-name collisions with the exclusive "+100 max HP" effects), 63 of 89 "No" rows detected.

## Sources

- Game data: `regulation.bin` of the reference install (`AttachEffectParam`, `AttachEffectTableParam`, `AttachEffectFilter*Param`, `SpEffectParam`), field layouts from Smithbox ([AttachEffectParam.xml](https://github.com/vawser/Smithbox/tree/main/src/Smithbox.Data/Assets/PARAM/NR/Defs/AttachEffectParam.xml); the NR `Param Meta` file only declares references, it has no field descriptions).
- Wiki.gg: <https://eldenring.wiki.gg/wiki/Nightreign:Relics>, <https://eldenring.wiki.gg/wiki/Nightreign:Effects/Relic_Effects>, <https://eldenring.wiki.gg/wiki/Nightreign:Effects>.
- Community sheet (Slay, Unlined-Betters, Emerald Wolf, Penumbra), referenced from the Steam thread <https://steamcommunity.com/app/2622380/discussions/0/590684983954457372> and the Reddit thread above.
- Switchblade Gaming guide (secondary, itself citing the Fextralife wiki and community tests); Japanese wiki table "stacking" column <https://kamikouryaku.net/nightreign_eldenring?%E9%81%BA%E7%89%A9%E5%8A%B9%E6%9E%9C> (max HP/FP/stamina +flat: no).
- Nightreign-Helper (MIT): independent reader of the same params; claims stacking is "read from the game's own mutual-exclusion keys" and shows stack counters per effect, not per relic.

## In-game tests that would settle the UNKNOWNs

Use the stats screen (attack rating / damage negation / max HP) or a training dummy with a fixed hit. Compare one relic vs two relics (same effect) in a loadout.

- [ ] T1 Pure modifiers: two relics with the same attack-up effect (same id). Does the attack rating gain double (rule 4)? Repeat with a flat stat (+N Vigor) and with a damage negation.
- [ ] T2 Triggered effects (rule 8): two relics with the same triggered effect (7032200, 7036000, 7090000). Measure the buff or the heal per trigger with one and with two relics. Settle which triggered effects stack, then decide a data rule.
- [ ] T3 Exclusive group, order (1a): two relics with different starting-armament affinity effects; swap their slot order and see which one applies and which gets the red mark. Also check normal slots versus deep slots (is the order slot 1..6 across both halves?).
- [ ] T4 Single-member exclusive groups: two relics with "+100 max HP" (exclusivity 600): max HP gains once or twice? Same for the stonesword key.
- [ ] T5 Strongest flag (rule 3): one relic with the lowest tier and one with the top tier of the same effect (ids ending 00 and 02); then two different effects of group 401000 (e.g. 8100100 magic attack up and 8110000 poison infliction); does any total change versus the sum?
- [ ] T6 Tiers (rule 5): two different tiers of the same effect on two relics, and two equal tiers: add, add, once?
- [ ] T7 Character effects (rule 6): two relics with the same character-exclusive effect on that hero.
- [ ] T8 Counters (rule 7): two relics with the same per-great-enemy counter; compare the displayed bonus after one qualifying kill.
- [ ] T9 Curses: two relics with the same curse (sheet says they stack): is the penalty doubled?
- [ ] T10 Left-most rule for a pair that is not exclusive but shares a compatibility id (e.g. two attack-up effects of group 100): any red mark on equip?

## Consequences

- `compatibilityId` and `isStrongestEffect` no longer influence scores. If T5 shows the flag does matter, add a group kind then.
- The ranking never hides a positive effect without evidence (rule 8 stays at "adds up" until T2 is done), so a build that repeats a triggered effect is optimistic.
- `StackGroup::Strongest` is removed from the public enum and replaced by `StackGroup::Single(effect_id)`.

## Superseded in part by 0011

`0011-measured-stacking.md` adds a per-effect table (`core/data/stacking.toml`) consulted before the rules above, multiplicative scoring for effects whose copies multiply, and the measured left-most rule (1a). The rules above remain the fallback for effect ids without a table entry.
