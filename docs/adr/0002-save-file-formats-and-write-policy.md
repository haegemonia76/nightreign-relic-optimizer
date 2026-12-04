# `.sl2` and `.co2` are one format; the player picks the file; `.sl2` writes stay off until proven safe

Superseded in part by 0015 (the `.sl2` may now be written behind an explicit risk acceptance).

Both files are the same AES-128-CBC BND4 container with the same slot layout (verified on the reference saves). One parser handles both. The player chooses which file to work on and which file to modify.

Write policy:
- `.co2` (Seamless Co-op, outside online play): writable.
- `.sl2` (vanilla, used online): writable only if it is certain that the write cannot cause an online ban. That certainty does not exist today: community reports show ban waves tied to save edits (for example "impossible relics"), and no source defines which edits are safe. Reassigning owned relics into a preset spawns nothing, but that is not proven harmless. So `.sl2` is read-only until evidence says otherwise; revisit this ADR then.

Consequence: a player with only a `.sl2` gets proposals but no phase 1 apply (phase 2, the mod, covers them). A build is computed from and applied to the same selected file.

Each write: backup first, original IV reused, checksum recomputed, refused if the game is running, add a preset only.

Superseded in part by 0015: the `.sl2` write refusal is now the default only; an explicit per-action risk acceptance enables it.
