#!/usr/bin/env bash
# Run release verification stages, stopping at the first failure.
set -euo pipefail

cd "$(dirname "$0")/.."

# Use the shared cache target directory and disable the configured Rust
# wrapper for every Cargo stage, including screenshot verification.
export CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target
export RUSTC_WRAPPER=

run_stage() {
    local name=$1
    shift
    local status

    printf '\n==> %s\n' "$name"
    if "$@"; then
        printf '==> OK: %s\n' "$name"
    else
        status=$?
        printf '==> FAILED: %s (exit %d)\n' "$name" "$status" >&2
        exit "$status"
    fi
}

run_stage "Checking workspace formatting" cargo fmt --all -- --check
run_stage "Testing workspace" cargo test --workspace
run_stage "Clippy (physics + engine)" \
    cargo clippy -p stellar-physics -p stellar-engine -- -D warnings
run_stage "Building demo" cargo build -p stellar-demo

if [[ -f scripts/verify.sh ]]; then
    run_stage "Verifying demo screenshot" bash scripts/verify.sh
else
    printf '\n==> Skipping screenshot verification: scripts/verify.sh not found\n'
fi

printf '\n==> Release checks completed successfully\n'
