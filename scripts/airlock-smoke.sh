#!/usr/bin/env bash
# Smoke-test airlock cycling, capture, and servicing behavior.
set -euo pipefail

cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target
export RUSTC_WRAPPER=

START_SECONDS=$SECONDS

printf '==> Airlock tests\n'
cargo test -p stellar-demo airlock

printf '\n==> Airlock smoke summary\n'
printf '==> PASS: airlock tests\n'
printf '==> Completed in %ds\n' "$((SECONDS - START_SECONDS))"
