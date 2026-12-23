#!/usr/bin/env bash
# Every gate of the Ayize port. Needs only `ayize`; the parity gate also needs python3
# and a built Rust reference:
#   cargo build --release -p shop-api
#   RUST=../target/release/shop-api ./check.sh
set -euo pipefail
cd "$(dirname "$0")"
AYIZE=${AYIZE:-ayize}
[ -z "${RUST:-}" ] || RUST=$(cd "$(dirname "$RUST")" && pwd)/$(basename "$RUST")

echo "-- check"
for p in pkgs/* shop/* apps/*; do
  # `ayize test` does not resolve transitive packages from the manifest, so each package
  # needs its own ayize_modules; `ayize check` reads one file, not its imports.
  (cd "$p" && "$AYIZE" update >/dev/null && "$AYIZE" check)
done
echo "-- layers"; "$AYIZE" run lint.az
echo "-- tests"; (cd apps/shop_api && "$AYIZE" test src/shop_test.az)

if [ -z "${RUST:-}" ]; then echo "-- parity: SKIPPED (set RUST=<shop-api binary>)"; exit 0; fi
echo "-- parity"
r=127.0.0.1:8191 a=127.0.0.1:8192 pids=
trap 'kill $pids 2>/dev/null || true' EXIT
for addr in $r $a; do
  ! curl -s -o /dev/null "http://$addr/" || { echo "$addr is already in use"; exit 1; }
done
SHOP_API_ADDR=$r "$RUST" 2>/dev/null & pids="$!"
(cd apps/shop_api && SHOP_API_RELAY=off SHOP_API_ADDR=$a exec "$AYIZE" run) & pids="$pids $!"
for addr in $r $a; do
  for _ in $(seq 100); do curl -fs "http://$addr/health/live" >/dev/null && break; sleep 0.05; done
done
python3 parity/check.py "http://$r" "http://$a"
