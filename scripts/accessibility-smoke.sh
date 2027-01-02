#!/usr/bin/env bash
# Smoke-test input remapping and HUD accessibility behavior.
set -euo pipefail

cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target
export RUSTC_WRAPPER=

START_SECONDS=$SECONDS

printf '==> Remapping tests\n'
cargo test -p stellar-demo bindings_input

printf '\n==> HUD tests\n'
cargo test -p stellar-demo hud

printf '\n==> Accessibility smoke summary\n'
printf '==> PASS: remapping tests\n'
printf '==> PASS: HUD tests\n'
printf '==> Completed in %ds\n' "$((SECONDS - START_SECONDS))"
