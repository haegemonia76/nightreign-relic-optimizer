# In-game apply does not detect the relic screen; the hero is chosen in the app

Status: accepted (2026-12-04). Supersedes the "relic list open for hero X" gating of ADR 0001 and ADR 0007 slice 6.

## Context

Slice 6 (issue #28) tried to detect, read-only, that the Relic Rites screen is open and which hero it shows. Evidence from real runs on the maintainer's machine (game 1.03.3.0, me3, GE-Proton11-7):

- `PlayerGameData+0xC7` is the character's selected hero, not the hero shown in the relic screen (stayed Duchess while the screen showed Ironeye). VERIFIED, one observation.
- The 5 `Antique*` dialog classes exist as pooled instances at the title screen already; their contents are identical (zero noise) with the screen closed, open, and for different heroes. VERIFIED, 17 + 36 captures. Their bytes look like code mixed with pointers, so they are probably not live dialog objects (INFERRED from the first bytes only).
- Vtable hits on thread stacks appear only occasionally while a screen is open (2 of 12 scans at one label, 0 of 96 scans at the others, 0 of 100+ scans with the screen closed): not a usable presence signal. VERIFIED.
- Heap scan (8 GB, about 3-4 s) found no extra live object either. VERIFIED.

Going further needs an inline hook or a deeper analysis of Arxan-obfuscated code, with uncertain outcome.

## Decision

- No screen detection. `Screen.relic_list_open` stays `None`; the app no longer requires it.
- The hero of an apply request is the hero chosen in the app, validated against the loaded profile and the in-memory vessel tree. The in-game selected hero is only a convenience preselection ("Use game hero").
- The user applies from the Roundtable Hold with the Relic Rites screen closed (the app says so); the screen shows the new equipment when opened afterwards. Applying while the screen is open is unsupported and its effect is UNKNOWN.
- Apply is dry-run first: the mod resolves everything, reads the old values, and reports the exact planned writes/calls without performing them. Real apply needs an explicit opt-in file next to the DLL (`nr-mod.toml`, `allow_apply = true`) in addition to the request.

## Consequences

Issue #28 is closed as not feasible read-only. The `/api/mod/screen*` diagnostics and `nr-app session screen` stay as development tools.

## Verification on the real game (2026-12-04)

Maintainer run, game 1.03.3.0 under me3 0.13.0 / GE-Proton11-7, character at the Hold, Relic Rites closed:
- Dry run showed the correct old relics per slot for vessel 3006 (the maintainer had just equipped six relics there) and nothing was written. VERIFIED.
- Real apply without `nr-mod.toml` was refused with the opt-in message and wrote nothing. VERIFIED.
- Real apply with `allow_apply = true`: seven 4-byte stores, no calls into game code; Relic Rites then showed the new relics; the game stayed stable. VERIFIED (one run).
- Undo restored the previous relics. VERIFIED.
- After applying again, saving, quitting and relaunching, the new relics were still equipped (the game persisted the change). VERIFIED (one run).
Not checked: effect/stat refresh details, applying with the Relic Rites screen open, other heroes and vessel types (universal vessels), repeated applies.

Superseded in part by [0014](0014-in-app-confirmation-replaces-allow-apply.md): the opt-in file `nr-mod.toml` (`allow_apply = true`) described above is removed; a real apply now needs a one-time confirmation in the app, carried to the mod as `confirmed = true`. The verification results above were obtained with the old opt-in file and stand for the mechanism.
