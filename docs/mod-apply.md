# In-game apply (issue #29): dry run first, then a real apply

This is the maintainer's procedure for the in-memory apply of a build. Read
ADR 0007 (mechanism, risks) and ADR 0008 (no screen detection) first. It only
works offline / with me3, never with Easy Anti-Cheat.

## What "apply" means

For the hero chosen **in the app** and the chosen vessel, the mod

1. sets the vessel's six relic handles (three normal, three deep), replacing
   whatever that vessel holds now, and
2. sets the hero's current vessel to that vessel.

Presets are left alone (no preset is added, the current preset index is not
touched), other heroes and vessels are not touched. The game keeps the change
in memory and writes it at its next save; the app never writes the save file
on this path. The mod keeps the old values so **Undo** restores them in the
same session.

Apply from the **Hold with the Relic Rites screen closed**. The mod does not
look at any screen (ADR 0008).

## How it is done, and why (setter analysis, build 1.03.3.0)

The game's own "equip a preset" code (call site near RVA `0xb4c4c9`) uses three
setters on the preset container. Disassembled:

| Setter (RVA) | Effect |
|---|---|
| `VesselRelicsSet` (`0x1dfdc0`: container, vessel id, 24 bytes of handles, hero) | Looks the vessel record up (`0x1e0400`, a lookup only: param table query to choose the tree, then tree searches) and, if found, copies 24 bytes (six handles) to `record+4` with two plain stores. Nothing after the copy: no flag, no counter, no lock, no queued event. |
| `CurrentVesselSet` (`0x1dfe00`: container, hero, vessel id) | Finds the hero node and does one `mov dword [node+0x2C], id`. |
| `CurrentPresetSet` (`0x1dfe60`) | One byte store at `node+0x29`. **Not used**: presets are left alone. |

They only write plain data fields, so the mod does **not call any game code**.
It performs exactly those stores itself: six 32-bit stores of the handles at
`vessel record+4..+0x1C`, then one 32-bit store of the vessel id at the hero
node `+0x2C`. The lookup is replicated by walking the same trees the probe
already reads. Each store goes through a writer that accepts only these two
field kinds, checks the address with `VirtualQuery` (committed, `PAGE_READWRITE`,
not a guard page, 4-byte aligned), does one atomic 4-byte store, and the mod
reads the value back. Page protections are never changed; there is no hook,
no vtable patch and no thread suspension.

**Not replicated (unverified):** after the setters the game's own sequence
reads a per-hero value (`0x1e55c0`) and, for the selected hero, refreshes the
player's data (`0x202aa0`, which writes `PlayerGameData+0xE8` and calls
`0x20d090`). That is probably where equipped relics' effects reach the
character. Direct writes skip it, so the **effects** of the new relics may not
change until the game re-evaluates (opening Relic Rites, leaving and entering
an area). Whether the Relic Rites screen shows the new relics is exactly what
the real-apply test below finds out.

## Safety gates (all must hold before the mod writes a byte)

The default is a dry run. A real write needs **all** of:

* the request has `dry_run = false` (the app's "Dry run" box unchecked);
* the request carries `confirmed = true`: the app sets it only while the user's
  one-time confirmation exists (`mod-ack.toml` in the app's config directory,
  ADR 0014); a request without it, including one from an older app that does
  not know the field, is refused with `confirmation_required`;
* the mod's guard passed (me3 host present, no Easy Anti-Cheat) and the build
  gate passed (known game build);
* the game reports a loaded character;
* hero 1-10 and present in the game's hero tree; the vessel is one of that
  hero's vessels (universal 19xxx or the hero's own x000-x006);
* exactly six handles (0 = empty), no duplicates, every non-zero handle present
  in a **fresh** scan of the game's relic inventory;
* no undo snapshot is pending (otherwise the request must say `replace`, which
  the app does not offer; undo first).

If a store fails or does not read back, the earlier stores are rolled back and
the answer says so. Every step (plan, old value, new value, result) is logged to
`nr-mod.log`. The app additionally refuses when Easy Anti-Cheat is detected,
when no character is loaded, when the mod's relic inventory is missing, and when
a relic of the build is ambiguous (identical copies) or unmatched in the game by
content. The app translates the save's relic handles to the game's by content
(`HandleMap`); the mod re-validates the game handles.

