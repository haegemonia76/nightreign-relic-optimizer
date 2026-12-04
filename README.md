# Nightreign Relic Optimizer

Proposes relic builds for Elden Ring Nightreign from the relics you own, for the selected hero. Licensed GPL-3.0.

## Warning

- Works offline or in Seamless Co-op only. Never run modified saves or mods with Easy Anti-Cheat enabled.
- Editing save files can get an online account banned. Writes are limited to `.co2` saves (ADR 0002); `.sl2` is read-only.
- Always keep your own backup. The tool makes one before each write.
- Not affiliated with FromSoftware or Bandai Namco.

See `CONTEXT.md` and `docs/adr/`.

## In-game mod (phase 2, experimental)

A Rust DLL loaded by me3 as a native; for now it only logs that it loaded. Build and profile setup: `docs/mod-build.md`.

## Tuning the weights

Builds are ranked by weights: a number per effect (or per category of effects), per hero and objective. The shipped base values are a first guess. Change them in the app (the "Tune weights" panel under the builds, which edits the file below) or by hand.

The override file is `weights.toml` in `nr-optimizer/` inside your config directory: `~/.config/nr-optimizer/weights.toml` on Linux (`$XDG_CONFIG_HOME` when set), `%APPDATA%\nr-optimizer\weights.toml` on Windows. The app prints the exact path at startup, and `--weights FILE` uses another file. It is optional, read at startup, and merged on top of the base key by key: your entry wins, everything you leave out keeps its base value. Edits in the app are applied at once and saved to this file. The app rewrites the file with sorted keys and without comments; entries it does not touch are kept.

The format is the one of `core/data/weights/base.toml`. `[heroes.<hero>.<objective>.categories]` takes a category name and a weight, `[heroes.<hero>.<objective>.effects]` an effect id and a weight; `[default.<objective>...]` applies to every hero without its own entry. Heroes: `wylder guardian ironeye duchess raider revenant recluse executor scholar undertaker`. Objectives: `damage survivability support`. Curses use negative weights. Lookup for one effect, first hit wins: hero effect, hero category, default effect, default category, else 0.

Change one category for one hero and objective (Ironeye values `physical_attack` three times as much for damage):

```toml
version = 1

[heroes.ironeye.damage.categories]
physical_attack = 3.0
```

Weight a single effect id (effects without a game text show up as "Effect <id>" in the panel; here effect 6001400 counts 5 for every hero's damage builds, and effect 7000100 counts nothing for Wylder's survivability builds):

```toml
version = 1

[default.damage.effects]
6001400 = 5.0

[heroes.wylder.survivability.effects]
7000100 = 0.0
```

A broken file is ignored with a message (the base weights stay in use) and the app refuses to overwrite it until you fix it. Weights are limited to the range -1000 to 1000.
