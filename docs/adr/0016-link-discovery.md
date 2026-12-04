# Automatic link discovery

Status: accepted (maintainer request). Supersedes in part ADR 0007 ("a file the app writes next to the DLL").

## Context

The mod read `nr-link.json` only next to its own DLL, and the app wrote it to `--link-dir` or by default to `<config dir>/nr-optimizer/mod/`. On a friend's Windows test the DLL was loaded from another mod's folder, so app and mod used different folders and never connected. The setup required the user to know the DLL folder and pass it to the app.

## Decision

* The mod searches an ordered candidate list at **every** connection attempt (the app may start after the game): (a) `nr-link.json` next to the DLL, (b) `%APPDATA%\nr-optimizer\mod\nr-link.json` (env var `APPDATA`; skipped when unset).
* Among the existing candidates the most recently modified is tried first; if it fails before the handshake completes (stale file, refused connection, bad token) the next existing candidate is tried in the same attempt, then the usual backoff applies. `last_error` keeps the newest file's error.
* Unchanged: loopback-only validation of the link file, token handling, backoff, and every guard, EAC and build gate. Only the lookup of the link file changed.
* The app's default link folder on Windows is `<config dir>\mod` with config dir `%APPDATA%\nr-optimizer`, i.e. exactly candidate (b); a unit test pins this. The startup console says the mod finds the file in the default folder or next to `nr_mod.dll`.
* Log lines of the mod, once per distinct situation: `link: using <path>`, `link: no usable link file in: <list>`; the init line lists all candidates.
* Linux/Proton still needs `--link-dir <DLL folder>`: the Wine prefix's `%APPDATA%` differs from the Linux config directory.

## Consequences

* A stale link file in another candidate cannot block a live one, because of the fall-through; it costs one failed connect per stale file per attempt.
* An old file with a newer modification time than the live one (clock changes, copying) is tried first and falls through.

## Not verified

* Nothing was run on real Windows or with a real me3 launch. Tested on the host with unit tests (candidate order, newest wins, stale newest falling through to a live older file, none) and the Windows cross-build/clippy only. That `APPDATA` is set in the game process under me3 is assumed.
