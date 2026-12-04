# Nightlord target: re-score Damage builds against a boss

Status: accepted (issue #41). With ADR 0017 the target scales the Damage component of the build mix; points 5 and 6 below read "mix with a Damage share" instead of "Damage objective" / "Damage tab", and `objective=all` no longer exists. The scaling factors are a first guess, like the base weights. No game text here: boss names are UI strings of the maintainer's design, everything else is ids and numbers.

## Decision

1. **Data.** `core/data/targets.toml` holds, per target, the damage-taken modifier in percent for eight damage types (standard, slash, strike, pierce, magic, fire, lightning, holy; absent = neutral) and the status resistance numbers of poison, rot, bleed, frostbite, sleep and madness (`0` = immune, the chart's "-"; 154 low, 252 medium, 541 high). The numbers are copied from a community chart (a Google Sheet of boss damage negation and status resistance, cited in the file's `source` field); no prose from it. The shown "weakness" chip text is part of the design, not derived. Entries sharing a `group` are phases of one boss.
2. **Targets shipped.** Eight bosses: Tricephalos, Gaping Jaw, Sentient Pest (the moth's row), Augur, Equilibrious Beast, Darkdrift Knight, Fissure in the Fog and Night Aspect. Night Aspect has two entries, phase 1 and phase 2, because the chart has two rows; the select lists both phases and the detail panel switches between them. Other chart rows (Balancers, Standard-Bearers, Dreglord, the scorpion and the red moth) are not shipped.
3. **Mapping as data.** The same file maps damage types to the weight categories whose effects raise that damage, and statuses to effect ids:

   | Group | Chart types averaged | Weight category | SpEffect rate field of its effects |
   | --- | --- | --- | --- |
   | physical | standard, slash, strike, pierce | `physical_attack` | `physicsAttackRate` |
   | magic | magic | `magic_attack` | `magicAttackRate` |
   | fire | fire | `fire_attack` | `fireAttackRate` |
   | lightning | lightning | `lightning_attack` | `thunderAttackRate` |
   | holy | holy | `holy_attack` | `darkAttackRate` |

   Status buildup effect ids: poison 8110000-8110002, 8110010-8110012, 8690000; rot 8110400-8110402, 8110410-8110412, 8690200; bleed 8110100-8110102, 8110110-8110112; frostbite 8110500-8110502, 8110510-8110512, 8690300; sleep 8110200-8110202, 8110210-8110212, 8690400; madness 8690100. Categories are resolved to effect ids through the weight profile's own `[effects]` table, so an override that recategorises an effect carries over.
4. **Scaling** (`core/src/target.rs`, `TargetSet::scale`, a pure function returning a modified copy of the `WeightProfile`): a damage group multiplies the final weight of its effects by `1 + mean(modifier of its types) / 100` (+35 % gives 1.35, -50 % gives 0.5, neutral 1). The physical group averages its four types because the optimiser does not know a weapon's damage type. A status multiplies the weight of its buildup effects by the factor of the resistance level: immune 0, high 0.25, medium 0.6, low 1 (first guess; "low resistance" is not rewarded above neutral). The factor applies to the effect's final weight, whether it came from a category or a per-effect entry (`WeightProfile::with_factors`). Only the Damage objective is scaled; Survivability and Support are unchanged, and so is every effect outside the groups above (generic, conditional and all-element attack effects, curses). A build without a target uses the unscaled profile, so its scores are unchanged bit for bit. `core/src/optimise.rs` is untouched.
5. **API.** `GET /api/targets` lists targets (id, name, subtitle, group, phase, weakness, damage modifiers, status resistance and level). `GET /api/builds` accepts `target=<id>`; it applies to the Damage objective only (for `objective=all` the other two stay general purpose, for a single other objective it is ignored). The optimiser cache key includes the target, and each result and build carries `target` (the id, or null).
6. **UI.** The Target row (select, weakness chip, damage-taken and status-resistance chips, an "Optimized for" chip on the build) is enabled on the Damage tab only. The choice lives in the page state, not in a file.

## Consequences

- Against a target a build's score changes only through the effects above; the score is no longer comparable to a general-purpose score.
- The status factors and the physical average are guesses, to be tuned the same way as the weights. A player-supplied targets file is not supported yet.
- The chart is community data and may be wrong or change with game patches; the numbers are not checked against the game files.

7. **No card picker.** A first version also had a 'Browse targets' card grid; the maintainer removed it because it duplicated the select. The select and the detail panel are the only way to choose a target.
