#!/usr/bin/env bash
# Build and run the stellar-demo release benchmark locally.
# Usage: scripts/bench-local.sh [seconds]
# The duration can also be set with BENCH_SECONDS (default: 10).
set -euo pipefail

cd "$(dirname "$0")/.."

export CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target
export RUSTC_WRAPPER=

if (( $# > 1 )); then
    printf 'Usage: %s [seconds]\n' "$0" >&2
    exit 2
fi

bench_seconds="${1:-${BENCH_SECONDS:-10}}"
results_file=bench-results.txt

printf 'Building stellar-demo (release)...\n'
cargo build --release -p stellar-demo

printf 'Running benchmark for %s seconds per measured phase...\n' "$bench_seconds"
bench_status=0
"$CARGO_TARGET_DIR/release/stellar-demo" \
    --bench --bench-seconds "$bench_seconds" >"$results_file" 2>&1 || bench_status=$?

printf '\n==> Benchmark results\n'
cat "$results_file"
printf '\n==> Full output saved to %s\n' "$results_file"

if (( bench_status != 0 )); then
    printf 'Benchmark failed with exit status %d\n' "$bench_status" >&2
    exit "$bench_status"
fi

printf '==> Benchmark completed successfully\n'
