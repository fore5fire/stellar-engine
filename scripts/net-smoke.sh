#!/usr/bin/env bash
# Build and run the stellar-server and stellar-net test suites.
set -euo pipefail

cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target
export RUSTC_WRAPPER=

START_SECONDS=$SECONDS

printf '==> Building stellar-server and stellar-net\n'
cargo build -p stellar-server -p stellar-net

printf '\n==> Running stellar-server and stellar-net tests\n'
cargo test -p stellar-server -p stellar-net

printf '\n==> Networking smoke summary\n'
printf '==> PASS: stellar-server tests\n'
printf '==> PASS: stellar-net tests\n'
printf '==> Completed in %ds\n' "$((SECONDS - START_SECONDS))"
