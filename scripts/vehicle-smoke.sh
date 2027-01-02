#!/usr/bin/env bash
# Smoke-test surface vehicles and their HUD behavior.
set -euo pipefail

cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target
export RUSTC_WRAPPER=

START_SECONDS=$SECONDS

printf '==> Vehicle tests\n'
cargo test -p stellar-demo vehicles

printf '\n==> Vehicle HUD tests\n'
cargo test -p stellar-demo vehicle_hud

printf '\n==> Vehicle smoke summary\n'
printf '==> PASS: vehicles tests\n'
printf '==> PASS: vehicle_hud tests\n'
printf '==> Completed in %ds\n' "$((SECONDS - START_SECONDS))"
