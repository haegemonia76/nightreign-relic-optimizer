# Nightreign Relic Optimizer

Proposes relic builds for Elden Ring Nightreign from the relics a player actually owns. The currently selected hero shapes which builds are proposed. English only (UI and names).

## Language

**Hero**:
A playable Nightfarer (10 in total: Wylder, Guardian, Ironeye, Duchess, Raider, Revenant, Recluse, Executor, Scholar, Undertaker). Identified by `hero_type` 1-10 in the save.
_Avoid_: character, class

**Current hero**:
The hero whose relic list is open in the game. It is the hero builds are proposed for and applied to. Read once on demand, never tracked.

**Relic**:
An item owned by the player, with a relic type, up to 3 effects, and (deep relics only) up to 3 curses. Identified by its `ga_handle`. One relic can be equipped on several heroes at once.
_Avoid_: item, gem

**Deep relic**:
A relic that fits the deep slots of a vessel. Carries curses.

**Effect**:
An `AttachEffectParam` ID on a relic. Has a tier (value), a name and, possibly, stacking rules, all read from the game's own data.

**Stacking table**:
Data file `core/data/stacking.toml` mapping an effect id to `once` (a second copy adds nothing), `add` or `multiply`, with a `source` (`measured` in game, or `research`). The player can supply `stacking.toml` next to the weights override; it wins per id. Ids only, no game text. See ADR 0011.

**Curse**:
A negative effect carried by a deep relic. Scored with a negative weight.

**Vessel**:
A hero's relic container (Urn, Goblet, Chalice, ...). 6 slots: 3 normal and 3 deep, each with a colour. A relic's colour must match the slot colour, except colour 4 which accepts any. The vessel is a variable of the optimisation, not a given.
_Avoid_: chalice (that is one kind of vessel), urn

**Build**:
A vessel plus 6 relics (3 normal, 3 deep) that respect the slot colours, for one hero. Weapons and skills are out of scope.

**Preset**:
A named, saved vessel-and-relics assignment stored per hero in the save (up to 100). Applying a build in phase 1 means adding a preset; existing vessel loadouts are never overwritten.

**Objective**:
One of four things a build can serve: damage, survivability, support or exploration (Evergaol and great-enemy rewards, runes and loot, stamina and poise while exploring, starting items, light survival; ADR 0013). Each has its own weight profile. A build is optimised for a **Build mix** of objectives, not for one.

**Build mix**:
How much of a build should serve each objective: four shares (percentages, normalised to 1 by the server), objectives at 0 are off, at least one is on. The score of a build is the linear combination of the objectives' effect weights by their shares (`share x weight` summed per effect, then the stacking rules); a mix of one objective at 100 is that objective alone. Each build also reports its score under every active objective separately. Chosen in the UI with linked gauges (the active ones always sum to 100), kept in the page state, sent as `mix=damage:40,survivability:20,...`. The UI shows the best build; the API can return up to 10 (`count`). See ADR 0017.

**Pinned relic**:
A relic the player locked (padlock on a relic card) so that every build of the next run contains it. A pin is a relic (its `ga_handle`), not a slot: the optimiser picks its slot and the vessel. At most 5 pins per run (a free slot is left to optimise); they belong to the hero, profile, save and vessel selection they were made for and are sent as `pin=<handle>,<handle>`. Pinned relics score normally and are ignored by the diversity rule. See ADR 0019.
_Avoid_: favourite, fixed relic

**Excluded relic**:
A relic removed from the candidate pool of a run (`exclude=<handle>,...`, at most 300): it appears in no returned build. Excluding changes nothing else (stacking, mix, target, vessel ownership, pins). The UI does it for the player: a re-run excludes the relics of the shown build that are not locked, plus those excluded by earlier re-runs of the session. See ADR 0019.

**Replaced relics**:
The unlocked relics of the shown build that a re-run swaps for the best compatible alternatives not already rejected; the bar counts them ("N locked, M replaced so far"). Cleared with **Clear locks** and whenever the hero, the profile, the save or the vessel changes.

