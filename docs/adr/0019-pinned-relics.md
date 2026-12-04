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
