# Installing and using the in-game mod

Status: experimental. Verified so far on one machine only: game build 1.03.3.0, me3 0.13.0, GE-Proton11-7 on Linux (ADR 0008, "Verification on the real game"). On Windows the same DLL and profile format are expected to work; that is INFERRED, not tested.

## What the mod does, and what it does not

The mod is a Windows DLL (`nr_mod.dll`) that me3 loads into the running game. Together with the app (`nr-app`) it can **apply a build to the vessel of a hero you choose, in the game's memory**, while you stand in the Roundtable Hold with the Relic Rites screen **closed**.

- It sets the six relic slots (three normal, three deep) of that vessel and makes that vessel the hero's current one. Presets, other heroes and other vessels are not touched.
- The game keeps the change in memory and writes it with its own next save. VERIFIED once: after saving, quitting and relaunching, the new relics were still equipped.
- **Undo** puts the previous relics back in the same session.
- **Dry run is the default**: the mod checks everything and reports what it would change without writing a byte.
- Nothing is written to the `.sl2` save. The app never touches it on this path, and the mod does not write save files at all.
- It does not call game code, hook functions, change page protections or add relics. It only stores seven 4-byte values into data the game already holds (docs/mod-apply.md).
- It does not work online and refuses to start without me3 or with Easy Anti-Cheat (EAC) present.

## Warnings: read before installing

- **Offline play, Seamless Co-op and private servers only. Never with EAC.** Always start the game with `me3 launch` (or a Steam launch option that runs it). Never press Steam's Play button and never run `start_protected_game.exe` with this DLL.
- Altering game data is prohibited by FromSoftware's terms of service, and EAC exists to detect it. **The authors cannot guarantee that using the mod, or any of the save editing in this project, is safe for your account.** There is no public rule for what gets flagged (ADR 0007, "Ban-risk assessment"). Using it on the retail online service is entirely your risk. There is no support for online play.
- The mod's guard refuses to initialise (it stays inert and logs one line) unless it can prove it runs under me3 and finds no EAC indicator: parent process, loaded module, command line or environment. The app additionally refuses to send an apply when it sees an EAC process on your machine. These checks are best effort; they do not replace launching correctly.
- Keep a backup of your character's `NR0000.co2` before the first real apply, even though the apply itself does not write it.
- The game build must be one the mod knows. After a game update the mod refuses until it has been re-verified (docs/mod-updates.md).
- Risks that remain even when everything works: the writes run on the mod's thread, not a game thread, so the game could in theory read a half-changed vessel between two stores, and the target memory could in theory move between the check and the store (a crash). Apply only in the quiet Hold. Try it first on a disposable vessel.

## Install, step by step

1. **Get the DLL.** Build it (Linux, with `rustup` target `x86_64-pc-windows-msvc` and `cargo-xwin`):
   ```sh
   cargo xwin build --release --target x86_64-pc-windows-msvc -p nr-mod
   ```
   The result is `target/x86_64-pc-windows-msvc/release/nr_mod.dll` (details: docs/mod-build.md). On Windows the same DLL can be used; building there natively with `cargo build --release -p nr-mod` is UNVERIFIED. The GitHub release page publishes `nr-app` and `nr_mod.dll` inside the Linux and Windows archives (SHA-256 sums of the archives in `SHA256SUMS.txt`).
