# Build mix: objectives become a weighted blend

Status: accepted. The shares and the blend are a first guess, like the base weights. Supersedes the "one objective per request, top 3" part of ADR 0005 and the "Damage tab only" UI of ADR 0012 and 0013.

## Context

A build was optimised for one objective (damage, survivability, support or exploration) chosen with a tab. Real players want a build that is mostly damage but not fragile, or an exploration build that still survives. Running four objectives and merging the lists gives builds that are second best at everything.

## Decision

1. **A build mix is four shares**, one per objective, normalised to sum to 1 by the server. `GET /api/builds` takes `mix=damage:40,survivability:20,support:20,exploration:20` (percentages, 0 to 100 each, absent or 0 = off, at least one above 0, an objective listed twice or an unknown one is a 400). The sum does not have to be 100. `objective=<name>` stays as shorthand for that objective at 100; `objective=all` is removed (it returned four result lists, which nothing uses now). Sending neither is a 400.
2. **Scoring is the linear combination of the weights.** For a hero, the combined weight of an effect is `sum over active objectives of share_i x weight_i(effect, hero)`. `weight_i` is the weight the profile gives today, so it includes the player's override file and, for Damage only, the Nightlord target scaling (`TargetSet::scale`, ADR 0012), which is applied to the Damage weights **before** mixing. `WeightProfile::mixed(hero, mix)` (`core/src/mix.rs`, `core/src/weights.rs`) returns a plain `WeightProfile` that holds those combined weights for that hero; the optimiser is given it and scores it as one objective. `optimise.rs` is unchanged apart from the number of builds and a function that scores a fixed set of relics.
3. **Stacking is per effect and acts on the combined weight**, unchanged (ADR 0006, 0011): `once` effects count once, `add` effects add, `multiply` effects multiply their rate. A consequence is that a `once` effect valued by two objectives counts once with the blended weight, not once per objective.
4. **A mix of one objective at 100 is the old behaviour bit for bit.** The share is exactly 1.0 and `1.0 x w + 0` is `w`; a unit test and a real-data test (all heroes, all four objectives) compare the weights and the build scores by their bits and the builds by their relic handles.
5. **Per-objective scores.** Each build also returns `objective_scores`: its score under each active objective alone (`{"damage": 8.2, "survivability": 5.1}`), computed on the build's own relics with the same stacking (`Optimiser::score_builds`, `optimise::score_relics`). `score` stays the mix score. The UI shows them as chips when the mix has several objectives. These separate scores are not comparable between objectives (each profile has its own scale).
6. **Five builds.** The API returns the top `count` builds (default 5, 1 to 10) under the unchanged diversity rule (`DEFAULT_MAX_SHARED`, ADR 0005 and issue #13) and vessel handling. `count` is part of the cache key with the normalised mix, vessel and target.
7. **The target** only scales the Damage component of the mix. Without a Damage share the server ignores `target` and reports `target: null`; the UI disables the select while Damage is off or at 0.
8. **UI.** The four objective tabs are replaced by a Build mix panel: per objective a gauge (0 to 100, filled in the objective's accent), an editable percentage and a switch. Rules (`app/assets/mix.js`, pure, tested with `node app/tests/js/mix.test.js`):
   * the shares of the active rows are integers that always sum to 100, rounded by largest remainder, and no active row is rounded down to 0 (only the user can set it to 0);
   * moving a gauge rescales the other active rows proportionally to their current values (equally when they are all 0); while dragging the proportions are those of the start of the drag, so dragging down and up restores them;
   * switching a row off sets it to 0 and spreads its share over the others proportionally; switching it on gives it `100 / active rows` taken proportionally from the others; the last active row cannot be switched off (the switch is disabled with an explanation);
   * the default is Damage 40, Survivability 20, Support 20, Exploration 20. There are no presets: ten were tried and removed, because a preset's name did not match what its top build did (the objectives' scores are not on one scale, so 60/40 can still give a pure-damage build and 25/25/25/25 a survival build) and several gave the same top build; they could come back after the objectives are normalised;
   * builds are recomputed 300 ms after the last change, and a newer request aborts the one in flight.
   The mix lives in the page state only. The weights panel (`/api/weights/*`) edits one objective's weights at a time, chosen with four compact buttons (default: the objective with the largest share); edits persist per objective exactly as before. `GET /api/weights/contributions` takes `objective` (whose weights are shown) and `mix` (default: that objective alone) and lists the effects of the shown builds; the contribution column is in units of the mix score.

## Consequences

- Scores of different mixes are not comparable: a score is in units of the blended weights.
- Weights of different objectives were tuned independently and their scales differ, so 50/50 is not guaranteed to feel balanced; the shares are a lever, not a calibrated trade-off.
- A curse whose combined weight is exactly 0 still gets the default curse weight (-1, ADR 0005), as for a single objective.
- Unverified: whether the linear blend picks builds a player would call balanced (no in-game test); how sensitive the top 5 is to the share granularity; the ordering of builds that tie under the blend.
