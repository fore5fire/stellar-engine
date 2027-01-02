#!/usr/bin/env bash
# Smoke-test server resource limits and connection/input access controls.
set -euo pipefail

cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target
export RUSTC_WRAPPER=

START_SECONDS=$SECONDS

printf '==> Rate-limit tests\n'
cargo test -p stellar-server rate_limit

printf '\n==> Access-control tests\n'
cargo test -p stellar-server access_control

printf '\n==> Security smoke summary\n'
printf '==> PASS: rate-limit tests\n'
printf '==> PASS: access-control tests\n'
printf '==> Completed in %ds\n' "$((SECONDS - START_SECONDS))"
