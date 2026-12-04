# Read-only probe (mod slice 5): what it reads and how to test it

The mod reads, never writes: no hook, no game function call, no memory write. Every read goes through `VirtualQuery` plus `ReadProcessMemory` on the own process, every pointer is checked (non-null, 8-byte aligned, user-mode range) before it is followed, and every failure becomes a line in the snapshot's `notes`. Offline / me3 only, never with Easy Anti-Cheat running (ADR 0007).

## What is read (build 1.03.3.0)

| Step | Source | Status |
|---|---|---|
| `GameDataMan` global | signature `48 8B 0D ?? ?? ?? ?? F3 48 0F 2C C0` on the in-memory module, must be unique and must resolve to the pinned RVA `0x3c078d0` (checked by `scripts/verify-signatures.sh`) | verified |
| `PlayerGameData` = `[GameDataMan+8]` | the preset-equip function (RVA `0xb4c488`) loads it and reads `+0xC7` and `+0x6F8` from it | disassembly |
| current hero = byte `PlayerGameData+0xC7` | same function (`movzx ebx, byte [rsi+0xc7]`); the pattern-found hero getter is vtable slot 47 of `CS::PlayerIns` and reads `[PlayerIns+0x5A0]+0xC7`, so `+0x5A0` of the entity is the same `PlayerGameData` | disassembly |
| preset container `C` = `[PlayerGameData+0x6F8]` | same function | disassembly |
| preset slots | `i32` count at `C+0x1F78`, 80-byte entries from `C+0x30` (valid byte `+0`, hero `+1`, name `+4`, vessel `+0x2C`, six handles `+0x30`) | disassembly of `0x1dfb10`, same layout as the save |
| hero records | MSVC `std::map<u8,...>` head at `[C+0x20]`; node key `+0x20`, current preset index `+0x29`, current vessel id `+0x2C` | disassembly of `0x1df9f0`, `0x1dfe00`, `0x1dfe60` |
| hero vessels | `std::map<i32,...>` head at `[C+0x08]`: all heroes' own vessels (ids x000-x006, 70 in the reference save); node key `+0x1C`, 28-byte record (id, six handles) at `+0x20` | confirmed by the first real run |
| universal vessels | same node type, head at `[heroNode+0x38]`: the universal vessels (19xxx, 4 in the reference save) of each hero block | confirmed by the first real run |

The snapshot (`nr_proto::ProbeSnapshot`) has `game_data_man_ok`, `hero_type`, `per_hero` (hero type, current vessel id, current preset index, `universal_vessels`), `hero_vessels` (all heroes), `preset_count`, `presets` (valid slots only: index, hero, name, vessel, six handles), `character_loaded` and `notes`. Terms follow the save: universal vessels are 19xxx and sit in each hero block, hero vessels are x000-x006. All 70 hero vessels, 4 universal per hero and 100 presets fit one protocol line (worst case is tested).

`character_loaded` is `Some(true)` when any preset is valid, any relic handle is non-zero, any hero's current vessel differs from the fresh-game default (`hero * 1000`) or any hero has a current preset; `Some(false)` when memory was read but none of that holds (the title screen holds defaults); `None` when the structures were unreachable. A loaded character with nothing equipped, no preset and default vessels also reads `Some(false)`. Relic inventory count is not part of it: no path to it is known yet.

## Relic inventory and handle map (issue #34)

The first real run showed every in-memory relic handle equal to the save handle minus 2. The game assigns its handles itself when it loads a save, so #29 must send the game's own handles. The mod therefore also reads the relic inventory, and the app maps save relics to game relics by content.