**Target**:
A Nightlord (boss, or one phase of it) a **Build mix** can be tuned to. Data file `core/data/targets.toml`: damage-taken modifiers per damage type and status resistances, from a community chart. The target steers the **normal** relics only (the 3 normal slots, used where the boss is known): the boss of a Depth of Night run is random, so deep relics are scored with the untargeted weights and carry no target badge. A target scales the weights of the matching typed attack effects (attack up, infusion, elemental follow-ups) by a bounded power curve of the boss's damage-taken modifier, and the status effects by the boss's resistance level, in every objective and more strongly the smaller the Damage share of the mix; a heavily resisted type gets a small negative weight, so a relic that only carries it is not proposed unless nothing else fits (ADR 0012, updates 2026-12-04 and 2026-12-05). Each normal relic of a build carries a `target_fit` (weak, resisted, low status resistance, resisted status, neutral), shown as a badge on its card. Chosen in the UI per page session, never stored.

**Weight profile**:
Versioned TOML data file mapping effects to weights, per hero and objective (shipped base in `core/data/weights/base.toml`, a first guess to be tuned). The player can supply an override file in the same format; it is merged on top key by key and wins. Scoring is the sum of `weight x value` over effects, curses negative, with the stacking rules: a **Stacking table** by effect id, then the data heuristic (ADR 0006, 0011); copies of a `multiply` effect multiply instead of adding. Format (`version = 1`): `[effects]` maps an effect id to a category name; `[scale]` maps an effect id to a factor (its tier) that multiplies any weight found through the effect's category (per-effect weights are used as written); `[default.<objective>]` and `[heroes.<hero>.<objective>]` each take an `effects` table (id = weight) and a `categories` table (category = weight). Hero keys are lowercase names, objective keys `damage`, `survivability`, `support`. Lookup for a hero, objective and effect: hero effect, hero category, default effect, default category, else 0. Effect ids unknown to the game data are returned as warnings, not errors; syntax and schema errors report line and column.

**Profile (save)**:
One populated entry (0-9) of a Nightreign save file; holds all heroes' relics and loadouts. The player picks which save file to work on.
_Avoid_: slot (ambiguous with vessel slot)

**Save file**:
`NR0000.sl2` (vanilla) or `NR0000.co2` (Seamless Co-op). Same format, AES-128-CBC BND4. `.co2` is the recommended write target; the `.sl2` is only edited after an explicit, per-action acceptance of the ban risk (ADR 0015).

**Game data**:
`regulation.bin` and the game's texts, read from the player's own installation at runtime. Never redistributed.

**Local app**:
A single Rust binary that finds the save and the install, reads them, optimises, and serves the web UI on localhost.

**Mod**:
A DLL (phase 2) loaded by me3 under Proton, outside EAC. Applies a chosen build to a vessel of the hero chosen in the app, in the running game's memory (ADR 0007, 0008). Refuses to initialise if EAC is detected, on an unknown game build, and refuses a real apply the user has not confirmed.

**Apply confirmation**:
The one-time acknowledgement, given in the app, that the mod may edit the running game. Kept as `mod-ack.toml` in the app's config directory; the app forwards a real apply or undo to the mod as `confirmed = true` only while it exists. A dry run never needs it. Replaces the `allow_apply` opt-in file next to the DLL (ADR 0014).

## Relationships

- A **Hero** has several **Vessels** (11 owned in the reference save) and up to N **Presets**.
- A **Build** targets exactly one **Hero** and one **Vessel**.
- A **Relic** can appear in the loadouts of several **Heroes**; ownership is not exclusive.

## Flagged ambiguities

- "character" was used for both **Hero** and the save **Profile**: use **Hero** and **Profile**.
- "slot" means a vessel slot or a save entry: use **vessel slot** and **Profile**.
