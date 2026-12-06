# Security policy

## Supported versions

The latest release only.

## Reporting a vulnerability

Use GitHub's private reporting: the **Security** tab, then **Report a vulnerability**. Do not open a public issue for a vulnerability. This is a hobby project: I answer when I can, with no guaranteed delay.

Please do not attach a real save file or any game data to a report.

## In scope

- The local link between the app and the mod (`127.0.0.1`, per-run token).
- Writes to save files (`.co2`, `.sl2`) and their backups.
- The mod's writes to the game's memory.
- File-system access and the app's HTTP API inputs.

## Out of scope

- Account bans or save loss: the README warns about them and the tool gives no guarantee.
- Bypassing Easy Anti-Cheat: the project does not do it and refuses to run with it.
- Flaws in the game itself.