2. **Put it in its own folder**, for example `~/nr-mod/` (Linux) or `C:\nr-mod\` (Windows). The mod writes `nr-mod.log` there (so the folder must be writable) and looks for `nr-link.json` there first (see "How the mod finds the app").
3. **Add it to an me3 profile.** Use a copy of the profile you normally play with. The shape that works on the maintainer's machine (replace the placeholders):
   ```toml
   [[supports]]
   game = "nightreign"

   savefile = "NR0000.co2"
   start_online = false
   disable_arxan = true

   [[natives]]
   path = '<ABSOLUTE-PATH-TO>/nr_mod.dll'
   ```
   Use single quotes for paths so backslashes need no escaping. `load_early` and the `initializer`/`finalizer` settings are not needed; leave them out. Use the `savefile` name of the save you actually play (the `.co2` of Seamless Co-op), and keep `start_online = false`. On Linux profiles live in `~/.config/me3/profiles/`; me3's own documentation applies for the Windows location and for any other profile setting.
4. **Start the app first**:
   ```sh
   nr-app
   ```
   The app opens a loopback-only link (`127.0.0.1`) and writes `nr-link.json` (port and a per-run token) into its default folder (on Windows `%APPDATA%\nr-optimizer\mod\`, which the mod finds by itself). The file changes at every start of the app; the mod re-reads it at every connection attempt, so the order of app and game does not matter. On Linux with the game under Wine/Proton, add `--link-dir ~/nr-mod` (the DLL folder). `--link-port N` fixes the port. In the app, load the save of the character you will play.
5. **Start the game** through me3:
   ```sh
   me3 launch --game nightreign -p <profile>
   ```
   or set the Steam launch option of Nightreign to that same command (the maintainer's setup). On Windows run the same `me3 launch` command, or use me3's own launcher with the profile.
6. **Load your character** and enter the Roundtable Hold. The title screen is not enough: until a character is loaded the game holds defaults and the mod reports "no loaded character".
7. **Check the header of the app.** It reads `Mod: waiting for the game`, then `Mod: connected (mod <version>, game <version>)`. If it does not connect, see Troubleshooting.

## How the mod finds the app

The app writes `nr-link.json` (loopback port and token) and the mod reads it. At every connection attempt the mod builds this list of candidates and uses the existing ones:

1. next to `nr_mod.dll` (this is where `--link-dir <DLL folder>` puts it);
2. `%APPDATA%\nr-optimizer\mod\nr-link.json`, the app's default folder on Windows (skipped when `APPDATA` is not set).

If several exist, the **most recently modified one is tried first** (the app rewrites its file at every start, so the newest is the live one). If it is stale or refuses the connection, the mod tries the next existing candidate in the same attempt, and only then waits and retries (0.5 s, doubling, at most 30 s). The app can therefore start before or after the game. `nr-mod.log` says which one was used (`link: using <path>`) or that none worked (`link: no usable link file in: <list>`); each line is written once per change, not per retry, and the `link: started` line lists all candidates.

**Linux/Proton:** the game runs in a Wine prefix whose `%APPDATA%` is not the Linux config directory the app uses (`~/.config/nr-optimizer/mod/`), so candidate 2 does not apply. Start the app with `--link-dir <DLL folder>` as before.

Not verified on a real Windows machine or with a real me3 run; see docs/adr/0016-link-discovery.md.

## Confirm once in the app before the first real apply

Real writes stay off until you confirm, once, in the app that the mod may edit the running game. The app keeps that confirmation in `mod-ack.toml` in its config directory (the folder of `weights.toml`, by default `~/.config/nr-optimizer/`; it follows `--weights`), and forwards a real apply to the mod only while it exists. Without it the app answers `409 confirmation_required` ("Confirm once in the app that the mod may edit the running game before applying.") and does not contact the mod. A request that reaches the mod without `confirmed = true` is refused by the mod with the same `confirmation_required` error.

The app reads the file at every apply, so deleting `mod-ack.toml` in the app's config folder withdraws the confirmation without a restart. Dry runs and the checks need no confirmation. Undo also needs it, because it writes game memory as well. There is no file next to the DLL to edit any more: an old `nr-mod.toml` is ignored (it can be deleted).

## Apply a build

1. Stand in the Hold with the **Relic Rites screen closed**. Applying with the screen open is unsupported and its effect is UNKNOWN.
2. In the app pick the hero (the hero the game currently shows is offered once as "(from game)"; **Use game hero** reads it again) and open a build.
3. Leave **Dry run** checked and press **Apply in game**. Expect "Dry run succeeded: nothing was written." and, per slot, `old relic -> new relic`. The old side must match what the game has now; if it does not, stop and report it.
4. Uncheck **Dry run**, press **Apply in game** and confirm the dialog (the first time it also asks for the one-time permission; there is only this one dialog). Expect "Applied in the running game." and the per-slot changes.
5. Open Relic Rites to see the new relics on that vessel. The game saves the change at its next save, like any other change.

The app translates the relic handles of your save into the game's by content, and the mod re-validates them against a fresh scan of the game's inventory. It refuses on identical copies (it cannot tell them apart) or relics the game does not have.

## Undo

Press **Undo last in-game apply** (enabled after a real apply). The previous relics are restored ("Restored the previous relics in the game."). Undo refuses when the game changed that vessel since the apply ("the game changed this vessel since the apply"), so it never overwrites newer changes. Undo asks for no confirmation. A second real apply while an undo is pending replaces it: the same apply dialog says so, and the earlier apply can then no longer be undone from here. The undo snapshot lives only in the running game; it is gone after a restart.

## Troubleshooting

Log lines are in `nr-mod.log`; app messages appear in the result text or the `Mod:` header.

| You see | Meaning | What to do |
|---|---|---|
| No `nr-mod.log` | DLL not loaded, or folder not writable | Check `[[natives]] path`, the profile name used, the me3 log, folder permissions |
| `guard: refuse, mod stays inert: ...` (log) | No me3 host found, or an EAC indicator (ancestor process, module, command line, environment variable) | Launch with `me3 launch` only. If EAC really is involved, do not continue. |
| `init: stopped, the mod stays inert` | A step refused; the lines just before say which | Read those lines |
| `build: refused: unsupported game build (version ..., size ..., sha256 ...)` | Game updated; this build is not verified | Wait for a mod update (docs/mod-updates.md). Do not bypass. |
| `build: cannot read ...`, `build: not a PE image` | The mod could not read the game executable | Report with the log |
| `Mod: waiting for the game` stays | The mod has not connected | Check the last `link:` lines in `nr-mod.log`: `link: no usable link file in: ...` means no candidate exists or none accepted the connection (see "How the mod finds the app"). Is the app running? On Linux/Proton start it with `--link-dir <DLL folder>`. The mod retries by itself, no game restart needed |
| `Mod: link not running (...)` | The app could not open or write the link | Check the folder and port; `--link-port N` |
| `Mod: Easy Anti-Cheat detected (...)` / `eac_detected` | An EAC process is running on the machine | Close it; use me3 only |
| `the mod did not answer within N s` | The mod is not responding (frozen or paused game, mod inert, not connected), is busy (a relic scan can take many seconds) | See "Which log says what": the mod's `request:` and `relics:` lines show whether it received the request, how long it waited and what was slow; wait and retry |
| `confirmation_required` | The one-time confirmation in the app is missing | Confirm in the app that the mod may edit the running game (`POST /api/mod/ack`), then retry |
| `the game has no loaded character` / `character_not_loaded` | The mod sees defaults only | Load the character, stand in the Hold, retry |
| `relic_ambiguous` | The build has relics with identical copies; the game's copy cannot be identified by content | Not applied in game; use another build or a different copy |
| `relic_unmatched` | A relic of the build is not in the game's inventory (yet) | Wait for the inventory, refresh (`/api/mod/probe?refresh=1`), check the loaded save matches the loaded character and is up to date |
| `the Easy Anti-Cheat guard did not pass: writes are refused` | Guard did not pass in the mod | See the `guard:` line |

## Where the logs are

- `nr-mod.log` in the DLL folder: one line per event (UTC time, level, version, process id, DLL path, message). Every apply step (plan, old value, new value, result) is logged. An identical line repeats at most once a minute; the next line after that minute adds `(repeated N times)`.
- `nr-app.log` in the app's config folder, next to `weights.toml` and `mod-ack.toml`: `%APPDATA%\nr-optimizer\nr-app.log` on Windows, `~/.config/nr-optimizer/nr-app.log` on Linux (`$XDG_CONFIG_HOME` is honoured). With `--weights FILE` it sits in that file's folder. Lines look like `2026-12-04T19:17:28Z INFO <message>`. It is appended to, and when it passes 2 MiB it is renamed to `nr-app.log.1` (the older copy is replaced) and a new file starts. The app's console window may close at once; this file keeps what it printed. `GET http://127.0.0.1:7878/api/diagnostics` shows its path, size and last 20 lines.
- me3 log: on Linux `~/.local/share/me3/logs/<profile>/`. The Windows location is UNKNOWN here; see me3's documentation.

