# Phase 2 (in-game mod) is feasible as an me3 native DLL; apply in memory by calling the game's own setters

Spike for issue #22, run 2026-12-04 on the reference machine (Linux, Steam, `GE-Proton11-7`, game 1.03.3.0). Nothing was launched against the real game: no Nightreign process, no EAC, nothing touched in `compatdata/2622380`, saves or the install dir (all reads). Every claim carries its source and a status: **VERIFIED** (observed or reproduced here), **INFERRED** (reasoned from verified facts or community reports), **UNKNOWN** (not established; see "What the maintainer must test").

## Decision

**GO, conditionally.** Ship phase 2 as a Rust `cdylib` loaded by me3 (ModEngine 3) as a native, never through `start_protected_game.exe` / EAC. The mod:

1. refuses to initialise unless it can prove it runs under me3 and not under EAC (fail closed);
2. talks to the local app (ADR 0004) over `127.0.0.1`;
3. finds `GameDataMan` by byte pattern, reads the current hero and the preset/vessel data, detects the relic screen by hooking the game's own relic-dialog classes (found by RTTI);
4. applies a build in memory by writing a preset slot and calling the game's own vessel/preset setters, the same calls the game makes when the player picks a preset.

The blocking unknowns are runtime-only (layout assumptions, EAC-positive detection signals, the in-game result) and need the maintainer, but every step before them is de-risked. Do **not** build on `fromsoftware-rs` (licence, see risk 3).

## Evidence table

