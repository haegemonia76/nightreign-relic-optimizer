# After a game update: pattern drift

The mod only runs on game builds it was verified on. It identifies the build by the size and SHA-256 of `nightreign.exe` (`KNOWN_BUILDS` in `mod/src/signatures.rs`) and finds the game's structures with byte patterns and RTTI vtable lookups (`SIGNATURES`, `VTABLES` in the same file). After a game update the build gate refuses, by design: it never guesses. Nothing here touches the game or saves.

## 1. Run the check

```sh
scripts/verify-signatures.sh [path/to/nightreign.exe]
```

Without an argument it reads `$NR_GAME_DIR/nightreign.exe`. It is read-only and offline (it runs `cargo run -p nr-mod --release --example verify_signatures`). Exit code 0 means the build is known and every signature and vtable is unique and, where pinned, at its reference address. It prints one line per check.

## 2. Interpret the outcome

| Output | Meaning | Next step |
|---|---|---|
| `build check: REFUSED: unsupported game build (version, size, sha256)` | The file is not in `KNOWN_BUILDS`. Expected right after any update, even when nothing moved. | Run the rest of the output: if everything else is OK, add the build (section 4). Otherwise fix the rest first. |
| `sig <name> FAILED: not found` | The pattern no longer matches: the code changed. | Re-derive the pattern (section 3) |
| `sig <name> FAILED: ambiguous: N matches` | The pattern now matches several places | Lengthen/refine the pattern until it is unique |
| `... FAILED: resolved target ... is not valid` / `cannot read resolution bytes` | The pattern matched but the resolved global or target is outside the image | Re-check the operand decoding of that signature |
| `sig <name> ... MOVED (differs from reference build)` | Unique, but at another RVA than pinned | Normal after a recompile; verify by analysis that it is still the same function, then update the pinned reference |
| `vtbl <name> FAILED` | The RTTI lookup of the class failed or is ambiguous | Re-derive from the RTTI (section 3) |
| `vtbl <name> ... MOVED` | Vtable found at another RVA | As for a moved signature |
| `all N signatures and M vtables OK` | Everything resolves | Only the build entry is missing |

A pattern that is unique and not "MOVED" can still have changed meaning; the structure offsets used by the probe and apply (`PlayerGameData`, the preset container at `+0x1F78`, hero tree nodes `+0x29/+0x2C`, vessel records) are not checked by this script. Use the probe comparison (section 5).

## 3. Re-derive what changed

The methods are in ADR 0007 ("Risk 3: Method"): the RTTI vtables of the classes and capstone disassembly of the on-disk PE, working from the unique anchors already found (for example the `GameDataMan` slot pattern) to the callers and setters (`VesselRelicsSet`, `CurrentVesselSet`, `PresetGet`). docs/mod-apply.md has the disassembled setter analysis to compare against: the setters must still do plain stores at the same field offsets (`record+4` six handles, hero node `+0x2C`). If a setter now does more (a flag, a lock, a queued event), the apply logic must change before shipping, not just the pattern. Patterns are what must ship; RVAs are only references for this build.

Edit `SIGNATURES`/`VTABLES` in `mod/src/signatures.rs`, then re-run `scripts/verify-signatures.sh`. Keep the patterns unique in `.text` and wildcard everything that is an address or displacement.

## 4. Add a `KnownBuild` entry

Only after step 1 shows everything else OK and the probe comparison (section 5) matches. The refusal message and the script's `build:` line print the data:

```sh
scripts/verify-signatures.sh /path/to/nightreign.exe
# build: version 1.xx.x.x size <bytes> sha256 <64 hex> (hashed in ...)
```

Add to `KNOWN_BUILDS` (keep the old entries only if their patterns still pass on the old file; otherwise replace):

```rust
KnownBuild {
    version: "<FileVersion shown>",
    size: <bytes>,
    sha256: "<lowercase hex>",
},
```

## 5. Re-run the probe comparison against a save

The probe compares what the mod reads in the running game with a `.co2`. With the new DLL and me3 profile (docs/mod-probe.md, "Maintainer test"): start `nr-app --link-dir <DLL folder>`, load the character's `.co2`, launch with `me3 launch`, load the character, change area once so the game saves, reload the save in the app, then fetch `http://127.0.0.1:7878/api/mod/probe?profile=<index>` (add `&refresh=1` for a fresh probe). Expect `verdict` `match` (or only differences explained by changes since the last save), `game_data_man_ok: true`, empty `notes`, and for the relic inventory `handle_map.verdict` `ok`, `unmatched_save_count` and `unmatched_game_count` 0, `verification.mismatches_total` 0 (see "What should match" in docs/mod-probe.md). `nr-app session screen` is not part of this: it is only the relic-screen capture tool.

## Checklist before shipping a new DLL

1. `cargo test -p nr-mod` and `cargo test -p nr-app` (host tests).
2. Cross build: `cargo xwin build --release --target x86_64-pc-windows-msvc --offline -p nr-mod`.
3. Windows clippy: `cargo xwin clippy --target x86_64-pc-windows-msvc --offline -p nr-mod --all-targets -- -D warnings`.
4. `scripts/verify-signatures.sh` exits 0 on the new `nightreign.exe`.
5. Proton load test: the reader self test `probe_selftest` (docs/mod-probe.md) exits 0 and the DLL loads under me3 (`init: started`, `build: known build`, `link: started` in `nr-mod.log`).
6. Probe comparison (section 5) matches.
7. Maintainer dry run, then a real apply and undo on a disposable vessel, with the `.co2` backed up (docs/mod-apply.md, sections 1 to 4), then save, quit, relaunch and confirm persistence.
8. Update the `KnownBuild` entry and the verified-build statements in the docs.

## Licence situation

- The repository is GPL-3.0 (`LICENSE`).
- `vswarte/fromsoftware-rs` is **not a dependency** and nothing is copied from it. Its licence (MIT/Apache with a NON-AI clause) is not compatible with a GPL-3.0 repository developed with AI assistance (ADR 0007). Structure knowledge comes from our own RTTI/capstone analysis of the player's own executable, plus MIT or Apache projects named in ADR 0007 as sources of facts (not code).
- Paramdef layouts follow Smithbox's Nightreign paramdefs (GPL-3.0, <https://github.com/vawser/Smithbox>), used directly with attribution (ADR 0003; `core/src/gamedata/regulation.rs`).
- No game data or text is stored in the repository; it is read from the player's own install (ADR 0003).
