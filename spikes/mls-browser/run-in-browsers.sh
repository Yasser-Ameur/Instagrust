#!/usr/bin/env bash
# Runs one sn-mls wasm test target in headless Chromium and headless Firefox without a WebDriver
# binary: wasm-bindgen-test-runner serves its page in interactive mode (NO_HEADLESS=1) and the
# drivers of this folder open it, wait for the result line and print the page and its console.
#
#   bash spikes/mls-browser/run-in-browsers.sh <test target> [--release]
#
# Run from the repository root with .tools/bin holding the wasm-bindgen tools (`cargo install wasm-bindgen-cli --version 0.2.130 --locked --root .tools`).
set -euo pipefail
target="$1"
shift
port=$((8400 + RANDOM % 400))
log="$(mktemp)"
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=.tools/bin/wasm-bindgen-test-runner
cargo test -p sn-mls --target wasm32-unknown-unknown "$@" --test "$target" --no-run
NO_HEADLESS=1 WASM_BINDGEN_USE_BROWSER=1 WASM_BINDGEN_TEST_ADDRESS="127.0.0.1:$port" \
  cargo test -p sn-mls --target wasm32-unknown-unknown "$@" --test "$target" >"$log" 2>&1 &
cargo_pid=$!
stop() {
  # The runner keeps serving until killed; stop the one listening on this run's port.
  local pid
  pid="$(netstat -ano | awk -v p="127.0.0.1:$port" '$2 == p && $4 == "LISTENING" { print $5; exit }')"
  if [ -n "$pid" ]; then taskkill //PID "$pid" //F >/dev/null 2>&1 || true; fi
  kill "$cargo_pid" 2>/dev/null || true
  rm -f "$log"
}
trap stop EXIT
for _ in $(seq 1 120); do
  grep -q "Ctrl-C" "$log" && break
  sleep 1
done
status=0
py spikes/mls-browser/drive_chromium.py "http://127.0.0.1:$port/" chromium "test result:" 900 || status=1
node spikes/mls-browser/drive_firefox.mjs "http://127.0.0.1:$port/" "test result:" 900 || status=1
exit $status
