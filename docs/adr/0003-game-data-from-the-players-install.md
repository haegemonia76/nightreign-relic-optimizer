# Effect names, values and rules come from the player's install

Effect, relic and vessel names, values and stacking rules are read at runtime from `regulation.bin` and the game's texts in the player's own installation. Nothing extracted from the game is redistributed. Only weight profiles are versioned in this repo.

The reference project `er-save-manager` ships such tables but is source-available (not MIT) since 2026-07-22; its code and tables are not reused. The save format is re-implemented from its documented layout.


## Spike 1 findings (2026-11-30, Linux, reference install)

Verified:
- `regulation.bin`: 16-byte IV (zeros) + AES-256-CBC (Nightreign key, public) -> DCX (zstd) -> BND4 with 252 PARAM files. About 30 lines of code, no Windows tooling.
- Row tables decode by ID. `AttachEffectParam` row IDs match the effect IDs stored on the player's relics.
- `AntiqueStandParam` (vessels) decodes exactly: hero, 3 normal slot colours, 3 deep slot colours (Wylder's Chalice reads `[0,2,4]` / `[0,1,3]`, as in the save).
- `EquipParamAntique` (relics): colour, deep flag, effect-table IDs for 3 effects and 3 curses.
- `AttachEffectParam` carries hero restrictions (`allowWylder` ...), `compatibilityId`, `exclusivityId`, `isStrongestEffect`, `isLowerValueStronger`, `displayedModifierValue`, `attachTextId`, passive SpEffect IDs. Stacking rules are therefore readable.

Not verified:
- Effect and relic names: they live in the game's text archives (`msgbnd`) inside `data*.bdt/bhd`, which need the BHD5 archive keys. Not attempted.
- Numeric values through `SpEffectParam` (present in the BND4, not decoded).

Licence decision (2026-12-01): the repository is GPL-3.0 (see `LICENSE`), so Smithbox's GPL-3.0 paramdef layouts can be used directly, with attribution. `er-save-manager` code and tables are still not reused (source-available, not GPL-compatible).

## Spike 2 findings (texts, 2026-11-30)

Verified end to end on the reference install, with the player's own files only:
- `nightreign.exe` embeds 6 RSA public keys (PEM text). They decrypt the 7 `.bhd` headers (`data0..3`, `dlc01`, `sd`, `sd_dlc01`; BHD5, ER layout, 64-bit file hashes, path hash `h = h*0x85 + c` over the lower-cased path).
- Entries in `.bdt` are AES-128-ECB with the key and ranges stored in the BHD.
- The text bundle `/msg/engus/item_dlc01.msgbnd.dcx` (in `data0`) is DCX/Oodle Kraken. The pure-Rust crate `oozextract` (MIT) decompresses it; `ooz` via Python failed. It holds `AttachEffectName`, `AntiqueName` (+ `_dlc01`) FMGs.
- Names resolve 100% on both saves: relic types 246/246 and 253/253 via `AntiqueName`; effects 356/356 and 358/358 via `AttachEffectParam.attachTextId` (not the effect ID itself: 27 effects would be missed).
- Language follows the folder (`engus`); other languages are separate bundles.

Still open: numeric values behind effects (`passiveSpEffectId` -> `SpEffectParam`). Many effect names already carry their tier ("+2"), so a first version can weight by effect ID.

The bundle name `item_dlc01` holds the base texts too; `item.msgbnd.dcx` is not present under that hash. Do not assume vanilla Elden Ring file names.