| # | Claim | Status | Source |
|---|---|---|---|
| 1a | `GE-Proton11-7` loads a plain Windows DLL into a Windows process in a fresh prefix, outside Steam and EAC | VERIFIED | `/tmp/modspike/hello`, `run/hello.log` ("DLL_PROCESS_ATTACH", worker thread ran) |
| 1b | DLL (inside Wine) to host TCP and host to DLL TCP on `127.0.0.1` both work, directly under Proton | VERIFIED | `host.py`: host received `hello-from-dll`, DLL received `hello-from-host-client` |
| 1c | Same two directions work inside the Steam Linux Runtime 4 container, the exact stack me3 uses | VERIFIED | `host2.py` via `SteamLinuxRuntime_4/_v2-entry-point` + `GE-Proton11-7`, exit 0 |
| 1d | A `version.dll` proxy is loaded and its export called only with `WINEDLLOVERRIDES="version=n,b"`; without the override Wine's builtin wins | VERIFIED | `/tmp/modspike/proxy`, `run2/proxy.log` |
| 1e | The maintainer already runs Nightreign through me3 0.13.0 under `GE-Proton11-7`, launching `nightreign.exe` directly (no EAC), with a native DLL loaded early; 5 logged runs, 0 WARN/ERROR lines | VERIFIED | `~/.local/share/me3/logs/nightreign-mapvar-weapons/*.log`; `localconfig.vdf` app 2622380 `LaunchOptions` = `me3 launch --game nightreign -p nightreign-mapvar-weapons`; profile `~/.config/me3/profiles/nightreign-mapvar-weapons.me3` |
| 1f | A different native in his profile (`custom_drop_fxrs.dll`) fails `LoadLibrary` with error 998 and is commented out | VERIFIED (fact), UNKNOWN (cause) | comment in the same `.me3` profile |
| 1g | me3 handles EAC transparently ("no need to rename/symlink any exes to bypass EAC") | INFERRED (user report) | <https://github.com/garyttierney/me3/discussions/121> |
| 2a | The EAC bootstrapper is `start_protected_game.exe`, has a Wine code path, and reads `EOS_USE_ANTICHEATCLIENTNULL`, `EOS_ANTICHEAT_BOOTSTRAPPER_*`, `-anticheat_settings=` | VERIFIED | `strings` on the install's `start_protected_game.exe`; `easyanticheat/settings.json` (`"executable": "nightreign.exe"`) |
| 2b | `nightreign.exe` itself contains the `EOS_AntiCheatClient_*` API names (client session lives in the game process) | VERIFIED (strings), INFERRED (dynamic resolution from `EOSSDK-Win64-Shipping.dll`) | `strings nightreign.exe` |
| 2c | The EAC service is installed by `EasyAntiCheat_EOS_Setup.exe` | VERIFIED | `easyanticheat/install_easyanticheat_eos_setup.bat`, `install_script.vdf` |
| 2d | Exact module/process names visible from inside the game when EAC is active | UNKNOWN | cannot be observed without running with EAC, which is out of scope |
| 2e | FromSoftware forbids altering programs/game data/save data and runs EAC "for the purpose of preventing" those acts | VERIFIED (text) | ToS articles 10 and 11, <https://nightreign.eldenring.jp/termsofservice_en.html> |
| 2f | Seamless Co-op author states it cannot ban because it never connects to FromSoftware servers and uses separate saves | VERIFIED (statement), INFERRED (that it is true) | Nexus page "Can this ban me?", <https://www.nexusmods.com/eldenringnightreign/mods/3> |
| 3a | Ghidra 12.2 is available through `mcp__rea_*`; `nightreign.exe` opened (sha256 `9545e873...e8b3a`), but auto-analysis of 118 MB did not finish inside two 250 s calls, so no Ghidra results are used | VERIFIED | `mcp__rea_open_binary`, `mcp__rea_binary_overview` timeouts |
| 3b | Substitute: Python + capstone over the PE on disk (RTTI, vtables, xrefs). Code disassembles cleanly; some functions carry Arxan junk and need care | VERIFIED | `/tmp/modspike/{scan,rtti,nrdis,refs,globals}.py` |
| 3c | Community byte patterns for `GameDataMan` and the hero getter match exactly once in this build | VERIFIED | `scan.py` (below) |
| 3d | RTTI classes for the relic screen exist (`AntiqueEquipDialog`, `AntiqueStandPresetDialog`, `AntiquePresetNameEditDialog`, `AntiqueDialogBase`, `AntiqueStandViewItemList`, `CSAtqGaitemIns`, `CSGaitemImp`, `CSMenuManImp`, `PlayerGameData`, `EquipInventoryData`, `CSMenuProfileSaveLoad`) with resolvable vtables | VERIFIED | `rtti.py` (below) |
| 3e | In-memory preset array uses the same layout as the save preset (80 bytes; vessel `+0x2C`, six handles `+0x30`, FILETIME `+0x48`) | VERIFIED (accessor code), INFERRED (that it is the same data at runtime) | disassembly of `0x1dfb10` and its callers (below); save side `core/src/save/profile.rs` |
| 3f | The game's own "equip preset" sequence is three setter calls on that container | VERIFIED (code shape), INFERRED (parameter meaning) | call site near RVA `0xb4c4c9` |
| 3g | Current hero byte at `PlayerGameData+0xC7` | INFERRED (two independent code paths + community comment) | `0xb4c541`, `client/src/hero.rs` in `SplenectomY/nightreign-archipelago` |
| 3h | `fromsoftware-rs` has no Nightreign runtime structures, only param definitions, and is licensed MIT/Apache "NON-AI" (field-of-use restriction, not GPL-compatible) | VERIFIED | `crates/nightreign/src/lib.rs` is `pub mod param;`; `LICENSE-MIT-NON-AI` clause 1-2 |
| 4a | `.co2` write with the game closed is already shipped; the game rewrites the save from memory on its own schedule | VERIFIED (phase 1, ADR 0002), INFERRED (autosave cadence) | ADR 0002 |
| 4b | Saves edited with "impossible" relics get banned online; "realistic" edits are reported both clean and banned | INFERRED (community) | Steam threads below; Arucardx README |

## Risk 1: loading a DLL under Proton, outside EAC

How existing mods do it:

