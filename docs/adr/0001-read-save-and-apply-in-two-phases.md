# Two phases: save-file apply first, mod later

Phase 1 reads the save, proposes builds, and applies one by adding a preset to the `.co2` (game closed, mandatory backup, refused while the game runs). Phase 2 adds a mod that applies a build live. The mod is the riskiest part (Proton injection, EAC, localhost) and the rest of the product has value without it.

## Considered options

- Mod first: rejected, depends on unverified Proton behaviour.
- Save-file only: rejected, the player wants in-game application.
