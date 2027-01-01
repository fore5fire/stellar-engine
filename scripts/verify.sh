#!/usr/bin/env bash
# Repeatable screenshot verification harness.
#
# Usage: scripts/verify.sh [N]
#   N is the screenshot number; the capture is written to
#   docs/screenshot-N.png. When omitted, N is one more than the highest
#   existing docs/screenshot-*.png number (1 if none exist).
#
# Builds the demo with CARGO_TARGET_DIR=/tmp/stellar-target (matching
# scripts/build.sh; the home partition is ~99% full), runs it once with
# --screenshot, and validates the result: the file exists, starts with
# the 8-byte PNG magic, and is non-trivial (> 50 KiB). On success it
# prints the path and reminds the orchestrator to have a vision-enabled
# advisor actually look at the image -- existence/size alone is not a
# visual verification. See docs/verification-4.md for the format of a
# human/vision review of a capture.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/stellar-target}"
MIN_BYTES=51200 # 50 KiB

# Resolve N: explicit argument, or next number after existing captures.
if [[ $# -gt 1 ]]; then
  echo "usage: scripts/verify.sh [N]" >&2
  exit 2
fi
if [[ $# -eq 1 ]]; then
  if ! [[ $1 =~ ^[0-9]+$ ]] || [[ $1 -lt 1 ]]; then
    echo "verify.sh: N must be a positive integer, got: $1" >&2
    exit 2
  fi
  N=$((10#$1))
else
  N=1
  for existing in docs/screenshot-*.png; do
    [[ -e $existing ]] || continue
    base=${existing##*/}
    num=${base#screenshot-}
    num=${num%.png}
    if [[ $num =~ ^[0-9]+$ ]] && ((10#$num >= N)); then
      N=$((10#$num + 1))
    fi
  done
fi
OUT="docs/screenshot-${N}.png"
BIN="$CARGO_TARGET_DIR/debug/stellar-demo"

echo "verify.sh: building stellar-demo (CARGO_TARGET_DIR=$CARGO_TARGET_DIR)"
cargo build -p stellar-demo

echo "verify.sh: capturing $OUT"
# The demo captures one frame after ~3 s and then exits; bound the run
# so a wedged window/GPU cannot hang verification indefinitely.
timeout 180 "$BIN" --screenshot "$OUT"

if [[ ! -f $OUT ]]; then
  echo "verify.sh: FAIL: $OUT was not created" >&2
  exit 1
fi

magic=$(head -c 8 "$OUT" | od -An -tx1 | tr -d ' \n')
if [[ $magic != "89504e470d0a1a0a" ]]; then
  echo "verify.sh: FAIL: $OUT is not a valid PNG (magic bytes: ${magic:-empty})" >&2
  exit 1
fi

size=$(stat -c %s "$OUT")
if (( size <= MIN_BYTES )); then
  echo "verify.sh: FAIL: $OUT is only $size bytes (need > $MIN_BYTES bytes)" >&2
  exit 1
fi

echo "verify.sh: OK: $OUT ($size bytes, valid PNG)"
echo "$OUT"
echo "Next step: send $(pwd)/$OUT to a vision-enabled advisor for visual"
echo "verification (see docs/verification-4.md) -- do not approve the"
echo "capture from its existence, magic bytes, or size alone."
