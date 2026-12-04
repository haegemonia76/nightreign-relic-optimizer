# `.sl2` writes behind an explicit, per-action risk acceptance

Status: accepted (maintainer decision). Supersedes in part ADR 0002.

## Context

ADR 0002 made the `.sl2` (the vanilla, online save) read-only because no evidence existed that an edit cannot cause an online ban. That evidence still does not exist. But players who only have a `.sl2` got proposals and no way to add a preset, and the maintainer decided that the choice belongs to the user.

## Decision

The app may add a preset to the `.sl2`, but only when the user accepts the risk of an account ban, and that the author is not responsible, for that very action. The `.co2` stays the recommended default and behaves as before (no acknowledgement).

## What protects the user

- **Per-action acceptance.** The UI shows a modal ("Edit the online save (.sl2)?") with the ban warning and a required checkbox; Cancel has the focus, Esc cancels. Only then does the request carry `accept_ban_risk: true`. Without it the API answers HTTP 409 `risk_acceptance_required` and does not touch the file. The acceptance is never stored by the server or the page; the next edit asks again.
- **Core refuses by default.** `nr_core::save::apply` takes a `WritePolicy`; the default (`CO2_ONLY`) refuses the `.sl2` exactly as before. Only the app's add-preset endpoint passes `ALLOW_SL2`, and only after the acceptance. Removing presets stays `.co2` only.
- **Game closed.** The same running-game refusal as for the `.co2`, also when the risk was accepted.
- **Backup first.** `NR0000.sl2.bak-<timestamp>` next to the file; the write is refused if the backup cannot be made.
- **Same writer as the `.co2`.** One format (ADR 0002): the container is re-encoded with the original IVs and recomputed checksums. An unmodified `.sl2` re-encodes byte-identically (tested on a copy of a real file).
- **Post-edit verification** on the new bytes before anything is written: same entry count and valid checksums, every other entry byte-equal, relics, heroes, vessels and layout unchanged, existing presets unchanged except their recency counter, exactly the requested presets added, no other byte outside the preset array and checksum changed. After the atomic replace the file is read back and compared with what was written.
- **Nothing is invented.** The tool never adds items; it only arranges relics the player already owns into a preset.

## What is not verified

- Whether Easy Anti-Cheat or the online services react to an edited `.sl2`, or to this particular edit. Nothing was tested against the real online game.
- That the game accepts the written preset on the `.sl2` online profile in every state (checked offline on the `.co2` path only).

The README carries a plain-language disclaimer (as is, no warranty, not affiliated, ban risk, the author is not responsible). It is a disclaimer, not legal advice.
