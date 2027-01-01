#!/usr/bin/env bash
# Local WASM smoke test.
#
# Usage: scripts/test-web.sh
#
# Mirrors the build-web job in .github/workflows/release.yml, but in
# debug mode and fully local:
#   1. cargo build -p stellar-demo --target wasm32-unknown-unknown
#      (CARGO_TARGET_DIR=/tmp/stellar-target-wasm, as in verify.sh /
#      build.sh the home partition is ~99% full)
#   2. wasm-bindgen --target web, plus crates/stellar-demo/web/index.html
#      copied into a temp output directory
#   3. Serves that directory with `python3 -m http.server` on a free
#      port and curls `/` and the generated .wasm file, asserting
#      HTTP 200 and the expected content-type for each.
# Exits non-zero on any failure. The HTTP server and the temp output
# directory are cleaned up via a trap on exit (success or failure).
# A missing wasm-bindgen is a usage/setup error: exit 2 with install
# instructions instead of failing silently after a long build.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/stellar-target-wasm}"
WASM_TARGET="wasm32-unknown-unknown"
START_SECONDS=$SECONDS

# --- Prerequisite checks (fail fast, before the long build) ---------------

if ! command -v wasm-bindgen >/dev/null 2>&1; then
  echo "test-web.sh: FAIL: wasm-bindgen not found on PATH" >&2
  echo "Install it (matching the version pinned in Cargo.lock / release.yml):" >&2
  echo "  cargo install --locked wasm-bindgen-cli --version 0.2.132" >&2
  echo "or, on Linux, download the prebuilt release from" >&2
  echo "  https://github.com/rustwasm/wasm-bindgen/releases" >&2
  echo "(CI uses jetli/wasm-bindgen-action@v0.2.0, version 0.2.132)." >&2
  exit 2
fi

for tool in python3 curl; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "test-web.sh: FAIL: $tool not found on PATH" >&2
    exit 2
  fi
done

if command -v rustup >/dev/null 2>&1; then
  if ! rustup target list --installed 2>/dev/null | grep -qx "$WASM_TARGET"; then
    echo "test-web.sh: FAIL: Rust target $WASM_TARGET is not installed" >&2
    echo "Install it with:" >&2
    echo "  rustup target add $WASM_TARGET" >&2
    exit 2
  fi
fi

# wasm-bindgen CLI refuses a .wasm built against a different crate
# version; warn early (the wasm-bindgen step itself will fail non-zero
# if the versions really are incompatible).
locked_version=$(awk '/^name = "wasm-bindgen"$/{getline; print $3}' Cargo.lock | tr -d '"' || true)
cli_version=$(wasm-bindgen --version | awk '{print $2}' || true)
if [[ -n $locked_version && -n $cli_version && $cli_version != "$locked_version" ]]; then
  echo "test-web.sh: WARNING: wasm-bindgen CLI $cli_version != crate $locked_version in Cargo.lock" >&2
  echo "test-web.sh: WARNING: reinstall with: cargo install --locked wasm-bindgen-cli --version $locked_version" >&2
fi

# --- Temp output dir + cleanup ---------------------------------------------

OUT_DIR=$(mktemp -d /tmp/stellar-web-test.XXXXXX)
LOG_FILE=$(mktemp /tmp/stellar-web-test-server.XXXXXX.log)
SERVER_PID=""

cleanup() {
  if [[ -n ${SERVER_PID:-} ]]; then
    kill "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
  if [[ -n ${OUT_DIR:-} && -d $OUT_DIR ]]; then
    rm -rf "$OUT_DIR"
  fi
  if [[ -n ${LOG_FILE:-} && -f $LOG_FILE ]]; then
    rm -f "$LOG_FILE"
  fi
}
trap cleanup EXIT INT TERM

# --- Build -----------------------------------------------------------------

WASM_SRC="$CARGO_TARGET_DIR/$WASM_TARGET/debug/stellar-demo.wasm"
echo "test-web.sh: building stellar-demo for $WASM_TARGET (debug, CARGO_TARGET_DIR=$CARGO_TARGET_DIR)"
cargo build -p stellar-demo --target "$WASM_TARGET"

if [[ ! -f $WASM_SRC ]]; then
  echo "test-web.sh: FAIL: expected build output missing: $WASM_SRC" >&2
  exit 1
fi

echo "test-web.sh: running wasm-bindgen --target web -> $OUT_DIR"
wasm-bindgen --target web --out-dir "$OUT_DIR" "$WASM_SRC"
cp crates/stellar-demo/web/index.html "$OUT_DIR/"

# --target web emits stellar-demo.js + stellar-demo_bg.wasm.
if [[ ! -f $OUT_DIR/stellar-demo.js || ! -f $OUT_DIR/stellar-demo_bg.wasm ]]; then
  echo "test-web.sh: FAIL: wasm-bindgen did not produce stellar-demo.js / stellar-demo_bg.wasm in $OUT_DIR" >&2
  ls -la "$OUT_DIR" >&2 || true
  exit 1
fi

# --- Serve on a free port and smoke-test it --------------------------------

pick_free_port() {
  python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()'
}

wait_for_ready() {
  local port=$1 i
  for ((i = 0; i < 50; i++)); do
    kill -0 "$SERVER_PID" 2>/dev/null || return 1
    if curl -sS --max-time 2 -o /dev/null "http://127.0.0.1:$port/"; then
      return 0
    fi
    sleep 0.2
  done
  return 1
}

PORT=""
for attempt in 1 2 3 4 5; do
  PORT=$(pick_free_port)
  echo "test-web.sh: serving $OUT_DIR on http://127.0.0.1:$PORT (attempt $attempt)"
  python3 -m http.server "$PORT" --bind 127.0.0.1 --directory "$OUT_DIR" >"$LOG_FILE" 2>&1 &
  SERVER_PID=$!
  if wait_for_ready "$PORT"; then
    break
  fi
  echo "test-web.sh: server did not become ready on port $PORT; retrying" >&2
  kill "$SERVER_PID" 2>/dev/null || true
  wait "$SERVER_PID" 2>/dev/null || true
  SERVER_PID=""
  if [[ $attempt -eq 5 ]]; then
    echo "test-web.sh: FAIL: python3 -m http.server never became ready" >&2
    cat "$LOG_FILE" >&2 || true
    exit 1
  fi
done

# Assert HTTP 200 and content-type for a URL. $1 = label, $2 = URL,
# $3 = expected content-type.
check_url() {
  local label=$1 url=$2 expected_type=$3 result code type size
  result=$(curl -sS --max-time 10 -o /dev/null -w '%{http_code} %{content_type} %{size_download}' "$url")
  code=${result%% *}
  rest=${result#* }
  type=${rest%% *}
  size=${rest##* }
  if [[ $code != "200" || $type != "$expected_type" || $size -le 0 ]]; then
    echo "test-web.sh: FAIL: $label: $url -> HTTP $code, content-type '$type' (expected $expected_type), ${size} bytes" >&2
    exit 1
  fi
  echo "test-web.sh: OK: $label: $url -> HTTP $code, $type, $size bytes"
}

check_url "index" "http://127.0.0.1:$PORT/" "text/html"
check_url "wasm"  "http://127.0.0.1:$PORT/stellar-demo_bg.wasm" "application/wasm"

# Explicitly stop the server here too (the EXIT trap is the backstop).
kill "$SERVER_PID"
wait "$SERVER_PID" 2>/dev/null || true
SERVER_PID=""

echo "test-web.sh: OK: WASM smoke test passed in $((SECONDS - START_SECONDS))s"
