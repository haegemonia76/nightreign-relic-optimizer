# In-app confirmation replaces `allow_apply`

Status: accepted (maintainer decision). Supersedes in part ADR 0007 and ADR 0008.

## Context

ADR 0007 and 0008 gated a real in-game apply behind an opt-in file, `nr-mod.toml` with `allow_apply = true`, next to `nr_mod.dll`, read by the mod at every apply. That gate existed because the write path was unverified.

The maintainer has now verified the real apply in the real game (ADR 0008, "Verification on the real game", game 1.03.3.0, me3 0.13.0, GE-Proton11-7): vessel 3006, apply, undo, and persistence across save, quit and relaunch. A hand-edited file in the DLL folder is no longer the right place for the safety decision: it is easy to miss, it is the DLL folder rather than the place where the user sees what the app will do, and it cannot carry the warning the user needs to read.

What the gate protects: the user must knowingly allow a tool to edit the running game's memory (a change FromSoftware's terms prohibit and EAC exists to detect; ADR 0007, "Ban-risk assessment"). The gate is about consent, not about technical correctness; technical correctness is covered by the checks below.

## Decision

* `nr-mod.toml` and `allow_apply` are removed. `allow_apply` was the only setting in that file, so the mod's config parsing, its path plumbing and its tests are deleted; the mod reads no configuration file. An old `nr-mod.toml` is ignored.
* The consent is a one-time acknowledgement in the web app, stored server-side by the app as `mod-ack.toml` in its config directory (the folder of `weights.toml`, so `--weights` moves it too). Content: `acknowledged = true`, `since` (RFC 3339, UTC) and `app_version`. It is read at every use and never cached; a missing, unreadable or malformed file means not acknowledged. The app never writes anything outside that directory.
* Endpoints: `GET /api/mod/ack` returns `{acknowledged, since, error}`; `POST /api/mod/ack` with `{accept: true}` writes the file, `{accept: false}` or `DELETE /api/mod/ack` removes it. `GET /api/state` gains `mod.apply_confirmed`.
* `POST /api/mod/apply` with `dry_run: false` and `POST /api/mod/undo` answer `409 confirmation_required` ("Confirm once in the app that the mod may edit the running game before applying.") without contacting the mod while the acknowledgement is missing. Undo writes game memory as well, so it follows the same rule. Dry runs are always allowed.
* The apply and undo requests from the app to the mod carry `confirmed: bool` (serde default `false`, so no protocol version bump; ADR 0007's rule for additive fields). The app sets it from the acknowledgement. The mod refuses a real apply or undo without `confirmed = true` with an error starting `confirmation_required`; a request from an older app, which lacks the field, therefore fails closed. A dry run never needs it.

## What stays fail-closed

* The build gate (only a known game build), the guard (me3 host present, no Easy Anti-Cheat; the app also refuses when it sees an EAC process or cannot scan for one).
* A loaded character, hero and vessel located in the game's structures, every handle present in a fresh inventory scan, no duplicates.
* Only validated 4-byte stores to the two field kinds, read back, rolled back on failure; undo restores the snapshot and refuses when the game changed the vessel since.
* Dry run is the default of the API and the UI.

## Consequences

* The UI obtains the acknowledgement inside the one "Apply in the running game?" dialog of the first real apply (its confirm button calls `POST /api/mod/ack`, then applies), or in a single permission dialog when the first action is an undo. Every user action shows at most one dialog; the same apply dialog also says that an earlier undoable apply is replaced and the request then carries `replace: true`. The UI has no revoke button: the endpoint stays, and the permission is withdrawn by deleting `mod-ack.toml` in the app's config folder. Undo has no confirmation dialog.
* The confirmation is stored per app config directory, not per game install or per character.
* A process that can reach the loopback app can post the acknowledgement. The existing request guards (Host and Origin checks, JSON-only POST) keep other web pages out; the acknowledgement is consent, not authentication.

## Not verified

* Issue #36's remaining cases have not been run: other heroes, universal vessels (19xxx), repeated applies, the effects refresh, and applying with the Relic Rites screen open. They remain UNVERIFIED (ADR 0008).
* The new gate was tested with unit tests and the fake mod only; no new run in the real game was made for this change.
