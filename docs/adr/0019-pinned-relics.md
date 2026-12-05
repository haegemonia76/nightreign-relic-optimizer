# Pinned relics: re-run the optimiser keeping some relics

Status: accepted (maintainer request). Extends ADR 0005 (ranking, diversity) and ADR 0017 (build mix, UI).

## Context

A shown build often has relics the player likes and others they do not. The only lock was the mix rows' padlock (ADR 0017); there was no way to say "keep these two relics, find the rest again".

## Decision

* **A pin is a relic, not a slot.** `GET /api/builds` takes `pin=<handle>,<handle>,...`: decimal `ga_handle`s, the same numbers as the `handles` and `ga_handle` of the builds. Every returned build contains all pinned relics; the optimiser chooses their slots and, when no vessel is selected, the vessel.
* **Validation (HTTP 400).** More than 5 pins (a free slot must remain), a handle listed twice, a handle that is not a relic of the profile, a handle `hero` cannot use as a candidate (its param row or an effect row is missing, or the strict hero rule of ADR 0009 is on), or a value that is not a number. Pins are part of the response-cache key (sorted, so the order does not matter).
* **No fit is not an error.** When the pinned relics cannot all be placed (a vessel has 3 deep slots, normal and deep relics have their own halves, slot colours must match), the response is 200 with `builds: []`, `pin_conflicts: [{code, message, vessel_ids}]` and a summary `pin_message`. Codes: `too_many_normal`, `too_many_deep`, `colour` (more locked relics of one colour than slots that take it), `colour_mix` (each colour fits alone, not together), `pin_unavailable`. With a vessel selected the message starts "The locked relics do not fit this vessel"; without one, only vessels that can host all pins compete and the message starts "No usable vessel can hold all the locked relics" when none can. Conflicts are not cached (nothing is searched). Colour names in the messages are the app's fallback names (Red, Blue, Yellow, Green), not the game's text. Every response carries `pins` (the sorted handles it was computed with, `[]` without), `pin_conflicts` (`[]`) and `pin_message` (`null`).
* **Search (core, `Optimiser::with_pinned`, `best_builds_pinned`).** A pinned relic is its own class, never in the free pool. For each vessel the search enumerates the distinct ways to place the pinned relics in slots that take them (relics of one half and colour are interchangeable between same-colour slots), then runs the existing exact branch and bound over the free slots and relics, starting from the pinned relics' stacking state and score; the bounds are unchanged (a class's bound is a bound of its marginal contribution in any build). Pinned relics score normally: stacking, mix weights, target and the Exploration objective behave as before. With no pin the search is the old one (one all-free placement; compared bit for bit in a test).
* **Diversity ignores pins.** Builds 2 to 5 must still differ from the earlier ones (`DEFAULT_MAX_SHARED` of the **free** relics only); pinned relics are shared by construction and would otherwise forbid every alternative with 4 or more pins.
* **UI (`app/assets/relicpins.js`).** Every relic card of the shown build has a padlock toggle (`aria-pressed`, "Lock this relic" / "Unlock this relic"). Toggling is page state only; nothing is recomputed. A bar above the build tabs appears with at least one lock: "N relic(s) locked", **Re-run with locked relics** and **Clear locks**; a 6th lock is refused with a message in the bar. After a locked run the bar says "Showing builds that keep N locked relic(s)" and the padlocks stay set on the new builds (matched by handle). A `pin_conflict` replaces the builds with its message; **Clear locks** removes the locks and runs again without them when the shown results used locks, else it only clears. Locks are cleared when the hero, the profile, the loaded save or the vessel selection changes, and kept when only the mix or the target changes (they are sent again).

## Consequences

* `/api/weights/contributions` still describes the unpinned top builds of the mix; with locks on, its contribution column is not that of the pinned builds on screen.
* Locks are never stored: a page reload forgets them.
* A locked relic that scores negative still stays in the build; the optimiser only decides the rest.

## Verified

* Core: exhaustive brute force (slots x relics) against the pinned search on 400 random small inventories (scores, relic counts, pins present, conflicts only when no build exists); diversity rule on free relics against the same generator; no-pin equality by bits on 200 inventories; reasons of the conflicts.
* App: validation, cache keys and the `pin_conflicts` shape in unit tests; real page in a browser on a copy of the reference `.co2` (see the change's report).

## Not verified

* Pins together with the Nightlord target on real data (covered by the generic scoring path, not exercised separately).

## Update 2026-12-05: replace the unlocked relics, one build

Maintainer feedback: after locking relics and re-running, the build did not change at all.

**Diagnosis (confirmed).** The relics a player locks are the ones he likes in build 1, the optimum. With those as pins, the best completion of the free slots is the same set of relics that build 1 already had, so build 1 came back unchanged; only builds 2 to 5 differed. The relics he did not lock are the ones he dislikes, and the run was never told to avoid them.

**Exclusions.** `Optimiser::with_excluded(HashSet<u32>)` removes relics (by handle) from the candidate pool, and `GET /api/builds` takes `exclude=<handle>,<handle>,...` (decimal handles). Validation (HTTP 400), in the style of `pin`: a value that is not a number, a handle listed twice, a handle that is not a relic of the profile, a handle that is also pinned, more than 300 entries. The sorted list is part of the response-cache key and the response echoes it as `excluded`, like `pins`. Excluded relics only leave the pool: stacking, mix, target, vessel ownership, pins and the diversity rule behave as before, and an empty list gives bit-identical output (tested). When the pool cannot fill every slot of the best build the response still carries that partial build (empty slots, as before) and a `pool_message`: "No more alternatives for N slot(s): clear the locks to start over". A pin that conflicts with the vessel keeps the `pin_conflict` behaviour and its message.

**One build.** Builds 2 to 5 only offered near-copies of build 1 around the locked relics, so the UI now shows one build and requests `count=1`; the build tab strip is gone. The API keeps `count` (1 to 10) and its limits.

**UI semantics of Re-run.** Pins are the locked relics of the shown build. Exclusions are the relics of the shown build that are not locked, plus those accumulated by earlier re-runs in the session. So each re-run replaces every unlocked relic by the best compatible alternative that was not already rejected. The compatible pool is the whole compatible inventory, which already contains the relics that used to appear in builds 2 to 5; no special pool is needed. The bar reads "N locked, M replaced so far" with **Re-run** (enabled with at least one lock) and **Clear locks**, which resets the pins and the accumulated exclusions and runs a plain search. Changing the hero, the profile, the save or the vessel clears both; changing the mix or the target keeps both and sends them again. A replaced relic's card is a normal card. A re-run is refused in the bar once the exclusions would pass the server's 300. The pure logic is in `relicpins.js` (`rerun`, `clear`, `query`, `bar`), tested with node.

**Verified.** Core: pins and exclusions against the exhaustive reference on 400 random small inventories (no excluded relic in any build, partial builds exercised, empty builds never proposed), and a real-data run (needs `NR_SAVE` and `NR_GAME_DIR`) of two re-run rounds per hero. App: `exclude` validation, cache-key separation, echo and `pool_message` in unit tests.
