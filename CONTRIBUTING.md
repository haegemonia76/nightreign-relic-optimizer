# Contributing

This is a hobby project (GPL-3.0). Contributions are welcome under the rules below. Maintainers may decline a pull request without a detailed justification, and there is no guaranteed response time.

## Workflow

1. **Always open an issue first.** Every pull request must start from an issue (a bug, a feature, or a task) that describes the problem and, for a feature, what you plan to do. Wait for a maintainer to agree on the approach before writing the code. A pull request without a linked issue is closed.
2. Fork the repository and open a pull request against `main`. Nobody pushes to `main` directly except the maintainer.
3. Link the issue in the pull request description (`Closes #N`).
4. One topic per pull request. Add tests when behaviour changes. Tests must not need the game or a real save (the ones that do are skipped without one).
5. Before opening it, run:
   - `cargo fmt --check`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo test --workspace --release`
   - `node --check app/assets/*.js` and the tests in `app/tests/js/`

## What must never be committed

- **Game text.** Only ids, numbers and categories. No names or descriptions of effects, relics or other items, and no copied game text. Boss names come from the maintainer's design in `core/data/targets.toml`.
- **Game or save files.** No saves (`.sl2`, `.co2`), parameter tables, game executables or DLLs, and no extracted game data.
- **Personal data.** No Steam ids, user names, personal paths, or unredacted logs.

## Safety of applying builds

Do not weaken the safeguards around writing to a save or to the running game: refusal with Easy Anti-Cheat, the single known game build, checked writes with read-back and undo, the user's confirmation, and the ban-risk acceptance for `.sl2`. A change to them is discussed in the issue first. Never test with Easy Anti-Cheat enabled.

## Conventions

- Interface text, code and documentation are in English.
- Design decisions go in `docs/adr/` (see `CONTEXT.md` for the vocabulary).

## License

By contributing you agree that your contribution is published under GPL-3.0. There is no CLA.
