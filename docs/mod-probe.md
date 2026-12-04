# Read-only probe (mod slice 5): what it reads and how to test it

The mod reads, never writes: no hook, no game function call, no memory write. Every read goes through `VirtualQuery` plus `ReadProcessMemory` on the own process, every pointer is checked (non-null, 8-byte aligned, user-mode range) before it is followed, and every failure becomes a line in the snapshot's `notes`. Offline / me3 only, never with Easy Anti-Cheat running (ADR 0007).

## Quick start: the guided relic-screen session (one command)

This replaces the long manual instructions. You press Enter at each screen; the program does the captures and writes one folder.

1. Build the DLL and the app, and copy the DLL (once, and again after every code update):
   ```sh
   cargo xwin build --release --target x86_64-pc-windows-msvc --offline -p nr-mod
   cp target/x86_64-pc-windows-msvc/release/nr_mod.dll ~/nr-mod-test/
   cargo build --release -p nr-app
   ```
2. Run the session (it needs no browser and does not start the web server):
   ```sh
   target/release/nr-app session screen --link-dir ~/nr-mod-test --out ~ --save <path to your NR0000.co2 or .sl2>
   ```
   `--save` is optional (it only adds the Duchess and Ironeye vessel ids to the hero comparison); `--out` is where the session folder is created (default: the current folder).
