#!/usr/bin/env bash
# Verify the mod's byte-pattern signatures, RTTI vtable lookups and the game
# build gate against a real nightreign.exe. Read-only and offline: it only reads
# the file, never starts the game or touches saves.
#
# Usage:
#   scripts/verify-signatures.sh [path/to/nightreign.exe]
#
# Without an argument the exe is $NR_GAME_DIR/nightreign.exe. Run it after every
# game update: exit code 0 means the build is known and every signature is
# unique at its reference address; non-zero means the mod would refuse (unknown
# build) or a pattern is missing, ambiguous or moved. Then re-derive the
# patterns (docs/adr/0007-phase-2-mod-feasibility.md) and add the new build to
# KNOWN_BUILDS in mod/src/signatures.rs only after this passes.
set -euo pipefail
cd "$(dirname "$0")/.."
exec cargo run --quiet -p nr-mod --release --example verify_signatures -- "$@"
