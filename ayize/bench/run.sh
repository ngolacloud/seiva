#!/usr/bin/env bash
# Same requests, one server at a time, against Rust, Go, Python and Ayize.
#   RUST=<shop-api with rate_limit: None> bench/run.sh [seconds] [connections]
# Extra Ayize builds: AYIZE_EXTRA="label=/path/to/ayize ..."
set -euo pipefail
cd "$(dirname "$0")"
secs=${1:-2}; conns=${2:-32}; out=$(mktemp -d); addr=127.0.0.1:8197; pid=
trap '[ -z "$pid" ] || kill "$pid" 2>/dev/null || true; rm -rf "$out"' EXIT
(cd go && go build -o "$out/go" .); (cd load && go build -o "$out/load" .)

measure() { # label, command...
  local label=$1; shift
  local t0; t0=$(python3 -c 'import time;print(time.time())')
  SHOP_API_RELAY=off SHOP_API_ADDR=$addr "$@" >"$out/log" 2>&1 & pid=$!
  until curl -fs "http://$addr/health/live" >/dev/null 2>&1; do
    kill -0 "$pid" 2>/dev/null || { echo "$label did not start"; cat "$out/log"; exit 1; }; sleep 0.01
  done
  local up; up=$(python3 -c "import time;print(round((time.time()-$t0)*1000))")
  local idle; idle=$(($(ps -o rss= -p "$pid") / 1024))
  for i in $(seq "$conns"); do
    curl -fs "http://$addr/v1/inventories/receive" -H 'Authorization: Bearer shop-token' \
      -H 'Content-Type: application/json' -d "{\"product_id\":\"$i\",\"qty\":1000000000}" >/dev/null
  done
  echo "== $label (up in ${up} ms, ${idle} MB idle)"
  printf 'health    '; "$out/load" -url "http://$addr" -c "$conns" -d "$secs"
  printf 'available '; "$out/load" -url "http://$addr" -c "$conns" -d "$secs" -path /v1/inventories/available -body '{"id":%d}'
  printf 'reserve   '; "$out/load" -url "http://$addr" -c "$conns" -d "$secs" -path /v1/inventories/reserve -body '{"product_id":"%d","qty":1}'
  echo "          $(($(ps -o rss= -p "$pid") / 1024)) MB after load"
  kill "$pid"; wait "$pid" 2>/dev/null || true; pid=
}

[ -z "${RUST:-}" ] || measure "Rust (Seiva)" "$RUST"
measure "Go (net/http)" "$out/go"
measure "Python (stdlib, threads)" python3 server.py
cd ../apps/shop_api
measure "Ayize ($(ayize --version))" ayize run
for extra in ${AYIZE_EXTRA:-}; do measure "Ayize ${extra%%=*}" env ${AYIZE_ENV:-} "${extra#*=}" run; done
