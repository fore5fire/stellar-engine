#!/usr/bin/env bash
# Build the demo locally (Linux). Honors the PLAN.md build discipline:
# target dir under /tmp (home partition is ~99% full), single crate, check
# first. Usage: scripts/build.sh [--release] [--check]
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/stellar-target}"
MODE=release
case "${1:-}" in
  --check)   cargo check -p stellar-demo ;;
  --release) cargo build --release -p stellar-demo ;;
  *)         cargo build -p stellar-demo ;;
esac