- **me3 natives (the path to use).** `me3 launch` resolves the Proton tool, wraps it in the Steam Linux Runtime, starts `me3-launcher.exe`, which starts `nightreign.exe` directly and injects `me3_mod_host.dll`; the host loads `[[natives]]` DLLs, optionally `load_early`, and can neuter Arxan (`dearxan`) before the entry point. VERIFIED from his log: `Attaching to ELDEN RING NIGHTREIGN 1.03.3.0 Worldwide`, `1792 stubs found`, `Arxan is now neutered`, then the `cl_server_redirector` native logs `Loaded`. The EAC bootstrapper is never involved because Steam's launch option is replaced by the `me3` command.
- **Seamless Co-op (`nrsc`)** ships its own launcher `nrsc_launcher.exe`, runs the game from its own exe, never reaches EAC or FromSoftware servers and uses separate saves (Nexus page, PC Gamer: <https://www.pcgamer.com/games/action/if-you-want-to-play-elden-ring-nightreign-in-a-duo-the-seamless-co-op-mod-is-already-out-dead-simple-to-use-and-it-wont-mess-up-your-vanilla-save>). It is also usable as an me3 native (me3 discussion above).
- **Proxy DLLs** (`dinput8.dll`, `version.dll`, `winhttp.dll`): VERIFIED to work under this Proton only with a `WINEDLLOVERRIDES` entry. The maintainer already uses that pattern for another game (`winhttp=n,b`). Not recommended here: it requires editing launch options and forwarding every export of the proxied DLL; me3 needs none of that.

Toolchain on the reference machine (read-only survey):

- Installed: `rustup` stable with std for `x86_64-pc-windows-msvc`, `cargo-xwin 0.24.1` with a populated cache `~/.cache/cargo-xwin` (MSVC sysroot), `lld-link`, `llvm-dlltool`, `clang-cl`.
- Missing: Rust target `x86_64-pc-windows-gnu`, `x86_64-w64-mingw32-gcc`. `clang --target=x86_64-w64-mingw32 --sysroot=/usr/x86_64-w64-mingw32/sys-root/mingw` fails to link (`lld: unable to find library -lgcc`). I installed nothing.
- Working build, offline, 0.2 s: `cargo xwin build --release --target x86_64-pc-windows-msvc --offline`. This is the supported route for the mod.
- Proton from `~/.local/share/Steam/compatibilitytools.d/GE-Proton11-7-x86_64` (`version` file: `1789520217 GE-Proton11-7`). Run with `STEAM_COMPAT_DATA_PATH=/tmp/modspike/pfx` and `STEAM_COMPAT_CLIENT_INSTALL_PATH=~/.local/share/Steam`; the maintainer's prefix was never referenced.
- Inside the container route: `SteamLinuxRuntime_sniper` fails (its Python 3.9 lacks `typing.Self`, needed by `GE-Proton11-7`'s scripts); `SteamLinuxRuntime_4` works. me3's log names `require_tool_appid: 4183110`; mapping that id to `SteamLinuxRuntime_4` is INFERRED.

Test programs (not committed, under `/tmp/modspike`): `hello.dll` (DllMain logs to a file, a thread connects to a host listener and also listens for the host) and `loader.exe` (`LoadLibraryA`). Result in both runs: attach logged, `client reply from host: hello-from-host`, `server got hello-from-host-client`. One more caveat: the test used the Windows loader of `loader.exe`, not me3 injection; me3 injection itself is VERIFIED by the maintainer's logs, the combination "our DLL as an me3 native" is UNKNOWN until the maintainer runs it (test 1 below).

## Risk 2: EAC detection and the refuse-to-initialise guard

What the install shows (VERIFIED): `start_protected_game.exe` is the EOS EAC bootstrapper with Wine support; `nightreign.exe` carries the `EOS_AntiCheatClient_*` names; `easyanticheat/settings.json` points to `nightreign.exe`. What is UNKNOWN: which of {parent process, module names, env vars, command line} change inside the game process when it is started through EAC, because that cannot be observed without running with EAC.

Guard design (fail closed, positive proof required, all checks at `DllMain` time on a spawned init thread, never inside the loader lock):

1. **Positive: me3 host present.** `GetModuleHandleW("me3_mod_host.dll")` must succeed. me3 never starts EAC (1e, 1g). No host module: do not initialise.
2. **Negative: parent chain.** Walk parent process ids with a Toolhelp snapshot; any ancestor image named `start_protected_game.exe` (case-insensitive): refuse.
3. **Negative: modules.** Enumerate loaded modules; any name matching `EasyAntiCheat*` (the EAC client; the bootstrapper log and `EasyAntiCheat_EOS_Setup.exe` use this prefix): refuse. `EOSSDK-Win64-Shipping.dll` alone must NOT refuse: it is loaded without EAC too (the maintainer's `cl_server_redirector` log shows `EOS SDK loaded` in an me3 run).
4. **Negative: command line / environment.** Any `-anticheat_settings` argument or `EOS_ANTICHEAT_*` variable: refuse. (`EOS_USE_ANTICHEATCLIENTNULL` selects the null client, so it is neutral.)
5. **App side double check.** The local app scans `/proc/*/cmdline` for `start_protected_game.exe` and `EasyAntiCheat`; if found it tells the mod to stay inert and shows a warning. Checks 2-4 are pure functions over lists of names, so they are unit-testable without any game.
6. Re-check every time the link to the app is established; never cache a pass across game restarts.

Refusal means: no hooks, no memory reads, no socket, one log line. Checks 2-4 are best effort because of 2d; check 1 is the real protection, and this is why the design relies on a positive launch proof rather than on detecting EAC.

Ban-risk assessment:

- Seamless Co-op is the reference for "modded but safe": it never connects to FromSoftware servers, so EAC and the online services never see the modification (author's own statement; PC Gamer above). VERIFIED statement, INFERRED truth.
- FromSoftware's stance is in the ToS: altering the program, game data or save data is prohibited and EAC exists to detect it (articles 10, 11). VERIFIED text. A mod that edits the equipment state is "altering game data" in the ToS sense whatever the intent. INFERRED reading.
- Reported consequences of modding with online access: a 180-day ban notice for "an attempt to modify the game" after save edits mixed with Seamless and a boss-arena mod (<https://steamcommunity.com/app/2622380/discussions/0/766311475521335998>); community split between "impossible relics" (banned) and "realistic" relics (often unflagged) (<https://steamcommunity.com/app/2622380/discussions/0/690868475627863953>; Arucardx's relic editor README: "I do not recommend using modified relics in online-mode. This can always lead to a ban"). INFERRED: there is no public rule for what is safe.
- The maintainer's own profile sets `start_online = true` and redirects the game to a third-party server (`cl_server_redirector.ini`). That is not FromSoftware's service, so retail ban risk does not apply there, but it must not be assumed for anyone else.
- Position for this product (INFERRED, opinion): the mod is offline/co-op/private-server only. It must refuse when it cannot prove that, as designed above, and the docs must say that using it on the retail online service is the player's risk and against the ToS.

## Risk 3: reading the current hero, the relic screen and applying a preset in memory

### Method

No Ghidra results (3a). Substitute: RTTI plus capstone, verified against the on-disk PE of the reference install (build 1.03.3.0, sha256 `9545e8732919bb6a63904cb73223641b3c4f9a67869be5722612acca413e8b3a`, image base `0x140000000`). All addresses below are RVAs for this build only; patterns are what must ship.

### Community research used

- `SplenectomY/nightreign-archipelago` (MIT, commit `be2029a`, Oct 2026): `client/src/aob.rs`, `grant.rs`, `hero.rs`, `hp.rs` give working in-process patterns for 1.03.x and the facts "`GameDataMan` slot, `+8` is player data" and "hero byte at `[object+0x5A0]+0xC7`".
- `vswarte/fromsoftware-rs`: Nightreign crate contains only generated param definitions (`ANTIQUE_STAND_PARAM_ST`, `EQUIP_PARAM_ANTIQUE_ST`, `ATTACHEFFECT_PARAM_ST`); its Elden Ring crate has `GameDataMan`, `PlayerGameData`, `CSMenuMan` and `gaitem` structures that are only analogies. Licence `MIT/Apache NON-AI` forbids AI training/derived use and cannot be combined with a GPL-3.0 repository developed with AI assistance: do not depend on it or copy from it (it was only inspected here).
- `tremwil/dearxan` (Apache-2.0) is the Arxan neutering library behind me3's `disable_arxan`.
- Cheat Engine tables (<https://github.com/kwwsyk/Elden-Ring-Nightreign-Cheat-Table>, FearLess Relic Editor thread <https://fearlessrevolution.com/viewtopic.php?t=35266>): CE entries use build-specific `nightreign.exe+offset` chains, so they are not usable; they show only that relic effect ids are editable in memory ("takes effect after reloading the area").
- Public repos with relic tooling (`tonydavis629/nightreign-relic-vault`, `Aaryam-S/Nightreign-Relic-Manager`, `Doublemoses/NightreignRelicEditor`, ...) work on the save file, not on memory. No public in-memory relic-preset documentation was found. UNKNOWN whether any exists.

### Verified findings (this build)

Patterns (from archipelago, re-verified): each matches exactly once in `.text`.

| Name | Pattern | Match RVA | Resolved |
|---|---|---|---|
| `GameDataMan` slot | `48 8B 0D ?? ?? ?? ?? F3 48 0F 2C C0` | `0x1fd598` | global at RVA `0x3c078d0` (`.data`) |
| hero getter | `48 8B 81 A0 05 00 00 48 85 C0 74 ?? 0F B6 80 C7 00 00 00 C3` | `0x66c320` | reads `[rcx+0x5A0]` then byte `+0xC7` |
| `WorldChrMan` slot | `48 8B 05 ?? ?? ?? ?? 0F 28 F1 48 85 C0` | `0x3e0ace` | global at RVA `0x3c0f0a8` |

RTTI vtables (relic screen; `rtti.py`): `AntiqueStandPresetDialog` vtable `0x2c4d520` (27 virtuals, instance size `0x3580` from its deleting destructor), `AntiqueEquipDialog` `0x2c4b078` (40), `AntiquePresetNameEditDialog` `0x2c4caa0` (29), `AntiqueDialogBase` `0x2c4a6e8` (40), `AntiqueStandViewItemList` `0x2c46de0`, `CSAtqGaitemIns` `0x2c321d0`, `CSMenuManImp` `0x2c3ad00`, `PlayerGameData` `0x2be6e28`, `EquipInventoryData` `0x2be4a40`, `CSMenuProfileSaveLoad` `0x2c433e8`. This is the same RTTI route Seamless Co-op relies on (its changelog 1.11: "fail to find certain RTTI information").

Preset container (`GameDataMan -> [+8] -> [+0x6F8]`, the chain appears at `0x9300b0` and `0xb4c488`/`0xb4c4ac`; `[+8]` being `PlayerGameData` is INFERRED from archipelago's "GameDataMan+8"):

- `0x1dfb10 get_preset(container, i)`: returns `align8(container+0x30) + i*0x50` when `0 <= i < [container+0x1F78]`, else null. The 80-byte stride and 100 slots (`0x1F48 / 0x50 = 100` plus 8 bytes) match our save parser's `PRESET_SIZE = 80` and 100 presets. 12 call sites (`0x7ec92b, 0x897d1c, 0x915e88, 0x9220a5, 0x9300e6, 0x9313d1, 0x9326d3, 0x9333a8, 0x9d4e59, 0x9d5fab, 0xb4c4c9, 0xb4c6f2`).
- Fields the game reads from an entry: byte `+0` (validity), `+0x2C` vessel id, `+0x30` six handles (24 bytes), `+0x48` FILETIME. Save side (`core/src/save/profile.rs`): `valid` at `+0`, vessel at `+0x2C`, handles at `+0x30`, FILETIME at `+0x48`. Identical.
- Hero records live in a red-black tree at `container+0x20`, keyed by the hero byte (node `+0x20`): `+0x29` current preset index (`-1..99` accepted), `+0x2C` current vessel id. Vessel loadouts are 28-byte records (id + six handles), matching `VESSEL_SIZE = 28`.
- Setters: `0x1dfdc0` writes 24 bytes of handles into the vessel record found for `(vessel id, hero)`; `0x1dfe00` sets the hero's current vessel id; `0x1dfe60` sets the hero's current preset index; `0x1df9f0` reads it. Parameter names are INFERRED from register use.
- "Equip preset" sequence at the call site containing `0xb4c4c9` (function entry not recovered, Arxan junk before it): `preset = get_preset(c, selected index of hero)`, then `set vessel relics(vessel = preset+0x2C, handles = preset+0x30, hero)`, `set current vessel(hero, preset.vessel)`, `set current preset index(hero, idx)`, then compares the hero with `PlayerGameData+0xC7`. So an in-memory apply is these three calls (plus writing a preset slot if a stored preset is wanted).

### What indicates "relic list open for hero X"

INFERRED, not observed: the relic screen is the `Antique*Dialog` family. The update virtual of `AntiqueStandPresetDialog` (vtable slot 2, RVA `0x930370`) uses `this+0xEB8`, `+0x17B9`, `+0xC29`, `+0x2C30`; `this+0x295C` is a selected index. Plan: hook one stable virtual of `AntiqueEquipDialog` (`0x91c850`) or `AntiqueDialogBase` (`0x913d30`), record `this` while it keeps being called, treat "no call for N ms" as closed, and read the hero from `PlayerGameData+0xC7`. Whether that byte follows the hero shown in the relic screen (vs the hero last selected in the hold) is UNKNOWN. Fallback: the app already lets the player confirm the hero (CONTEXT.md "current hero": read once on demand).

### Unknowns that block code

- Parameter and struct meaning above is read from code only; no runtime memory was observed. A wrong assumption crashes the game: all slices use a read-only probe first.
- The recency counter (`+3`) and name (`+4`, 18 UTF-16 units) semantics in memory are assumed equal to the save; the game's own "create preset" function (callers `0x9d4e59`/`0x9d5fab` are candidates) is not identified.
- The thread the game expects these calls on (menu/task thread) is not identified; applying from the mod's socket thread is unsafe. Use the game's task system or a hook on a per-frame function.
- UI refresh: the open dialog may cache the old vessel data; closing/reopening or a refresh call may be needed. UNKNOWN.

## Risk 4: mutating the in-memory preset vs writing the save and reloading

| | Save write + reload (phase 1, ADR 0002) | In-memory apply (phase 2) |
|---|---|---|
| Game state | game must be closed; reload by restarting or switching profile | immediate on the relic screen |
| Integrity | AES-128-CBC container with recomputed checksum, byte-exact round trip verified (issue #2, ADR 0002) | no checksum involved; the game serialises its own memory on its next save |
| Desync | none while closed; if the game runs it overwrites us on its next save (hence "refused while running") | the game's own write-back persists the change, so no desync by construction, provided we only call its setters |
| Server-side check | none known; bans tie to the content of saved data (impossible relics) | same content rules; additionally relic effects can be replicated to peers in online sessions: INFERRED |
| Detection surface | file edit, seen by EAC only if EAC runs on that save | code injection; invisible to EAC only because EAC is not running (risk 2) |
| Failure mode | corrupted save (backup + dry-run mitigate) | game crash, or a half-applied loadout (snapshot + restore mitigate) |
| Legality of result | must obey vessel colours and ownership | same; the optimiser already guarantees it, the mod must re-validate before writing |

Recommendation: keep phase 1 as the safe path for `.co2` and the fallback everywhere; use the in-memory path for the live apply and for `.sl2` players, always through the game's setters and only after validation, with a one-step undo that restores the snapshot taken before the apply. Never write handles that are not in the player's inventory (equipment inventory lookup `EquipInventoryData` is the check to add).

## Slice breakdown (proposed tickets)

1. **Mod scaffold (`mod/`).** Rust `cdylib` for `x86_64-pc-windows-msvc`, built with `cargo xwin --offline`, GPL-3.0, no game code. Logs one line to a file from `DllMain`'s init thread. *AC:* reproducible build command in docs; maintainer's me3 profile loads it and the log line appears; unloads cleanly on exit.
2. **EAC guard.** Pure functions over (parent chain, module names, command line, env) plus the positive me3-host check; Windows glue; app-side `/proc` scan. *AC:* unit tests for each refuse path and the allow path; manual test shows the mod inert when the host module is missing (run the DLL with a test exe); no hook installed on refusal.
3. **Local link.** Mod connects to `127.0.0.1:<port>` read from a file the app writes next to the DLL; versioned JSON messages (hello with game version and build hash, ping, `current_hero`, `apply`). *AC:* reconnect after app restart; ignores non-loopback; works inside the me3 container (maintainer test 2); the spike's two-direction test is kept as a fixture design.
4. **Signature layer.** Pattern scan with uniqueness check, version gate (refuse on unknown build), `scripts/verify-signatures` that checks all patterns against `NR_GAME_DIR`'s `nightreign.exe` offline. *AC:* all patterns match exactly once on 1.03.3.0; mod refuses with a clear message on a changed exe.
5. **Read-only probe.** Resolve `GameDataMan`, read `PlayerGameData+0xC7`, the preset container and hero tree; stream to the app. *AC:* with the game on the title/hold, values match the `.co2` parsed by `nr-core` after the game saves (hero, current vessel, preset count and one preset's handles).
6. **Relic-screen detection.** RTTI vtable lookup at start, hook one `AntiqueDialogBase`/`AntiqueEquipDialog` virtual. *AC:* events "relic list opened/closed for hero X" for at least three heroes; no crash over a 30-minute session (maintainer test 3).
7. **In-memory apply.** Validate (colours, ownership, hero), snapshot, write a preset slot, call the three setters on the game's thread, refresh UI; undo. *AC:* the applied build is shown on the relic screen, persists after the game's save and restart, undo restores the snapshot; dry-run mode logs the intended writes without writing.
8. **App integration.** "Apply in game" next to "Add preset to save"; hero comes from the mod when connected, otherwise from the picker. *AC:* both paths work; the UI states which was used and that `.sl2` is not modified.
9. **Release hygiene.** Docs for the me3 profile, the offline/co-op-only warning, the licence note on `fromsoftware-rs`, pattern-drift procedure after game updates.

Slices 1-3 are independent of game memory and can start now. 4-6 are read-only. Only 7 mutates the game.

## What the maintainer must test himself (minimum)

All with EAC off (me3 launch), never through the Steam Play button.

1. **Native loads.** Add the hello DLL built from `/tmp/modspike/hello` (or slice 1's DLL) as a `[[natives]]` entry in a copy of his me3 profile; start the game to the title screen and confirm the log line. Keep the failing `custom_drop_fxrs.dll` disabled (its error 998 is unexplained).
2. **Localhost from inside me3.** With a listener on `127.0.0.1` on the host, confirm the DLL's connection arrives, and the reverse direction. (Reproduced here with Proton alone and with the Steam Linux Runtime 4 wrapper, not with me3's own launcher.)
3. **Read-only probe values** (after slice 5): hero, current vessel and preset count against the `.co2`. First moment real memory layout is checked.
4. **Hero byte vs relic screen** (after slice 6): does `PlayerGameData+0xC7` equal the hero whose relic list is open, after switching heroes in the hold?
5. **Apply** (after slice 7) on a `.co2` profile he can lose, with a backup.
6. The EAC-positive guard paths cannot be tested without EAC and must not be: they stay covered by unit tests and by the fail-closed positive check.

## Rejected and revisited

- **Proxy DLL loader as the primary route:** works (1d) but needs launch-option edits and export forwarding; me3 is already installed and verified in his setup.
- **Raw `WriteProcessMemory` injection from the app:** needs EAC to be off anyway, offers nothing over an me3 native and no in-process hook point.
- **Ghidra via REA as the analysis tool:** available (3a) but the first analysis of this binary exceeds the call limits; use it in a long-running session for slices 5-7 (`mcp__rea_open_binary` then wait for auto-analysis, then decompile the functions named above).

## Reproduction (commands run)

- Survey: read-only `ls`/`strings`/`grep` on the install, `~/.config/me3`, `~/.local/share/me3/logs`, `localconfig.vdf`.
- Build: `cd /tmp/modspike/hello && cargo xwin build --release --target x86_64-pc-windows-msvc --offline`, same in `proxy/`.
- Run: `python3 /tmp/modspike/host.py` (Proton directly), `python3 /tmp/modspike/host2.py` (inside `SteamLinuxRuntime_4`), the proxy test with `WINEDLLOVERRIDES=version=n,b` and `proton run`.
- Static: `python3 /tmp/modspike/{scan,rtti,refs,globals}.py` and `nrdis.py` against `nightreign.exe` read-only.
- Cleanup: all spawned Wine/Proton processes ended (no `wineserver`, `xalia` or `winedevice` left); REA target closed; `fromsoftware-rs` clone deleted; `/tmp/modspike` kept.

Superseded in part by [0014](0014-in-app-confirmation-replaces-allow-apply.md): the `nr-mod.toml` opt-in file (`allow_apply = true`) mentioned for real apply no longer exists; a one-time confirmation in the app replaces it.

Superseded in part by ADR 0016: the mod no longer reads the link file only next to the DLL; it also searches the app's default Windows folder and uses the newest file.
