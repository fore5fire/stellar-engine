#!/usr/bin/env bash
# Run the demo headless-ish for a screenshot, then kill it.
# Requires the demo's --screenshot flag (added in M3). Until then this is a
# stub that documents the intended workflow: run the game, wait for the
# scene to settle, capture the window with grim, exit.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT="${1:-screenshot.png}"
echo "screenshot.sh: demo --screenshot support lands in M3; see PLAN.md" >&2
echo "intended: CARGO_TARGET_DIR=/tmp/stellar-target cargo run -p stellar-demo -- --screenshot $OUT" >&2
exit 1
