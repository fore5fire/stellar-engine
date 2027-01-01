#!/usr/bin/env bash
# Thin wrapper around scripts/verify.sh: build the demo, capture
# docs/screenshot-N.png (default: next number), and validate the PNG.
# Usage: scripts/screenshot.sh [N]
set -euo pipefail
exec "$(dirname "$0")/verify.sh" "$@"