3. It prints `Waiting for the game: start it with: me3 launch --game nightreign -p nr-mod-test`. Start the game that way (never through Steam's Play button). When the mod connects it prints `Connected: game <version>`.
4. At each screen it names (9 in all: title, hold, Relic Rites with the Duchess tab, the Ironeye tab, another hero tab, Change vessels, All Presets, Save as Preset, back to the hold) do what it says in the game, then press **Enter** in the terminal. `s` skips a screen, `q` stops and still writes the report. At the "other hero" screen you may type that hero's name before Enter. The first capture says "Scanning memory (about 5 s), the game may stutter briefly"; the others take a moment each. If something goes wrong it asks whether to retry, skip or quit; if the game or mod disconnects it offers to wait for it.
5. At the end it asks one question (did the game stutter or freeze?) and prints a summary: a table of where the stack objects were seen, the five best candidate fields and a verdict sentence, plus the folder path and the packing command:
   ```sh
   tar czf session.tar.gz -C ~ session-screen-<date>-<time>
   ```
6. **Send back `session.tar.gz`** (or the whole folder). It holds `report.json` (steps, timings, answers, diffs, presence table, summary), the `capture-*.bin` files, a copy of `nr-mod.log` and a `README.txt`. The report is rewritten after every screen, so closing the terminal or pressing Ctrl+C still leaves a usable partial report. Nothing in the folder changes the game or your save.

How to read the verdict: **GOOD** means a stack object is present on every equip screen and absent at the title and the hold (a usable "relic screen open" signal); **PARTIAL** means objects appear only while a screen is open but not on every equip screen; **No signal** means they are present on closed screens too; "No stack-resident Antique object" means the live object is not on the thread stacks either. The exit code is 0 unless the game never connected (the session waits up to 15 minutes).

The rest of this document is reference. The manual endpoints the session uses are under "Advanced" in the relic screen section.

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

## Relic screen detection (issue #28, read-only)

Goal: tell that the relic list is open, and for which hero, without hooks. Everything here only reads memory and only runs when asked.

### Verified findings (maintainer, first session)

* The heap scan works: 8.09 GB, 387 regions, about 4.2 s, complete, no unreadable chunks.
* **The vtable count is not a discriminator.** The equip, preset, name-edit and base dialogs are pooled: the same objects (for example `AntiqueEquipDialog` at `0x6283288` and `0x6a106b0`) exist at the title screen already and stay at the same addresses in every observation. Extra hits that appear only while a screen is open lie in thread stacks (stale copies of the vtable pointer), not in objects.
* **`PlayerGameData+0xC7` is the character's selected hero, not the hero shown by the relic screen.** The maintainer switched hero inside the relic interface (Duchess, hero 4, to Ironeye, hero 3) without changing the selected hero outside, and the byte stayed 4 in both. (One observation.) The hero shown must come from dialog or menu fields.

### What the code shows

* The dialogs (`AntiqueEquipDialog` vtable `0x2c4b078`, `AntiqueStandPresetDialog` `0x2c4d520`, `AntiquePresetNameEditDialog` `0x2c4caa0`, base `AntiqueDialogBase` `0x2c4a6e8`, list view `AntiqueStandViewItemList` `0x2c46de0`) are heap objects. The equip dialog's creator (RVA `0x91d2d0`) allocates `0x13fe8` bytes through the game allocator, runs the constructor `0x919fa0` (which chains to `0x9123d0` and `0x78a890`) and calls a virtual (`+0x98`) on the result. `AntiqueStandPresetDialog` is `0x3580` bytes (ADR 0007). The other creators hide their allocation size behind Arxan junk; captures read `0x4000` bytes for them.
* I found no static registry of open dialogs reachable from `CSMenuManImp` (constructor `0x7b3d10`, called from `0xf34c9a`).

### Heap scan (`GET /api/mod/screen`)

The probe thread walks the address space with `VirtualQuery`, reads committed private `PAGE_READWRITE` regions in 1 MiB chunks (budget 12 GiB / 10 s, a 1 ms pause per 4 MiB) and counts 8-byte aligned words equal to each vtable address. It excludes its own buffer and stack window and keeps the vtable values XOR-encoded in memory so it does not find itself.

* `count` is the number of **heap** objects. Hits inside the stack of any thread of the process (every thread's TEB `StackBase` down to `DeallocationStack`, found with Toolhelp plus `NtQueryInformationThread`) are reported as `stack_hits` and are not objects.
* **No `relic_list_open` is published.** Because the count does not follow the screen, `ScreenSnapshot.relic_list_open` is always `null` and the mod sends no `Screen` message, so the app UI keeps its "unknown" behaviour. `hero_type` is `null` as well. This stays so until a state field inside the persistent objects is validated by the capture analysis below.
* `hero_byte` in the snapshot is the selected hero (see above), shown for comparison only.

### Object capture and differential analysis

The persistent objects hold the state, so the mod can read them whole and the app can compare captures taken on different screens.

* `GET /api/mod/screen/capture?label=<x>`: the mod re-validates that the first word of each heap object found by its last scan (the addresses are reused; it scans once first if it has none) is still the class vtable, then reads the whole object (per-class sizes above, read in 4 KiB pieces; an unreadable tail keeps the prefix; at most 512 KiB per capture). The capture is stored under the label (several per label are fine), and written as `capture-<label>-<n>.bin` next to the link file (header line `NRCAP1 label=.. n=.. hero_byte=..`, then per object a text line `class address expected length`, the raw bytes, a newline). `&raw=1&label=<x>[&n=<k>]` returns stored captures with the bytes as hex instead of capturing; `&clear=1` forgets them.
* `GET /api/mod/screen/diff?closed=<labels>&open=<labels>`: per object and per 4-byte word, a **candidate** is a word that is constant across every capture of the closed set, constant across every capture of the open set, and different between the sets. Words that vary inside one set are noise and only counted. Candidates are ranked: `0`/`1` flags first, then small integers (higher when equal to a hero byte), then 16-bit and other values; halves of pointer-like 8-byte values are listed separately. The response has per-object top candidates and a compact `summary` text.
* `...&hero_a=<labels>&hero_b=<labels>[&ha=<n>&hb=<n>&va=<vessel>&vb=<vessel>]` runs the same comparison between two sets of relic-screen captures that show different heroes. With the hero numbers (`ha`, `hb`) or the heroes' current vessel ids from the save (`va`, `vb`), words equal to them rank first (`equals the hero numbers`, `equals the zero-based hero indexes`, `equals the current vessel ids`).

### Unverified assumptions

* a live dialog's first word is its own class vtable (checked again at capture time);
* the state that tells "open" or "which hero" lives inside these persistent objects (it may instead live in objects not in the five classes, or behind pointers; pointer-like candidates are listed for that);
* the objects stay at the same addresses between captures (the capture re-validates and reports stale ones);
* the per-class sizes for the classes with unknown allocation size (`0x4000`).

### Advanced: manual session with the endpoints (first round)

The guided session at the top does this for you.

Leave the selected hero unchanged unless a label says otherwise, and write down the hero shown at each label. For each label call the capture URL **twice** (same label twice; it takes a few seconds, the first call of a session also scans): `http://127.0.0.1:7878/api/mod/screen/capture?label=<x>`.

1. title screen, before loading the character: `titre` (x2)
2. Roundtable hold, standing, no menu open: `hold` (x2)
3. relic list open at the rites altar showing **Duchess** (say which hero is shown): `relic_list_duchess` (x2)
4. switch hero **inside the relic screen** to **Ironeye**, leave the selected hero alone: `relic_list_ironeye` (x2)
5. if possible a third hero inside the relic screen (say which): `relic_list_hero3` (x2)
6. preset dialog / vessel dialog if reachable: `preset_dialog` (x2), name edit: `preset_name` (x2)
7. close everything, back to the hold: `hold_again` (x2)

Then:

* state: `http://127.0.0.1:7878/api/mod/screen/diff?closed=titre,hold,hold_again&open=relic_list_duchess,relic_list_ironeye,relic_list_hero3,preset_dialog`
* displayed hero: `http://127.0.0.1:7878/api/mod/screen/diff?hero_a=relic_list_duchess&hero_b=relic_list_ironeye&ha=4&hb=3` (add `&va=<vessel id>&vb=<vessel id>` with the heroes' current vessel ids from the save, for example 4000 and 3001; for a third hero compare it against one of the others)

Send back the two JSONs and, if possible, the `capture-*.bin` files from `~/nr-mod-test/` (or the `...capture?raw=1&label=<x>` JSON), plus `nr-mod.log` (`capture:` and `screen:` lines).

What the outcomes mean:

* a `0/1 flag` (or small integer) candidate at the same offset in the same object across several open labels, with noise counts that are small: a state field for "dialog active"; it must also hold when the diff is repeated with the preset dialog added or removed from the open set;
* the same candidate offset in the hero diff with `equals the hero numbers` / `zero-based` / `current vessel ids`: the displayed hero field, to be confirmed with a third hero;
* only pointer-like candidates: the state is behind a pointer, and the pointed-to object has to be captured next (tell me the candidate offsets);
* no candidates and low noise: the state is not in these objects (pooled dialogs may keep state elsewhere); high noise everywhere means the objects hold live animation data, so more captures per label (up to 5) help;
* objects missing from captures (`not compared`): the pooled objects moved; repeat from a clean scan (`/api/mod/screen?label=x` re-scans).

### Second round: the pooled objects are inert; the live objects may be on stacks

The labelled captures after a game restart (13 pooled objects, two captures per label, titre, hold, equip_duchess, equip_ironeye, equip_guardian, vessels_duchess, all_presets, save_preset_name, hold_again) gave no candidates in either diff: the pooled instances do not change with the screen. Reading the capture files offline:

* every pooled object is identical across all labels except one `AntiqueEquipDialog` (`0x3ae63f8`, 67 words) and one `AntiqueDialogBase` (`0x6ca8190`, 2 words), and **all of those differ only between `titre` and the later labels**, never between hold and an open screen;
* in the equip dialog the 67 words are at `+0x5b48`/`+0x5b4c` (`0x7ff00000`, `0x9ff00000`, `0xfff00000` at titre, hold and after, `0xd` then `0xf`) and in a block `+0x6058..+0x6294` that holds ASCII text at the title (`std::_Func_impl_no_alloc<...`, `https`, `Expect: `) and pointers or zeros later. That is leftover string and function-object storage being reused as the game loads, not a counter or timestamp and not tied to the relic screen. The base object's two words are a pointer and a small count that also change once, at load.

So the pooled instances are prototypes or inert pool entries. The first run (before the restart) saw extra vtable hits only while an Antique screen was open, all at thread-stack addresses. The next step reads exactly that, without a heap scan.

#### Stack scan (`GET /api/mod/screen/stack?label=<x>`)

A fast, repeatable mode: the mod walks **only the thread stacks** (the reservation of every thread, TEB `StackBase` down to `DeallocationStack`, committed `PAGE_READWRITE` regions only: the guard page and the uncommitted part are never read), a few MiB in total, and looks for the vtables of 14 classes: the five core ones plus every other `Antique*` class with a vtable (`AntiqueFilterDialog`, `AntiqueSortDialog`, `AntiqueSortFilterTopDialog`, `AntiqueListStatusViewParts`, `AntiqueStandViewItem`, `AntiqueStandViewParts`, `AntiqueStatusViewParts`, `AntiqueViewModel`, `AntiqueStandSlotStatusData`; their RVAs are checked against the real exe by an ignored test). In Proton a 1 MB stack scans in well under a millisecond; on the real game it should stay far below the 50 ms target, and the `stack:` line in `nr-mod.log` records the microseconds.

Each hit is captured twice, read-only:

* `#win`: 0x100 bytes on each side of the hit (clamped to the committed region and the stack);
* `#obj`: from the hit on, as if the hit were the object base, up to the class size (equip dialog `0x13fe8`, preset dialog `0x3580`, others `0x4000`), clamped to the committed stack.

Identity key: `stack:<class>:t<thread id>:+<offset of the hit from the stack base>` plus `#win` or `#obj`. It does not change when the stack sits at another address, so captures of different moments align by key. The log line and the response list every thread (id, start address as a module RVA when it lies in the game, stack range, hits). The thread's name is not read (`GetThreadDescription` is not used); the start address tells the game's threads apart.

Stack captures are stored under the label like the heap captures (kind `stack`), saved as `capture-<label>-<n>.bin` (the object header line carries the key), and the response carries `stack_hits`, `stack_keys`, `thread_notes` and the **presence matrix** of everything stored so far. The full capture (`/api/mod/screen/capture`) now also includes the stack hits, and every `screen` scan response lists `stack_keys` per class. `/api/mod/screen/diff` starts its summary with the presence matrix and aligns stack objects by key in the word diffs (so Duchess against Ironeye is compared on the same stack object although its address moved).

#### Intended rule (not published yet)

`Screen{relic_list_open}` stays unpublished. Once the maintainer's presence matrix is consistent, the rule will be: the equip screen is open iff a stack hit of `AntiqueEquipDialog` with the live-object marker exists. Consistent means: a key that is present in every capture of the open labels and absent in every capture of titre, hold and hold_again.

#### Unverified

* that the live screen objects (or objects holding the vtable pointer) are on a thread stack at all (the first run's extra hits are the only evidence, and the first dump at one of them was not an object);
* that a thread-stack hit stays at the same offset from the stack base from one open screen to the next (the keys depend on it; a moving frame shows up as different keys in the matrix);
* the sizes `0x4000` for classes whose allocation size is unknown.

#### Advanced: manual session with the endpoints (stack round)

The guided session above does this for you. Same labels as before, with the fast endpoint: for each label call `http://127.0.0.1:7878/api/mod/screen/stack?label=<x>` **three times** (it is instant), then once `http://127.0.0.1:7878/api/mod/screen/capture?label=<x>`. Leave the selected hero unchanged unless a label says otherwise.

1. `titre`  2. `hold`  3. `equip_duchess` (Relic Rites, 6 slots of one vessel, Duchess)  4. `equip_ironeye` (switch hero inside the screen)  5. `equip_hero3` (a third hero, say which)  6. `vessels_duchess` (Change vessels)  7. `all_presets`  8. `save_preset_name`  9. `hold_again`

Then:

* `http://127.0.0.1:7878/api/mod/screen/diff?closed=titre,hold,hold_again&open=equip_duchess,equip_ironeye,equip_hero3,vessels_duchess,all_presets,save_preset_name`
* `http://127.0.0.1:7878/api/mod/screen/diff?hero_a=equip_duchess&hero_b=equip_ironeye&ha=4&hb=3` (add `&va=<vessel id>&vb=<vessel id>` from the save)

Send back both JSONs (the `presence_table` lines are the key result), the last stack response of a few labels, the `capture-*.bin` files and `nr-mod.log`.

What the outcomes mean:

* **a key present only in open labels** (for example `stack:AntiqueEquipDialog:t<id>:+0x...` seen in equip_duchess, equip_ironeye, equip_hero3 and nowhere in titre, hold, hold_again): the live object exists only while the screen is open; the rule above becomes publishable, and the hero diff over its `#obj` bytes (same key, two heroes) is where the displayed hero is;
* **which labels** a key appears in tells what it is: a key in the equip labels only is the equip screen, one also in vessels_duchess is shared by the vessel chooser, one in all_presets only belongs to that screen;
* **a key present in every label**, or in none of the closed ones and all of the open ones but with a different key per capture (the offset moves): static or moving frame data, not a usable signal; send the `thread_notes` to compare threads;
* **no stack hit in any open label**: the object is not on stacks either; the next options are a heap scan during an open screen with stack hits ignored (`/api/mod/screen`), or reading the `CSMenuManImp` object itself.

The in-game apply of a build (dry run first, one-time confirmation in the app, undo) is described in [mod-apply.md](mod-apply.md).
