#!/usr/bin/env bash
set -euo pipefail

dry_run=false
include_cache=false

usage() {
    printf 'Usage: %s [--dry-run] [--cache]\n' "${0##*/}"
}

while (($#)); do
    case "$1" in
        --dry-run)
            dry_run=true
            ;;
        --cache)
            include_cache=true
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            printf 'Unknown option: %s\n' "$1" >&2
            usage >&2
            exit 2
            ;;
    esac
    shift
done

paths=(
    /tmp/stellar-target
    /tmp/stellar-check
    /tmp/stellar-target-wasm
    /tmp/release-check
    /tmp/star_profiles_test
    /tmp/biomes_test
    /tmp/lod-verify
    /tmp/verify-stellar
    /tmp/rhai-check-target
    /tmp/rhai-probe-target
    /tmp/stellar-extremes-target
)

if [[ "$include_cache" == true ]]; then
    paths+=("$HOME/.cache/stellar-target")
fi

if [[ "$dry_run" == true ]]; then
    printf '%s\n' "${paths[@]}"
    exit 0
fi

removed_any=false
for path in "${paths[@]}"; do
    if [[ -e "$path" || -L "$path" ]]; then
        printf 'Removing: %s\n' "$path"
        rm -rf -- "$path"
        removed_any=true
    fi
done

if [[ "$removed_any" == false ]]; then
    printf 'No cleanup paths exist.\n'
fi