| Step | Source | Status |
|---|---|---|
| `CSGaitemImp` instance | global at RVA `0x3c131c8`, stored by the allocation site `0xe2288b` after the constructor `0x69ec30` runs; the scan requires `[instance] == base + 0x2c32260` (the pinned vtable) before reading anything | disassembly, checked by an ignored test against the real exe |
| item table | `instance+8`: 5120 (`0x1400`) pointers to item objects | disassembly (constructor zeroes `0xa000` bytes there); live layout unverified |
| relic objects | selected by vtable `base + 0x2c321d0` (`CS::CSAtqGaitemIns`, created for handle type `(handle >> 28) & 7 == 4`) | disassembly |
| fields | handle `+8`, item id `+0xC`, effects `+0x18/+0x1C/+0x20`, curses `+0x40/+0x44/+0x48`, extra raw words `+0x10 +0x14 +0x24 +0x28` kept as `aux` | derived from the object's save-stream reader (`0x69e790`): it copies the save's item-state bytes `+8..` to object `+0x10..`, so object offset = save state offset + 8; **live values unverified** |

Not recovered, and not needed: the function from a handle to its table slot (the scan walks all 5120 slots). Not assumed: any constant shift between save and game handles.

The mod sends `Relics` chunks (200 relics each) on request (`AppMessage::RelicsRequest`) and once after each character load, at most once a second. The app assembles them (`ModState.relics`).

`GET /api/mod/probe?profile=N` now also returns `relics` (count, scan notes) and `handle_map`:

* relics are paired by content: item id (low 24 bits), three effects, three curses; empty (`0` or `0xFFFFFFFF`) compares as empty;
* `delta`: `game - save` over the uniquely paired relics, with a one-line `summary` (for example "all 80 matched relics differ by -2") or the distribution when it is not uniform;
* `ambiguous_groups`: identical-content relics, or unequal counts on the two sides, with the by-order pairing marked `unsafe_mapping: true`; they are never translated automatically;
* `unmatched_save` / `unmatched_game`: relics only one side has (the save may be older than memory);
* `verification`: every non-empty vessel/preset slot of memory is checked against the save slot translated through the map (`ok`, `ambiguous_ok`, `mismatches` with place, save handle, expected and in-memory handle, and `missing_from_inventory`). Skipped while no character is loaded.

For #29, `AppState::handle_map(profile)` returns a `HandleMap`; `translate(save_handle)` gives the game handle only for a unique match, `lookup` also returns the candidates of an ambiguous group.

## When it runs

After the link started, the mod waits for the app to be connected, then probes once and keeps retrying (1 s, 2 s, 4 s ... capped at 5 s) until hero, preset count and hero tree are all readable, so a game that is still loading just produces notes. Once everything is readable it keeps watching every 5 s, sends the snapshot whenever its content changed (so a character loaded later, or a changed loadout, shows up without asking) and logs one `probe:` line per state change. The app can ask for a fresh one at any time (`ProbeRequest`); probes are at least one second apart.

## Maintainer test

1. Build the DLL: `cargo xwin build --release --target x86_64-pc-windows-msvc --offline -p nr-mod`; copy `target/x86_64-pc-windows-msvc/release/nr_mod.dll` to `~/nr-mod-test/`.
2. Profile `~/.config/me3/profiles/nr-mod-test.me3` (create it if missing), with your usual `savefile` / `start_online` / `disable_arxan` lines and:
   ```toml
   [[natives]]
   path = '/home/<you>/nr-mod-test/nr_mod.dll'
   ```
3. Start the app so the link file lands next to the DLL: `cargo run --release -p nr-app -- --link-dir ~/nr-mod-test` (alternatively copy `nr-link.json` there by hand). In the app load the same character's save (`.co2` of the profile you will play).
4. Launch the game with me3 (`me3 launch --game nightreign -p nr-mod-test`), never through Steam's Play button. Load the character (enter the Roundtable hold; the title screen is not enough, the game holds defaults until a character is loaded), then change area or return to the title once so the game saves, then reload the save in the app (the comparison uses the file as it is on disk).
5. Open `http://127.0.0.1:7878/api/mod/probe?profile=0` (use the profile index of that character; `&refresh=1` asks the mod for a new probe first) and save the JSON.
6. Send back: that JSON (including `relics` and `handle_map`), and `~/nr-mod-test/nr-mod.log`. If something looks off, also the same URL fetched again after saving in game.

