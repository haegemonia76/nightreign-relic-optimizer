# Nightreign Relic Optimizer

Proposes relic builds for Elden Ring Nightreign from the relics you own, for the selected hero. Licensed GPL-3.0.

## Warning

- Works offline or in Seamless Co-op only. Never run modified saves or mods with Easy Anti-Cheat enabled.
- Editing save files can get an online account banned. The `.co2` (Seamless Co-op) is the recommended target. The online `.sl2` is only edited after you explicitly accept the ban risk for that action (ADR 0015).
- Always keep your own backup. The tool makes one before each write.
- Not affiliated with FromSoftware or Bandai Namco.

See `CONTEXT.md` and `docs/adr/`.

## Disclaimer

This is a hobby tool, provided "as is", without warranty of any kind. It is not affiliated with, endorsed by or connected to FromSoftware or Bandai Namco. Use it at your own risk.

Editing the online save (`NR0000.sl2`) can get your account suspended or banned, and any edit of a save can corrupt it. The app only edits the `.sl2` after you tick an explicit acceptance of that risk, every time; it writes a backup first. The author and contributors are not responsible for any ban, suspension, lost save, loss or damage resulting from the use of this software. Whether the online services react to an edited `.sl2` has not been verified. This section is a plain-language disclaimer, not legal advice.

## In-game mod (phase 2, experimental)

A Rust DLL loaded by me3 as a native. With the app it can apply a build to a vessel in the running game's memory (dry run by default, undo available, no save file is written on this path).

**Offline, Seamless Co-op or private servers only. Never with Easy Anti-Cheat, never via `start_protected_game.exe`; ban safety cannot be guaranteed.** Install, me3 profile, confirmation, troubleshooting: `docs/mod-install.md`. Build: `docs/mod-build.md`. After a game update: `docs/mod-updates.md`.

### Connecting the app and the mod

The app opens a loopback-only link (`127.0.0.1`) for the mod at startup and writes `nr-link.json` (port and a per-run token) into a folder. The mod reads that file from **its own folder** (the folder of `nr_mod.dll`), so point the app there:

```sh
nr-app --link-dir <folder of nr_mod.dll>
```

Without `--link-dir` the file goes to `nr-optimizer/mod/` in your config directory (`~/.config` on Linux, `%APPDATA%` on Windows); copy it next to the DLL after every start of the app. The path is printed at startup. `--link-port N` fixes the port. The file changes on every start, so start the app first, then the game. The header shows `Mod: waiting for the game`, then `Mod: connected` with the mod and game versions.

With the mod connected:

- **Hero:** the picker takes the hero the game shows once, when the mod first connects, and labels it "(from game)". After that the selection is yours; **Use game hero** reads it again on demand.
- **Apply in game** (next to **Add preset to save** on every build) sends the build to the mod. It is enabled only while the mod is connected and no Easy Anti-Cheat process is detected; the hero is the one chosen in the app, and you apply from the Hold with the Relic Rites screen closed (the mod does not detect screens, ADR 0008). **Dry run** makes the mod check the build and change nothing. The result states that the game path was used and that no save file was modified; this path never edits any save.
- A real apply (and undo) needs a one-time confirmation in the app that the mod may edit the running game, given inside the first apply dialog (`mod-ack.toml` in the app's config directory, `docs/mod-install.md`); without it the app answers `confirmation_required` and does not contact the mod. Dry runs never need it. A timeout reads "the mod did not answer"; the UI never shows success it did not get.

`POST /api/mod/apply` takes `{profile, hero, vessel_id, relics: [6], dry_run}` for the loaded profile, `GET /api/mod/ack` / `POST /api/mod/ack {accept}` / `DELETE /api/mod/ack` read, give and withdraw the confirmation, and `GET /api/state` has a `mod` object with the connection, versions, latest hero and screen, `apply_confirmed`, and the Easy Anti-Cheat scan.

## Tuning the weights

The app shows the best build for a **build mix**: gauges for Damage, Survivability, Support and Exploration that always add up to 100 (move one and the others follow; switch an objective off to leave it out, at least one stays on; lock up to two rows with the padlock to keep their percentage while you move the others). A build is scored as the blend of the objectives' weights by their shares, and each build shows its score under every active objective. The Target (Nightlord) applies to the Damage share only. Like some relics of the build but not others? Lock them with the padlock on each relic card (up to 5) and press **Re-run**: the locked relics stay, and every unlocked relic is replaced by the best compatible alternative from your whole inventory that was not already rejected; each further **Re-run** replaces them again (`&pin=<handle>,<handle>&exclude=<handle>,...`, ADR 0019). **Clear locks** starts over. The API can still return several builds (`count`, 1 to 10). While builds are recomputed the page keeps the previous ones (dimmed) and shows placeholders only if it takes a moment. API: `GET /api/builds?...&mix=damage:40,survivability:20,support:20,exploration:20&count=5` (see ADR 0017).

Builds are ranked by weights: a number per effect (or per category of effects), per hero and objective. The shipped base values are a first guess. Change them in the app (the "Tune weights" panel under the builds, which edits the file below) or by hand.

The override file is `weights.toml` in `nr-optimizer/` inside your config directory: `~/.config/nr-optimizer/weights.toml` on Linux (`$XDG_CONFIG_HOME` when set), `%APPDATA%\nr-optimizer\weights.toml` on Windows. The app prints the exact path at startup, and `--weights FILE` uses another file. It is optional, read at startup, and merged on top of the base key by key: your entry wins, everything you leave out keeps its base value. Edits in the app are applied at once and saved to this file. The app rewrites the file with sorted keys and without comments; entries it does not touch are kept.

The format is the one of `core/data/weights/base.toml`. `[heroes.<hero>.<objective>.categories]` takes a category name and a weight, `[heroes.<hero>.<objective>.effects]` an effect id and a weight; `[default.<objective>...]` applies to every hero without its own entry. Heroes: `wylder guardian ironeye duchess raider revenant recluse executor scholar undertaker`. Objectives: `damage survivability support exploration`. Curses use negative weights. Lookup for one effect, first hit wins: hero effect, hero category, default effect, default category, else 0.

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

## Stacking test presets

`nr-app test-presets` prepares the in-game tests that settle how effects stack (ADR 0006: triggered effects, the left-most clash rule, multiplicative attack, curses). It builds named test loadouts from the relics you own and, on request, adds them to your `.co2` as presets; you equip them from Relic Rites > All Presets and read the values on the stats screen.

```sh
# Dry run: prints the plan and writes test-sheet.md (a results table to fill in)
nr-app test-presets --save NR0000.co2 --out .
# Add the presets (close the game first; a backup is written next to the save)
nr-app test-presets --save NR0000.co2 --write
# Delete the test presets again (names starting with "T9 ", "T3 ", "T6 ", "T2 ")
nr-app test-presets --save NR0000.co2 --remove-tests --write
```

`--hero N` restricts the loadouts to one hero (default: Wylder, then Ironeye, then the others, per test), `--profile N` picks the profile and `--game-dir DIR` the install. Presets whose name already exists are never added twice, and this command never writes `.sl2` saves.
