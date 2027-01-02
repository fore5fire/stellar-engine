#!/usr/bin/env bash
# Smoke-test EVA and surface-walking behavior.
set -euo pipefail

cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target
export RUSTC_WRAPPER=

START_SECONDS=$SECONDS

printf '==> EVA tests\n'
cargo test -p stellar-demo eva

printf '\n==> Surface-walk tests\n'
cargo test -p stellar-demo surface_walk

printf '\n==> EVA smoke summary\n'
printf '==> PASS: EVA tests\n'
printf '==> PASS: surface-walk tests\n'
printf '==> Completed in %ds\n' "$((SECONDS - START_SECONDS))"
