# Exploration objective

Status: accepted (issue #42).

## Context

Damage, Survivability and Support all score a build for fighting. A run also spends most of its time exploring: Evergaols, great enemies, runes and loot, travelling the field. The maintainer approved a fourth objective, `exploration`, with these themes in priority order:

1. Evergaol and great-enemy counters and rewards.
2. Runes and loot: runes gained, item discovery, shop discounts, treasure shown on the map.
3. Stamina and poise while exploring.
4. Starting gear: tears, items and darts in possession at expedition start.
5. Light survival: max HP, flask healing.

## Decision

* `Objective::Exploration` (key `exploration`) is accepted everywhere an objective is parsed (`/api/builds`, the weights endpoints, cache keys) and listed with the others in `OBJECTIVES`. The UI shows it as a row of the build mix (ADR 0017); results and the weights panel work as for the other objectives. The Target selector stays Damage only (ADR 0012).
* Effects are classified from their name at generation time by `core/examples/seed_weights.rs`; the committed data holds ids, categories and numbers only.
* One new category, `evergaol`, for effects that count Evergaol prisoners, Night Invaders or great enemies (or are rewarded by them). No existing category fits them: they were spread over `condition_attack`, `max_hp`, `economy`, `stat_arcane` and `max_stamina`. In the three fighting objectives they keep exactly the weight their previous category gave them, written as per-effect entries (`[default.<objective>.effects]`, hero entries where the old weight depended on the hero). Only Exploration weighs the `evergaol` category.
* Every other theme reuses an existing category, because one exists with the same meaning and moving its effects would change the fighting objectives: `economy` (runes, item discovery, shop discount, treasure marked on the map), `stamina_recovery` / `max_stamina` / `poise`, `start_item` / `start_tear`, `max_hp` / `flask` / `hp_regen` / `stat_vigor`. Their Exploration weight is a new column in the generator (`EXPLORE`); all other categories weigh 0 there.
* First-guess weights, tunable in the weights panel like the others: `evergaol` 1.0, `economy` 0.9, `stamina_recovery` 0.6, `max_stamina` 0.5, `poise` 0.5, `start_item` 0.5, `start_tear` 0.5, `max_hp` 0.3, `flask` 0.3, `hp_regen` 0.2. Hero traits add small per-hero differences (for instance melee heroes weigh stamina a little more).
* Curses are negative in Exploration too: 0.15 by default, more for the ones that hurt exploring (rune loss 0.9, max stamina 0.5, max HP / flask / vulnerability 0.3).
* Stacking: the table is unchanged. The Evergaol, Night Invader and great-enemy counters already have `once` research entries (addendum T8: a second copy adds nothing). No other Exploration effect is a counter, so no entry was added; rune, discovery and starting-item effects keep the data heuristic until measured.

## Consequences

* The game has no relic effects for several design examples (field movement speed, Evergaol timers, "damage taken from Evergaol bosses"). Exploration is scored with the effects that exist; the themes above fill the objective as far as the regulation allows.
* The profile format is unchanged (`[default.exploration.*]`, `[heroes.<hero>.exploration.*]`). A user override file may set any of it.
* The base file also contains a few ids whose category differs from a fresh run of the generator (older game texts). The generator was extended, not rerun over them, so non-Exploration weights are unchanged by this decision.
