#!/usr/bin/env bash
# Smoke-test suit HUD view, formatting, and state behavior.
set -euo pipefail

cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target
export RUSTC_WRAPPER=

START_SECONDS=$SECONDS

printf '==> Suit HUD tests\n'
cargo test -p stellar-demo suit_hud

printf '\n==> Suit HUD smoke summary\n'
printf '==> PASS: suit HUD tests\n'
printf '==> Completed in %ds\n' "$((SECONDS - START_SECONDS))"
