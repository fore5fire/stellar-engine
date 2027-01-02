#!/usr/bin/env bash
# Smoke-test boarding and life-support behavior.
set -euo pipefail

cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target
export RUSTC_WRAPPER=

START_SECONDS=$SECONDS

printf '==> Boarding tests\n'
cargo test -p stellar-demo boarding

printf '\n==> Life-support tests\n'
cargo test -p stellar-demo life_support

printf '\n==> Boarding smoke summary\n'
printf '==> PASS: boarding tests\n'
printf '==> PASS: life-support tests\n'
printf '==> Completed in %ds\n' "$((SECONDS - START_SECONDS))"
