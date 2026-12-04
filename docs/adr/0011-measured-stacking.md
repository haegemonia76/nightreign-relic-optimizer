# Measured stacking: a per-effect table, multiplicative rate effects, left-most order

Status: accepted. Supersedes in part ADR 0006 (rules 1a, 3 and 4, and the "everything else adds" default). Measurements were taken by the maintainer in game and outrank the web research of `0006-research-addendum.md`. No game text here: ids and numbers only.

## Measurements

All measurements: Wylder, level 2; the weapon in A has 56 attack.

| # | Effect id(s) | Method (one line) | Result |
| --- | --- | --- | --- |
| A | 7001402 (`physicsAttackRate` 1.06) | Weapon-sheet attack with 0, 1, 2, 3 copies equipped (the sheet includes relic effects). | 56 / 59 / 63 / 67 = 56 x 1.06^n. Copies multiply; additive would give 66 at 3 copies. |
| B | exclusivity groups (starting-armament affinity, skill change) | Two clashing relics, swapped, in two normal slots; read the weapon sheet. | The left-most relic's effect applies, the right one is greyed, both get the red mark. Skill effect confirmed on the weapon sheet. |
| C1 | 7012300 | Damage taken below about 40 % HP with one copy, then with a second. | About -17 % with one copy. A second copy: inconclusive. |
| C2 | 7012200 | Regeneration rate with one and with two sources. | 0.0076 vs 0.0077 of max HP per second: a second copy adds nothing. |
| C3 | 7001100 | Regeneration rate with one and with two relics. | 4.8 HP/s with one, 7.2 with two (max HP grew only 12 %): copies add. |
| D | 6851300 | Poison gauge fill rate with one and with two copies. | 2.7x faster with two; consistent with adding (net rate n x a - d with decay d). Builds only below an HP threshold between 58 % and 85 %. |

## Decision

1. **A table of overrides, as data.** `core/data/stacking.toml` maps an effect id to `mode` (`once`: count once per effect id, `StackGroup::Single(id)`; `add`: explicit, beats the heuristic; `multiply`), a `source` (`measured` or `research`) and an optional `comment` (ids and numbers only). The user can layer a file named `stacking.toml` next to the weights override; its entries win per id (`core/src/stacking.rs`, `StackTable`). `StackGroup::of` consults the table first, then the ADR 0006 heuristic (exclusivity, single hero, permanent counter, else adds).
2. **Seed.** Measured: 7012200 once; 7001100 add; 7001402 multiply; 6851300 add (curses add, as before). Research (`source = "research"`, from the addendum, unmeasured, replace as measurements arrive): the behaviour-B families named in T6 (status-conditional attack tiers, grease tiers, vicinity tiers, thrusting counterattack tiers, the unique +1 tiers), the T2 triggered effects reported non-stacking, the weapon-set conditionals and per-weapon restoration rows, the T4 flat max HP/FP/stamina and key effects, the T7/T8 counters (also covered by the heuristic), and multiply for the attack-rate tiers of the five damage types and the four single-type damage negations (T1). 7036000 is listed as add (T2). Ids were resolved against the game's own regulation and texts at development time; only ids are stored.
3. **Multiplicative scoring for `multiply` effects** (issue #44), documented in the header of `core/src/optimise.rs`. Copies that scale the same SpEffect rate field in the same direction form a family. With `s` the score of a copy alone (`weight x value`, unchanged), `r` its rate (`1.06`), `u = s / |r - 1|`: copies sorted by `u` descending contribute `T = sum s_i x prod_{j before i} r_j`. One copy is exactly `s`; equal-`u` copies give `s / |r - 1| x (prod r_i - 1)`, so with `value` = fractional increase and weight 1, three copies of 1.06 score `1.06^3 - 1 = 0.191` instead of `0.18`. A rate below 1 (damage cut) compounds the remaining damage. An effect without a rate field stays additive. The search stays exact: a copy gains at most `s x prod r_others`, so the bound of a relic scales each multiplicative effect by the product of the five strongest other relics' rate products (checked against brute force on random inventories).
4. **Left-most rule** (B). The game applies the left-most relic of a clashing group (measured between two normal slots). The optimiser still scores a group by its best effect, so the output is ordered to make that true: inside each half the relic holding a group's best effect is placed left of relics holding a lesser one, only by permuting relics onto slots whose colour they fit; the relic set, halves, empty slots and colours never change. Conflicting groups: most constraints satisfied, then fewest moves. A best relic in the deep half with a rival in the normal half cannot be moved.
5. **App.** The build JSON carries `effects[].stack` (`add`, `once`, `multiply`, `null` for an exclusivity group or an inert effect); `stacked` now means "counted less than its base", since a later multiplied copy counts more.

## Not measured

- C1: a second copy of the low-HP damage negation (kept as it was: adds, with no table entry).
- Normal versus deep slot order for the left-most rule (a best relic in the deep half with a rival in the normal half stays as is).
- T4: the key effect (7120900, exclusivity 900) was reported non-stacking by the maintainer; method not recorded, so the entry is `research`.
- Every `research` entry: community compilations and tester posts only (addendum T1, T2, T4, T6, T7, T8). The partial-restoration rows (7005600, 6005600, 6005601: "+1 stacks with +2, neither with +0") are not representable by `once` and are left out.
- Multiplication of the negation families: the number of copies measured is zero; the model follows the addendum (T1).

## Consequences

- Scores of builds repeating a measured or researched effect change; single-copy scores do not. On the reference save, 46 of the 90 top-build scores (10 heroes x 3 objectives x 3 builds) changed against the previous model; run `NR_SAVE=... NR_GAME_DIR=... cargo test --release -p nr-core optimise::tests::real_data_stacking -- --nocapture` for the current count.
- ADR 0006's rule that unlisted effects add stays the default.