### Which log says what

| Question | Look in | Line shapes |
|---|---|---|
| Did the app start, which install, saves, weights, link file, address? | `nr-app.log` | `nightreign-relic-optimizer ... started, os=...`, `install:`, `saves found:`, `game data loaded in`, `weights:`, `mod link: listening on ...; link file ...`, `serving http://...` |
| Is the mod connected, when did it drop and why? | both | mod: `link: connected peer=127.0.0.1:PORT protocol=N file=PATH`, `link: disconnected after N s: <reason>`, `link: attempt failed: <error>` (once per distinct error), `link: not connected after N attempts, last error: ...` (5th, 20th, then every 100th); app: `mod link: mod connected: peer=... mod_version=... game_version=... build_hash=...`, `mod link: mod disconnected after N s: <reason>`, `mod link: refused ...: <reason>` |
| Did the request reach the mod, and how long did the mod take? | `nr-mod.log` | `request: <kind> id=<n> received (queue age <ms> ms)` and `request: <kind> id=<n> answered ok=<true/false> in <ms> ms`, kind is `probe`, `relics`, `stack`, `objects`, `screen`, `apply` or `undo` (`id=-` for probe and relics, which have none). A large queue age means the mod's probe loop was busy with something else |
| What was a slow step? | `nr-mod.log` | `probe: took <ms> ms (vq <n> calls <ms> ms, rpm <n> calls <ms> ms)` (200 ms or more), `relics: scan took <ms> ms (table read <ms> ms, objects read <ms> ms, <n> reads, chunk send <ms> ms) (vq <n> calls <ms> ms, rpm <n> calls <ms> ms)` (200 ms or more), `tick: took <ms> ms (probe <a>, relics <b>, ops <c>, other <d>)` (2 s or more) |
| What does the mod think the game state is? | `nr-mod.log` | `state: loaded=<bool> hero=<n or -> connected=<bool>` (only when it changes), `status: connected for N s, requests handled N, last request <kind> N s ago, undo available <bool>` every 5 minutes while connected |
| Why was a real apply refused? | `nr-mod.log` and `nr-app.log` | mod: `apply: id=<n> hero ... dry_run=<b> replace=<b> confirmed=<b>: refused/failed: <reason>` (for example "an earlier apply can still be undone"); app: `mod apply: hero=<n> vessel=<id> dry_run=<b> replace=<b> -> refused by mod id=<n>: <the mod's reason> in <ms> ms`, `mod apply: ... -> rejected <code> (<status>)`, `mod: confirmation_required ...`, `mod: mod_timeout, request id=<n> got no answer within <ms> ms` |
| Did the app wait too long, or did the answer come late? | `nr-app.log` | `mod link: queued <kind> id=<n>` and `mod link: answer <kind> id=<n> ... after <ms> ms`; compare with the `mod_timeout` line and the mod's `request:` lines; an answer that arrives after the timeout is logged as `mod: late answer to <kind> id=<n> after <ms> ms: ok=<b>` and shown by `GET /api/mod/last-apply` |
| What did the app do on the save? | `nr-app.log` | `load: <path> (<sl2/co2>) -> N profile(s)`, `add preset: path=... kind=... hero=<n> vessel=<id> name_len=<n> [risk_accepted=yes/no] -> ok backup=<path>` or `failed <code> ...`, `risk_acceptance_required` for an `.sl2` without acceptance |
| What HTTP calls were made? | `nr-app.log` | `http: <METHOD> /api/... -> <status> in <ms> ms`. The polled GETs (`/api/state`, `/api/mod/*`) appear only when they fail or take a second or more. Query strings and bodies are never logged. |
| A crash inside the mod | `nr-mod.log` | `probe: panicked: <message>`, `apply: panicked: <message>`, `relics: scan panicked: <message>`, `screen: scan panicked: <message>`, `init: panicked: <message>` |

