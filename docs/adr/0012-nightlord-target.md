# Nightlord target: re-score Damage builds against a boss

Status: accepted (issue #41). With ADR 0017 the target scales the Damage component of the build mix; points 5 and 6 below read "mix with a Damage share" instead of "Damage objective" / "Damage tab", and `objective=all` no longer exists. The scaling factors are a first guess, like the base weights. No game text here: boss names are UI strings of the maintainer's design, everything else is ids and numbers.

## Decision

1. **Data.** `core/data/targets.toml` holds, per target, the damage-taken modifier in percent for eight damage types (standard, slash, strike, pierce, magic, fire, lightning, holy; absent = neutral) and the status resistance numbers of poison, rot, bleed, frostbite, sleep and madness (`0` = immune, the chart's "-"; 154 low, 252 medium, 541 high). The numbers are copied from a community chart (a Google Sheet of boss damage negation and status resistance, cited in the file's `source` field); no prose from it. The shown "weakness" chip text is part of the design, not derived. Entries sharing a `group` are phases of one boss.
2. **Targets shipped.** Eight bosses: Tricephalos, Gaping Jaw, Sentient Pest (the moth's row), Augur, Equilibrious Beast, Darkdrift Knight, Fissure in the Fog and Night Aspect. Night Aspect has two entries, phase 1 and phase 2, because the chart has two rows; the select lists the boss once (Night Aspect) and a Phase 1 / Phase 2 toggle in the detail panel switches between the two entries (update 2026-12-04: the select first listed both phases). Other chart rows (Balancers, Standard-Bearers, Dreglord, the scorpion and the red moth) are not shipped.
3. **Mapping as data.** The same file maps damage types to the weight categories whose effects raise that damage, and statuses to effect ids:

   | Group | Chart types averaged | Weight category | SpEffect rate field of its effects |
   | --- | --- | --- | --- |
   | physical | standard, slash, strike, pierce | `physical_attack` | `physicsAttackRate` |
   | magic | magic | `magic_attack` | `magicAttackRate` |
   | fire | fire | `fire_attack` | `fireAttackRate` |
   | lightning | lightning | `lightning_attack` | `thunderAttackRate` |
   | holy | holy | `holy_attack` | `darkAttackRate` |

   Status buildup effect ids: poison 8110000-8110002, 8110010-8110012, 8690000; rot 8110400-8110402, 8110410-8110412, 8690200; bleed 8110100-8110102, 8110110-8110112; frostbite 8110500-8110502, 8110510-8110512, 8690300; sleep 8110200-8110202, 8110210-8110212, 8690400; madness 8690100. Categories are resolved to effect ids through the weight profile's own `[effects]` table, so an override that recategorises an effect carries over.
4. **Scaling** (first version, replaced by the update below; `core/src/target.rs`, `TargetSet::scale`, a pure function returning a modified copy of the `WeightProfile`): a damage group multiplies the final weight of its effects by `1 + mean(modifier of its types) / 100` (+35 % gives 1.35, -50 % gives 0.5, neutral 1). The physical group averages its four types because the optimiser does not know a weapon's damage type. A status multiplies the weight of its buildup effects by the factor of the resistance level: immune 0, high 0.25, medium 0.6, low 1 (first guess; "low resistance" is not rewarded above neutral). The factor applies to the effect's final weight, whether it came from a category or a per-effect entry (`WeightProfile::with_factors`). Only the Damage objective is scaled; Survivability and Support are unchanged, and so is every effect outside the groups above (generic, conditional and all-element attack effects, curses). A build without a target uses the unscaled profile, so its scores are unchanged bit for bit. `core/src/optimise.rs` is untouched.
5. **API.** `GET /api/targets` lists targets (id, name, subtitle, group, phase, weakness, damage modifiers, status resistance and level). `GET /api/builds` accepts `target=<id>`; it applies to the Damage objective only (for `objective=all` the other two stay general purpose, for a single other objective it is ignored). The optimiser cache key includes the target, and each result and build carries `target` (the id, or null).
6. **UI.** The Target row (select, weakness chip, damage-taken and status-resistance chips) is enabled on the Damage tab only. The choice lives in the page state, not in a file.

## Consequences

- Against a target a build's score changes only through the effects above; the score is no longer comparable to a general-purpose score.
- The status factors and the physical average are guesses, to be tuned the same way as the weights. A player-supplied targets file is not supported yet.
- The chart is community data and may be wrong or change with game patches; the numbers are not checked against the game files.

7. **No card picker.** A first version also had a 'Browse targets' card grid; the maintainer removed it because it duplicated the select. The select and the detail panel are the only way to choose a target.

## Update 2026-12-04: the target now has to change the build

The maintainer's report: with a target selected the proposed builds were almost the ones without it. Measured and fixed; no game text here.

**Baseline** (a real `.co2` copy, 565 relics, ten heroes, optimiser configured as the app does: owned vessels, best vessel, top 1; Damage at 100 %; scaling of point 4):

| target | heroes with >= 2 of 6 relics changed | mean relics changed | top-1 gain under the target's weights | distinct relics the target ever moves |
| --- | --- | --- | --- | --- |
| tricephalos | 2/10 | 0.8 | 0.8 % | 15 |
| gaping-jaw | 1/10 | 0.5 | 0.6 % | 10 |
| sentient-pest | 1/10 | 0.7 | 0.8 % | 13 |
| augur | 2/10 | 1.0 | 0.6 % | 15 |
| equilibrious-beast | 2/10 | 0.8 | 1.0 % | 15 |
| darkdrift-knight | 1/10 | 0.3 | 0.4 % | 4 |
| fissure-in-the-fog | 2/10 | 1.0 | 0.4 % | 16 |
| night-aspect-1 / -2 | 2/10 / 2/10 | 0.8 / 0.8 | 0.8 % / 0.3 % | 15 / 16 |

With a Damage 50 / Survivability 30 / Support 20 mix the baseline was worse: 0 to 2 heroes out of ten per target, a top-1 gain of 0.0 to 0.9 %.

**Why it was weak** (default Damage weights, `core/data/weights/base.toml`):

1. *The typed weights sit far below the physical ones.* A physical attack-up effect weighs 0.75 (0.95 to 1.0 for the physical heroes), a magic / holy / fire / lightning one 0.23 to 0.45. A +35 % weakness moved a holy weight from 0.23 to 0.31 (x 1.35): the effect is still three times lighter than physical attack, which is 34.6 of the 46 points of typed score summed over the ten untargeted top-1 builds (magic 4.2, lightning 3.4, holy 4.0, fire 0.0). Factors of 0.5 to 1.4 cannot reorder weights that are 2 to 4 times apart.
2. *A resisted type cannot lose what is not there.* The untargeted builds hold no fire relic at all, so "-50 % fire" removed nothing from any build.
3. *The physical mean washes out.* Physical is the mean of four types: Tricephalos (pierce +10) gives 1.025, Fissure in the Fog (slash -15, strike +15, pierce -10) gives 0.975.
4. *Typed effects outside the five attack categories were ignored*: "add <element> to the weapon" (`weapon_infusion`), "starting armament deals <element> damage", the elemental charge-attack follow-ups, and the attack bonuses that need an afflicted enemy (`condition_attack`) were scaled by nothing, and neither were the statuses' conditional effects.
5. *Status factors only touched buildup ids*, which weigh 0.2 to 0.33 and are not on any relic of the measured inventory (no relic carries one), so the status side could not move a build.

**Change** (`core/data/targets.toml`, `core/src/target.rs`; no boss logic in Rust):

* `[scaling]`: a damage group's factor is `clamp((1 + mean(modifier) / 100) ^ exponent, floor, cap)` with `exponent = 4`, `floor = 0.2`, `cap = 3.5`. Neutral is exactly 1 (a target changes nothing it has no number for; no target is bit for bit what it was). Examples: +10 % 1.46, +20 % 2.07, +35 % 3.32, -15 % 0.52, -20 % 0.41, -50 % 0.2. The exponent was chosen by sweeping 2 to 5 on the measured inventory: 2 (cap 2.2) still left most heroes untouched, 3 left Tricephalos and Fissure at 5/10, 4 with cap 3.5 is the smallest of the tried settings giving a majority of heroes at least 2 changed relics for every target with a strong weakness and resistance; 5 (cap 4 or 5) raised the Augur and Tricephalos gains to 41 % and 28 % or more for one more hero at most, i.e. builds bent further for little extra spread.
* Groups gain an optional `effects` list: the infusion, starting-armament and elemental follow-up effects of each element (ids and numbers only).
* Status groups also scale the "facing a <status>-afflicted enemy" and "<status> in vicinity" attack bonuses, "starting armament inflicts <status>" and the sleep mist: those are dead against a boss that cannot be afflicted. Factors per resistance level: immune 0, high 0.15, medium 0.5, low 2.5 (was 0, 0.25, 0.6, 1). A condition bonus weighs about 0.35, the weight of its average uptime; against a boss with a low resistance it is up nearly all the time, which is worth about the weight of a generic attack-up effect (0.8 to 0.9).
* Only Damage is scaled, as before. The chart says nothing about what a boss deals, so Survivability and Support cannot be tuned to it, and Exploration has no relation to it; scaling them was considered and rejected. In a mix the target scales the Damage share only and the shares are the user's explicit proportions, so a 50 % Damage share moves half as much per weight but was measured not to be drowned (below).

**After** (same measurement, Damage 100 %):

| target | heroes with >= 2 of 6 relics changed | mean relics changed | top-1 gain under the target's weights | distinct relics moved |
| --- | --- | --- | --- | --- |
| tricephalos | 7/10 | 2.8 | 19.6 % | 31 |
| gaping-jaw | 8/10 | 2.5 | 7.5 % | 29 |
| sentient-pest | 10/10 | 3.6 | 17.4 % | 39 |
| augur | 10/10 | 4.2 | 29.5 % | 39 |
| equilibrious-beast | 7/10 | 3.3 | 21.9 % | 37 |
| darkdrift-knight | 9/10 | 2.6 | 9.7 % | 29 |
| fissure-in-the-fog | 6/10 | 2.3 | 7.0 % | 31 |
| night-aspect-1 / -2 | 7/10 / 5/10 | 2.8 / 2.1 | 19.7 % / 8.4 % | 34 / 23 |

With the 50 / 30 / 20 mix: 7, 6, 10, 9, 10, 6, 3, 8 and 7 heroes out of ten for the same targets in the same order (Fissure in the Fog is the only one below half; its single weak type is fire).

Builds stay sensible: Tricephalos (holy +35 %, fire -50 %) moves most heroes from 0 to 1 holy relic to 2 to 4, with the physical relics kept for the heroes whose weights are physical (Raider keeps its build); Sentient Pest (magic -50 %, fire +40 %) moves a magic-kit hero to fire attack effects and keeps the physical ones of the others; Augur (lightning +40 %, everything else resisted) is the extreme: four or five lightning relics for most heroes. A build that follows a weakness assumes the player can use that element (a weapon, an infusion or a skill of it); the weights do not know the player's weapon.

Tests: unit tests on the shipped profile assert that, for every hero, the aggregate weight of the weak type's effects rises and the resisted type's falls, that the curve is monotonic, bounded and 1 at 0, and that the typed effects outside the attack categories follow their element. The measuring tool is `core/examples/target_effect.rs` (kept: `NR_GAME_DIR=... cargo run --release -p nr-core --example target_effect -- COPY.co2 [damage:50,survivability:30,support:20] [names]`; `TE_EXP`, `TE_CAP`, `TE_FLOOR`, `TE_LOW` try other parameters).

Unverified: the measurement uses one inventory with no relic carrying a status-buildup, infusion or elemental-follow-up effect, so those added effects are covered by unit tests only; the numbers are still first guesses.

## Update 2026-12-05: the target has to dominate at the app's mix, and be visible

The maintainer's report: when a Nightlord is ticked the proposed relics must follow its weak damage types and low status resistances more, and avoid what it resists, also with the app's default mix and with other objectives. Measured and changed; no game text here.

**Measurement** (same `.co2` copy, 565 relics, ten heroes, nine targets, best owned vessel, top 1; 540 relic slots per run; `TE_FIT=1 target_effect`). The app's default mix is Damage 40 / Survivability 20 / Support 20 / Exploration 20 (`mix.js` `defaultMix`). A relic counts once per class; "bad" is a resisted damage type or a high / immune status.

| default mix, summed over 9 targets | weak-type relics | resisted-type relics | low-status relics | builds (of 90) with >= 1 bad relic | mean score under untargeted weights |
| --- | --- | --- | --- | --- | --- |
| no target | 19 | 21 | 3 | 23 | 0 |
| before this update | 139 | 9 | 13 | 9 | -7.3 % |
| after | 233 | 0 | 68 | 0 | -22.1 % |

Per target (weak-type relics, no target -> before -> after, of 60): Tricephalos 0 -> 16 -> 29, Gaping Jaw 0 -> 0 -> 0 (no weak type; low-status relics 1 -> 6 -> 23), Sentient Pest 10 -> 32 -> 44, Augur 3 -> 31 -> 46, Equilibrious Beast 0 -> 16 -> 31, Darkdrift Knight 3 -> 7 -> 16, Fissure in the Fog 0 -> 5 -> 16, Night Aspect phase 1 0 -> 17 -> 29, phase 2 3 -> 15 -> 22. Resisted-type relics before -> after: Sentient Pest 2 -> 0, Augur 1 -> 0, Equilibrious Beast 2 -> 0, Fissure in the Fog 4 -> 0, none elsewhere.

**Why the default mix did not follow the boss enough**

1. *Dilution.* The target scaled only the Damage objective's weights, which enter the mixed profile at 0.4. A typed attack effect weighing 0.3 times 3.3 counted 0.4, against survivability and support effects weighing 0.2 times their own weights; with a Damage share of 25 % or 20 % the typed effects were outweighed by stats. At 25 / 25 / 25 / 25 the same targets gave 74 weak-type relics out of 540 (14 %), at 20 / 40 / 40 only 72.
2. *The other objectives kept the old weights.* Survivability, Support and Exploration also weigh the typed categories (0.03 to 0.1 per effect), unscaled: a resisted type kept a positive weight there, so a relic with a useful support effect and a resisted type survived (9 builds still held one at the default mix, 3 at 20 / 40 / 40).
3. *A resisted type never cost anything.* The floor of 0.2 made the effect worth less, never worth less than nothing, so such a relic stayed as soon as its other effects were as good as the alternatives (the same deep relic with a magic attack effect and a support effect was proposed for four heroes against the Augur).
4. *Status effects are rare in this save.* No relic carries a status-buildup effect (the ids of `[status.*]` that weigh 0.2 to 0.33); only the "facing a <status>-afflicted enemy" attack bonuses and a few conditional effects exist, so low-status relics were few (13 in 540 slots) even where the factor was 2.5.

**Change** (`core/data/targets.toml`, `core/src/target.rs`; no boss logic in Rust):

* Every objective is scaled (`TargetSet::scale(weights, target, damage_share)`), not only Damage: a boss's resistance is true whatever the build is for. With a mix without Damage share the target is still ignored.
* `[scaling] mix_gain = 0.5`: every positive factor is raised to `1 + mix_gain * (1 - Damage share)`, i.e. `f ^ 1.3` at the default 40 %, `f ^ 1.0` at 100 % (unchanged). Neutral stays exactly 1; the floor and the cap become `floor ^ m` and `cap ^ m`. Measured at the default mix (weak-type relics, mean price): gain 0 159 / -9.1 %, 0.25 196 / -15.2 %, 0.5 233 / -22.1 %, 0.75 265 / -27.1 %; 0.5 was chosen as the middle, the price grows about linearly with the gain, so it is a knob for the maintainer.
* `[scaling] avoid_from = -20`, `avoid_factor = -0.25`: a damage group whose mean modifier is at or below -20 % gets a negative factor, so a relic that carries only that type scores below a relic with nothing and is chosen only when nothing else fits the slot. `immune` in `[status_factors]` may now be negative too (kept at 0: with the gain the immune statuses already left no relic in the builds). Low resistance keeps 2.5, which `mix_gain` raises to 3.2 at 40 %.
* `[scaling] fit_threshold = 5` and a `label` per damage group and per status are for the badge only.

**Price**: the targeted builds score lower under the untargeted weights by 22 % on average at the default mix (Gaping Jaw 11 %, Night Aspect phase 2 8 %, Augur 41 %, the most one-sided boss), 13 % at Damage 100 %, 21 % at 50 / 30 / 20, 10 % at 25 / 25 / 25 / 25, 12 % at 20 / 40 / 40. The non-target relics are not wiped: 250 of 540 slots (46 %) stay neutral at the default mix, they are the stats, survivability and utility relics. Sampled builds read sensibly (Sentient Pest: physical and fire attack effects with an Art charge, flask and HP relics kept in the other slots; Tricephalos: holy attack effects and "starting armament deals holy damage").

**Visible**: `/api/builds` carries, with a target, `target_fit` on every placed relic: `{kind: weak | resisted | status_low | status_resisted | neutral, labels: [...], others: [{kind, label}]}`. The kind is that of the relic's non-curse effect farthest from a factor of 1 (`|factor - 1|` of the curve, so a +35 % weakness outranks a -20 % resistance on the same relic); `labels` are the UI labels of the effects of that kind, `others` the remaining touched kinds. A damage group counts as weak or resisted from a mean modifier of 5 % (`fit_threshold`; Tricephalos' pierce +10 moves the physical mean by 2.5, so physical stays neutral against it); a status counts as low at the chart's 154 level and as resisted at high or immune; medium is neutral. The relic card shows a badge ("Weak: Holy", "Resisted: Fire", "Low resistance: Poison", "Resists: Scarlet Rot"; none for neutral; the other kinds in its title), `fitBadge` in `targets.js`.

Tests: the shipped profile (every objective follows a weakness, `mix_gain` strengthens as the share falls and leaves 1, 0 and an avoided factor alone, the fits and the relic's strongest kind), the api `target_fit` on a synthetic build, a node test on the badge labels. `core/examples/target_effect.rs` has the default-mix measurement (`TE_FIT=1`, see its header).

Unverified: one inventory; the avoid and gain numbers are guesses to tune; a build that follows a weakness assumes the player can use that element; the status side is covered by unit tests more than by measured builds (few relics carry status effects).

## Update 2026-12-05 (deep relics)

The maintainer's request: Depth of Night bosses are random, so the target must not steer the deep relics; they have no known boss to be tuned to. Only the normal relics (3 normal slots, used where the boss is known) follow the target.

**Change.** With a target selected the scaling (damage-type factors, status factors, `mix_gain`, the avoid rule) applies to normal relic candidates only. Deep candidates are scored with the untargeted weights, exactly as with no target.

* *Seam:* `Optimiser::with_deep_weights(&WeightProfile)` in `core/src/optimise.rs`. `candidates_of` already scores every relic once, when the candidates are built (`weights.weight(hero, objective, id)` per effect); it now reads the weights of the relic's own class (`Candidate::deep`). The search, `score_builds`, `score_relics` and the exact optimiser all consume those per-candidate scores, so nothing else changed and no profile is merged or duplicated.
* *Stacking:* the rule is "a relic's contribution uses its own class's weight". An effect id can sit on a normal and on a deep relic with two different scores, and the groups read them as they read any scores: a `once` or exclusive group counts the best positive copy, a multiplicative family orders its copies by score per unit of rate (the module's different-`u` rule), additive effects sum. The search stays exact (bounds are per candidate), which a brute-force cross-check on inventories with class-rescaled scores confirms. One consequence: a deep relic that shares a stacking group with a now-stronger normal relic can lose its marginal value, so the deep slots are not always the untargeted ones (below), but each deep relic's own score is exactly its untargeted score.
* *App:* `/api/builds` builds the deep profile (`self.weights.mixed(hero, mix)`) only when a target is selected and passes it to the optimiser and to the per-objective scores; the cache key is unchanged. `target_fit` and the badge are for normal relics only (deep slots carry none). `/api/weights/contributions` already reads the untargeted build, so it needs no change and uses the same rule. A muted line under the target select says: "The target only steers normal relics. Deep of Night bosses are random, so deep relics ignore it."

**Measurement** (real `.co2` copy, ten heroes, nine targets, default mix 40 / 20 / 20 / 20, best owned vessel, top 1; 30 normal and 30 deep slots per target; `TE_FIT=1 target_effect`, `TE_DEEPDIFF=1` lists the changed deep slots):

| default mix, summed over 9 targets | normal weak-type relics | normal resisted-type relics | normal low-status relics | mean score under untargeted weights |
| --- | --- | --- | --- | --- |
| no target | 8 | 6 | 0 | 0 |
| all relics steered (previous update) | n/a | n/a | n/a | -22.1 % |
| normal relics only | 134 of 270 | 0 | 24 | -12.0 % |

Per target, normal weak-type relics (of 30), no target -> target: Tricephalos 0 -> 18, Gaping Jaw 0 -> 0 (low-status 0 -> 8), Sentient Pest 2 -> 27, Augur 2 -> 21, Equilibrious Beast 0 -> 20 (low-status 0 -> 8), Darkdrift Knight 2 -> 4 (low-status 0 -> 6), Fissure in the Fog 0 -> 15, Night Aspect phase 1 0 -> 18, phase 2 2 -> 11. Mean price per target: -15.0, -2.2, -20.1, -18.8, -19.3, -1.9, -12.6, -15.1, -2.9 %. The deep slots no longer pay for the target: the mean price falls from 22.1 % to 12.0 %.

Deep relics: weak-type 11 -> 11, resisted-type 15 -> 16 (summed over targets, the same relics up to stacking), builds (of 90) with a resisted or immune deep relic 17 -> 16: they are what the untargeted optimiser picks, by design. The deep slots are bit for bit the untargeted ones in 48 of 90 builds; in the others a deep relic changed only where it competes with a normal relic in a stacking group (in the Sentient Pest builds mostly the physical attack-rate family, whose normal copies now outweigh the deep ones).

Tests: per-class scores against brute force (`per_class_scores_keep_the_search_exact`), the deep part of a build independent of the normal class' scores without shared groups (`deep_part_ignores_the_normal_class_without_shared_groups`), the api (deep relic scores bit-identical to the untargeted run, normal ones scaled, no `target_fit` on deep slots), no target is unchanged (existing tests untouched).

Unverified: whether a player runs a known-boss expedition with deep relics in mind (they get the untargeted ones regardless); one inventory.