## What should match, and what a mismatch means

`comparison.rows` is a list of `{field, in_game, in_save, match}`; `verdict` is `match`, `differences`, `no_data` or `unloaded`. While `snapshot.character_loaded` is false the comparison is a single message ("game data looks unloaded: load a character (Roundtable) and probe again") with no rows; the app keeps updating, so reload the URL after loading. The save only holds what the game last wrote, so differences are expected if you changed anything since the game last saved.

* `snapshot.hero_type`: the hero last selected. The save has no "current hero", so the row only says it is a hero the save knows. Expected: the hero you last had selected in the hold. If it is 0 or out of range, `PlayerGameData+0xC7` is not the hero byte on this build (see `notes`).
* `hero N current vessel` and `hero N current preset index`: should equal the save for all 10 heroes right after a save. A mismatch for every hero means the hero tree is read at the wrong offsets.
* `preset slot count` (100) and `valid preset count`: should equal the save. A wrong slot count means the container offset `0x1F78` is wrong.
* `preset I name / hero / vessel / relics`: handles are compared as raw numbers. If name, hero and vessel match but the relic handles differ, the game's in-memory handles are not the save's handles (they would need a translation before apply, slice 7); that is the most valuable thing this test can find.
* `hero vessel ids` (the 70 ids x000-x006) and `hero N universal vessel ids` (19000, 19001, 19002, 19010): should equal the save. `hero vessel V relics` and `hero N universal vessel V relics` appear only for a loaded character and compare the six handles; a mismatch with equal ids and equal presets means the handle values differ between memory and save.
* `notes` empty and `game_data_man_ok: true` means every pointer on the way was valid.

Read-only checks that need no game: `scripts/verify-signatures.sh` (pinned RVAs still resolve), `cargo test -p nr-mod probe`, `cargo test -p nr-app probe`, and on Proton the reader self test: `cargo xwin build --release --target x86_64-pc-windows-msvc --offline -p nr-mod --example probe_selftest`, then run the exe in a scratch prefix (`STEAM_COMPAT_DATA_PATH=/tmp/x/pfx STEAM_COMPAT_CLIENT_INSTALL_PATH=~/.local/share/Steam .../proton run probe_selftest.exe`); it writes `probe_selftest.log` and exits 0 when every check passes.

## Relic handle test (issue #34)

1. Rebuild the DLL and copy `nr_mod.dll` to `~/nr-mod-test/`; start the app with `--link-dir ~/nr-mod-test`.
2. Launch with me3, load the character (Roundtable), save in game (change area or return to the title), reload the save in the app.
3. Open `http://127.0.0.1:7878/api/mod/probe?profile=0&refresh=1` and save the JSON; send it with `nr-mod.log` (look for a `relics:` line).
4. Then **fully restart the game**, repeat 2-3 and send the second JSON too. The point of the second run is whether the delta and the mapping are stable.

What should match: `relics.count` close to the save's relic count (the save is only as new as its last write); `handle_map.verdict` `ok`; `delta.summary` "all N matched relics differ by -2" (a different but uniform number is fine, it only needs to be measured); `unmatched_save_count` and `unmatched_game_count` 0; `verification.mismatches_total` 0 and `missing_total` 0. Ambiguous groups are expected for duplicate relics; their candidates should contain the handle memory uses (`ambiguous_ok`).

What a failure means: `relics.count` 0 with a note about the vtable means the `CSGaitemImp` global or its vtable is not what the code analysis says; count 0 with other objects only means the relic vtable selects nothing; many unmatched with identical item ids means the effect/curse offsets or the empty marker are wrong (the `aux` words in a few raw entries would show; send the JSON, `snapshot` has no raw relics, so tell me and I add a raw dump); non-uniform deltas mean the game numbers handles differently per relic and only the content map is usable; a changed delta after a restart means handles are not stable across runs and must always be translated through a fresh map.