The mod's log never holds relic names or game text, only ids and numbers, and neither log holds the link token.

## What to send when reporting a problem

Send, with a short description of what you did, what you expected and what happened (and roughly when, in your own time zone):

1. `nr-mod.log` (it contains your DLL folder path; remove it if you mind).
2. `nr-app.log`, and `nr-app.log.1` if it exists.
3. The output of `GET http://127.0.0.1:7878/api/diagnostics` (versions, paths, link and mod state, last app log lines).
4. The me3 log of that run.
5. The text of the app's result message or the `Mod:` header, the game version and the mod version.

Do **not** send saves (`.co2`, `.sl2`): they hold account data. If a probe JSON is requested (`/api/mod/probe`), it contains no save file, but check it before sending.

## Known unknowns

- Whether and when the new relics' **effects** (stats) refresh. The mod does not replicate the game's own refresh sequence after equipping; effects may only update when the game re-evaluates (for example opening Relic Rites or changing area). Not checked in detail (ADR 0008).
- Applying with the Relic Rites screen open: unsupported, effect UNKNOWN.
- Other heroes and universal vessels (19xxx) are validated by the mod but only partly verified on the real game; repeated applies likewise. Tracked in issue #36.
- Windows: same DLL and profile format expected, not tested.
- Game builds other than 1.03.3.0.

