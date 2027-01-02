#!/usr/bin/env bash
# Build and smoke-test the Stellar demo as a local web bundle.
#
# Usage: scripts/smoke-web.sh
#
# Builds wasm32-unknown-unknown, runs wasm-bindgen, serves the resulting
# bundle with python3 -m http.server on a free local port, and verifies that
# index.html and the generated WASM return HTTP 200 with the expected content
# types. Temporary files and the HTTP server are cleaned up on exit.
set -euo pipefail

cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR=/var/home/bazzite/.cache/stellar-target-wasm
export RUSTC_WRAPPER=

WASM_TARGET=wasm32-unknown-unknown
START_SECONDS=$SECONDS

for tool in cargo wasm-bindgen python3 curl; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "smoke-web.sh: FAIL: $tool not found on PATH" >&2
    exit 2
  fi
done

if command -v rustup >/dev/null 2>&1; then
  if ! rustup target list --installed 2>/dev/null | grep -qx "$WASM_TARGET"; then
    echo "smoke-web.sh: FAIL: Rust target $WASM_TARGET is not installed" >&2
    echo "Install it with: rustup target add $WASM_TARGET" >&2
    exit 2
  fi
fi

OUT_DIR=$(mktemp -d /tmp/stellar-smoke-web.XXXXXX)
LOG_FILE="$OUT_DIR/server.log"
SERVER_PID=""

cleanup() {
  if [[ -n ${SERVER_PID:-} ]]; then
    kill "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
  if [[ -n ${OUT_DIR:-} && -d $OUT_DIR ]]; then
    rm -rf "$OUT_DIR"
  fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

echo "smoke-web.sh: building stellar-demo for $WASM_TARGET (CARGO_TARGET_DIR=$CARGO_TARGET_DIR)"
cargo build -p stellar-demo --target "$WASM_TARGET"

WASM_SRC="$CARGO_TARGET_DIR/$WASM_TARGET/debug/stellar-demo.wasm"
if [[ ! -f $WASM_SRC ]]; then
  echo "smoke-web.sh: FAIL: expected build output missing: $WASM_SRC" >&2
  exit 1
fi

echo "smoke-web.sh: running wasm-bindgen --target web -> $OUT_DIR"
wasm-bindgen --target web --out-dir "$OUT_DIR" "$WASM_SRC"
cp crates/stellar-demo/web/index.html "$OUT_DIR/index.html"

if [[ ! -f $OUT_DIR/stellar-demo.js || ! -f $OUT_DIR/stellar-demo_bg.wasm ]]; then
  echo "smoke-web.sh: FAIL: wasm-bindgen did not produce the expected JS and WASM files" >&2
  ls -la "$OUT_DIR" >&2 || true
  exit 1
fi

pick_free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()'
}

wait_for_ready() {
  local port=$1 i
  for ((i = 0; i < 50; i++)); do
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
      return 1
    fi
    if curl -fsS --max-time 2 -o /dev/null "http://127.0.0.1:$port/index.html"; then
      return 0
    fi
    sleep 0.2
  done
  return 1
}

PORT=""
for attempt in 1 2 3 4 5; do
  PORT=$(pick_free_port)
  echo "smoke-web.sh: serving $OUT_DIR on http://127.0.0.1:$PORT (attempt $attempt)"
  python3 -m http.server "$PORT" --bind 127.0.0.1 --directory "$OUT_DIR" >"$LOG_FILE" 2>&1 &
  SERVER_PID=$!

  if wait_for_ready "$PORT"; then
    break
  fi

  echo "smoke-web.sh: server did not become ready on port $PORT; retrying" >&2
  kill "$SERVER_PID" 2>/dev/null || true
  wait "$SERVER_PID" 2>/dev/null || true
  SERVER_PID=""
  if [[ $attempt -eq 5 ]]; then
    echo "smoke-web.sh: FAIL: python3 -m http.server never became ready" >&2
    cat "$LOG_FILE" >&2 || true
    exit 1
  fi
done

check_url() {
  local label=$1 url=$2 expected_type=$3 result code type size
  result=$(curl -sS --max-time 10 -o /dev/null \
    -w '%{http_code}|%{content_type}|%{size_download}' "$url")
  IFS='|' read -r code type size <<<"$result"

  if [[ $code != 200 || $type != "$expected_type" || $size -le 0 ]]; then
    echo "smoke-web.sh: FAIL: $label: HTTP $code, content-type '$type' (expected $expected_type), $size bytes" >&2
    exit 1
  fi
  echo "smoke-web.sh: OK: $label: HTTP $code, $type, $size bytes"
}

check_url "index" "http://127.0.0.1:$PORT/index.html" "text/html"
check_url "wasm" "http://127.0.0.1:$PORT/stellar-demo_bg.wasm" "application/wasm"

kill "$SERVER_PID" 2>/dev/null || true
wait "$SERVER_PID" 2>/dev/null || true
SERVER_PID=""

echo "smoke-web.sh: OK: WASM smoke test passed in $((SECONDS - START_SECONDS))s"