Risks that remain: the writes run on the mod's own thread, not on a game thread.
A 4-byte aligned store is atomic, but the game could read the six handles
between two of the stores and see a half-changed vessel for a moment; apply in
the quiet Hold. The target memory could in theory move between the check and the
store (a crash); the checked structures are long-lived container nodes.

## 1. Dry run (changes nothing)

1. Back up the save anyway: copy the character's `NR0000.co2` somewhere safe.
2. Build the mod and put `nr_mod.dll` in `~/nr-mod-test/` as before
   (`cargo xwin build --release --target x86_64-pc-windows-msvc -p nr-mod`).
   There is no opt-in file to create; the real apply needs the one-time
   confirmation in the app (section 2).
3. Start the app (`nr-app --link-dir ~/nr-mod-test`) and the game
   (`me3 launch --game nightreign -p nr-mod-test`). Load a character, stand in
   the Hold, Relic Rites **closed**.
4. In the app: load the matching save, pick the hero (the game's selected hero
   is shown for information only), keep **Dry run** checked, press
   **Apply in game** on a build.
5. Expected in the app: "Dry run succeeded: nothing was written." and, per
   slot, `old relic -> new relic` for the vessel, plus the line about the
   hero's current vessel. Nothing changes in the game.
6. Expected in `~/nr-mod-test/nr-mod.log`: a line
   `apply: hero H vessel V relics [..] dry_run=true replace=false: dry run ok (nothing written)`
   followed by seven `plan:` lines (six slots, the current vessel).
7. Also try (expect refusals, nothing written): press Apply with Dry run
   **unchecked** before confirming in the app: the app answers
   `confirmation_required` ("Confirm once in the app that the mod may edit the
   running game before applying.") without contacting the mod. Try it on the
   title screen (no character) after confirming: "the game has no loaded
   character".

**Send back:** `nr-mod.log`, and a screenshot or copy of the app's result text
for a dry run on a vessel that currently holds relics (to check the "old" side
shows what the game has).

## 2. Confirm in the app

Confirm once in the app that the mod may edit the running game (the app
stores it as `mod-ack.toml` in its config directory; `GET /api/mod/ack` shows
it, `POST /api/mod/ack` with `{"accept": true}` gives it, `DELETE /api/mod/ack`
or `{"accept": false}` withdraws it). It is read at every apply, so withdrawing
takes effect at once.

## 3. Real apply

Use a character and a vessel you can afford to lose (no real progress at
stake). With the `.co2` backed up and the game offline:

1. In the Hold, Relic Rites **closed**. Note what the target vessel holds now.
2. In the app, **uncheck Dry run**, press **Apply in game**, confirm the dialog.
3. Expected: "Applied in the running game.", the per-slot changes, and in
   `nr-mod.log` seven `write 0x...: old -> new` lines then `apply: done; undo
   snapshot kept`.
4. Open **Relic Rites** and look at that vessel: do the new relics show? Also
   check whether the effects (stats) changed, and whether the vessel is now the
   hero's selected one.
5. Do not save and quit the game yet; first test Undo.

## 4. Undo

Press **Undo last in-game apply** (enabled after a real apply). Expected: "Restored
the previous relics in the game."; the vessel shows its old relics again in
Relic Rites; the log has `undo: restored`. Undo refuses if the game changed that
vessel in the meantime ("the game changed this vessel since the apply") so it
never overwrites newer changes, and it needs the confirmation too. A second
real apply while an undo is pending is refused.

**Send back for 3 and 4:** `nr-mod.log`; what Relic Rites showed after apply
(new relics yes/no, effects changed yes/no, vessel selected yes/no); what it
showed after undo; whether the game stayed stable (no crash, no relic count
changes, no duplicated or missing relics). If the game survived, also say
whether, after saving, quitting and reloading, the new relics persisted (the
`.co2` backup lets you go back).

## Checks run in development

Pure planning, validation, refusal matrix (every gate), snapshot and undo logic
are unit-tested against synthetic memory with a recording writer. The real writer
is tested by `mod/examples/probe_selftest.rs` under Proton in a scratch prefix
on its own allocated memory (write, read back, restore, refusal of read-only,
guard, no-access, reserved, null and misaligned targets).