## Developer diagnostics

Not needed for normal use.

- `GET http://127.0.0.1:7878/api/mod/probe?profile=<index>[&refresh=1]` returns what the mod reads from the game next to what the save holds, the relic inventory and the handle map (docs/mod-probe.md).
- `nr-app session screen --link-dir <DLL folder> --out <dir> [--save <file>]` is a guided capture session for the (abandoned) relic screen detection; it is a development tool for the screen only (docs/mod-probe.md).
- `scripts/verify-signatures.sh [path to nightreign.exe]` checks the mod's patterns against a game executable, read-only (docs/mod-updates.md).

## Performance on Windows

On a loaded Windows machine (16 GB RAM almost full, Defender real-time scanning, other mods) a relic scan took 22 to 26 s and an apply 31 s; the app then showed "no answer" at its 30 s limit although the mod had applied at 31 s. See `docs/adr/0018-windows-memory-read-performance.md` for the evidence and what is and is not known.

What changed:

- The mod no longer asks Windows about the memory region for every read. It remembers up to 64 region verdicts per probe pass, relic scan and apply, and reads each relic object with one read.
- An apply reuses the object addresses of the last relic scan (at most 60 s old) when every object it needs is re-read and still matches; otherwise it scans the whole inventory as before. The stores are validated right before writing exactly as before.
- `GET /api/state` no longer spawns `tasklist`: Windows uses a process snapshot, and the answer is kept for 5 s.
- If the mod does not answer within the app's 30 s wait, the app says the request **may still be processed** and the page waits up to 2 minutes for the late answer (`GET /api/mod/last-apply`: `{request_id, kind, state: pending|answered|none, ok, error, dry_run, undo_available, answered_after_ms}`).

What to send if it is still slow: the `relics: scan took ...` and `probe: took ...` lines of `nr-mod.log`. Their `(vq <n> calls <ms> ms, rpm <n> calls <ms> ms)` part says how much time went into `VirtualQuery` and into `ReadProcessMemory`; `app: process list check took <ms> ms` in `nr-app.log` (written at most once a minute, only for 300 ms or more) says whether the app's process check was slow. Nothing of this was run on Windows yet.
