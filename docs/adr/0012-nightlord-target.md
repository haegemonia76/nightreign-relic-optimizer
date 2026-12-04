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
6. **UI.** The Target row (select, weakness chip, damage-taken and status-resistance chips, an "Optimized for" chip on the build) is enabled on the Damage tab only. The choice lives in the page state, not in a file.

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
