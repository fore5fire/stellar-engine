#!/usr/bin/env bash
# Smoke-test localization and accessibility behavior.
set -euo pipefail

cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target
export RUSTC_WRAPPER=

START_SECONDS=$SECONDS

printf '==> Localization tests\n'
cargo test -p stellar-demo localization

printf '\n==> Accessibility tests\n'
cargo test -p stellar-demo accessibility

printf '\n==> Localization and accessibility smoke summary\n'
printf '==> PASS: localization tests\n'
printf '==> PASS: accessibility tests\n'
printf '==> Completed in %ds\n' "$((SECONDS - START_SECONDS))"
