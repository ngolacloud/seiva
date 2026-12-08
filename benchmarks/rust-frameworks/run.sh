#!/usr/bin/env bash
#
# Seiva vs real Rust web frameworks on the SAME trivial contract.
# Method and caveats: README.md next to this file.
#
#   ./run.sh build     release-build every app (no timing)
#   ./run.sh check     verify every app answers the contract (200/201/422)
#   ./run.sh load      throughput, latency and memory, REPS rounds
#   ./run.sh compile   clean release build and incremental debug rebuild
#   ./run.sh all       build + check + load + compile
#
# Every result lands in results/<timestamp>/ (raw TSV + results.md).
#
# Controls (override via environment):
#   SERVER_CPUS   CPUs the server is pinned to            (default 6-9)
#   LOAD_CPUS     CPUs the load generator is pinned to    (default 1-4)
#   WORKERS       server worker threads, same for all     (default 4)
#   CONNECTIONS   concurrent connections                  (default 64)
#   DURATION      measured seconds per pass               (default 10)
#   WARMUP        discarded warmup seconds per endpoint   (default 3)
#   REPS          rounds; the framework order rotates     (default 5)
#   RATE          fixed request rate of the latency pass  (default 20000)
#   MAX_BUSY      wait until fewer than this many CPUs are
#                 busy machine-wide (2 s sample of /proc/stat,
#                 server stopped) before every pass       (default 3)
#   WAIT_MAX      give up waiting after this many seconds (default 1800)
#   COMPILE_JOBS  cargo -j for the compile measurements   (default 4)
#   ONLY          comma list, e.g. ONLY=seiva,axum        (default: all)
#
# The defaults pin the server to two physical P-cores (CPUs 6-9 on the
# Intel Core Ultra 9 185H this was written on: pairs (6,7) and (8,9)) and
# the load generator to two others, so the two never share a core. Read
# /sys/devices/system/cpu/cpu*/topology/thread_siblings_list before
# changing them on another machine.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$HERE"

SERVER_CPUS="${SERVER_CPUS:-6-9}"
LOAD_CPUS="${LOAD_CPUS:-1-4}"
WORKERS="${WORKERS:-4}"
CONNECTIONS="${CONNECTIONS:-64}"
DURATION="${DURATION:-10}"
WARMUP="${WARMUP:-3}"
REPS="${REPS:-5}"
RATE="${RATE:-20000}"
MAX_BUSY="${MAX_BUSY:-3}"
WAIT_MAX="${WAIT_MAX:-1800}"
COMPILE_JOBS="${COMPILE_JOBS:-4}"
ALL_APPS="axum actix poem rocket loco seiva seiva-quiet"
ONLY="${ONLY:-${ALL_APPS// /,}}"
PORT=18190
POST_BODY='{"title":"benchmark"}'

OHA="$(command -v oha || true)"
[ -z "$OHA" ] && [ -x "$HOME/.cargo/bin/oha" ] && OHA="$HOME/.cargo/bin/oha"

# RESULTS=<dir> reuses an existing results directory (e.g. to redo one phase).
OUT="${RESULTS:-$HERE/results/$(date +%Y%m%d-%H%M%S)}"
SERVER_PID=""

log() { printf '\n\033[1m==> %s\033[0m\n' "$*" >&2; }
die() { printf 'run.sh: %s\n' "$*" >&2; exit 1; }
apps() { for a in $ALL_APPS; do [[ ",$ONLY," == *",$a,"* ]] && echo "$a"; done; }
# The apps that have their own build: seiva-quiet is the seiva binary run with
# RUST_LOG=warn, to separate the framework from the scaffold's per-POST log line.
built_apps() { apps | grep -vx seiva-quiet; }
dir_of() { [ "$1" = seiva-quiet ] && echo seiva || echo "$1"; }

# The release binary of each app, relative to its directory.
binary() {
  case "$1" in
    axum | actix | poem | rocket) echo "target/release/bench-$1" ;;
    loco) echo "target/release/bench_loco-cli" ;;
    seiva | seiva-quiet) echo "target/release/benchseiva-api" ;;
  esac
}

# The GET endpoint of each app. Seiva ships its own health endpoints
# (`/health/live`, `/health/ready`); the benchmark uses `/health/live` rather
# than adding a route to the generated code.
health_path() { [[ "$1" == seiva* ]] && echo health/live || echo health; }
HEALTH=health

# Starts app $1 pinned to SERVER_CPUS, stdout+stderr to $2. Every app reads
# PORT; WORKERS sizes the hand-written runtimes, TOKIO_WORKER_THREADS the
# `#[tokio::main]` ones (Seiva, Loco). Each framework keeps its own logging
# defaults (README, "Logging"); the load passes send the output to /dev/null.
start_server() {
  local app=$1 logf=$2 bin
  bin="$HERE/$(dir_of "$app")/$(binary "$app")"
  [ -x "$bin" ] || die "$app is not built ($bin); run ./run.sh build"
  case "$app" in
    loco)
      # The generated production config: JSON logs at info, default middleware.
      # HOST is mandatory there (mailer links); BINDING keeps it on loopback.
      (cd "$HERE/loco" && exec env PORT=$PORT BINDING=127.0.0.1 HOST=http://127.0.0.1 \
        TOKIO_WORKER_THREADS=$WORKERS taskset -c "$SERVER_CPUS" "$bin" start -e production) >"$logf" 2>&1 &
      ;;
    seiva | seiva-quiet)
      local level=info
      [ "$app" = seiva-quiet ] && level=warn
      # The generated main in production mode. Rate limiting is turned off
      # through its own variable (one client IP would get 429s); the drain only
      # delays shutdown, so it is zeroed to keep the rounds short.
      env RUST_LOG=$level SEIVA_HTTP_ADDR=127.0.0.1:$PORT APP_ENV=production SEIVA_RATE_LIMIT_MAX_REQUESTS=0 SEIVA_SHUTDOWN_DRAIN_SECS=0 \
        TOKIO_WORKER_THREADS=$WORKERS taskset -c "$SERVER_CPUS" "$bin" >"$logf" 2>&1 &
      ;;
    *)
      env PORT=$PORT WORKERS=$WORKERS taskset -c "$SERVER_CPUS" "$bin" >"$logf" 2>&1 &
      ;;
  esac
  SERVER_PID=$!
  HEALTH=$(health_path "$app")
  for _ in $(seq 1 200); do
    curl -fsS -o /dev/null "http://127.0.0.1:$PORT/$HEALTH" 2>/dev/null && return 0
    kill -0 "$SERVER_PID" 2>/dev/null || { cat "$logf" >&2; die "$app exited during start"; }
    sleep 0.05
  done
  cat "$logf" >&2
  die "$app did not answer /$HEALTH on :$PORT"
}

stop_server() {
  [ -n "$SERVER_PID" ] || return 0
  kill "$SERVER_PID" 2>/dev/null || true
  wait "$SERVER_PID" 2>/dev/null || true
  SERVER_PID=""
  # A port still bound means the old process is alive: never measure on top of it.
  for _ in $(seq 1 100); do
    ss -Htln "sport = :$PORT" | grep -q . || return 0
    sleep 0.05
  done
  die "port $PORT still bound after stopping the server"
}
trap stop_server EXIT INT TERM

# The server's resident memory, KiB: $2 = VmRSS (now) or VmHWM (peak).
rss_kib() {
  local pid=$1 field=$2
  # Loco runs under the shell's exec; the pid is the server either way.
  awk -v f="$field:" '$1==f {print $2}' "/proc/$pid/status" 2>/dev/null || echo NA
}

# CPUs busy machine-wide, averaged over a 2 s sample of /proc/stat. Taken with
# no server running, so it measures everyone else, not this harness (a load
# average would still carry the previous pass for a minute).
busy_cpus() {
  local u n s i w q sq st t1 i1 t2 i2
  read -r _ u n s i w q sq st _ </proc/stat
  t1=$((u + n + s + i + w + q + sq + st)) i1=$((i + w))
  sleep 2
  read -r _ u n s i w q sq st _ </proc/stat
  t2=$((u + n + s + i + w + q + sq + st)) i2=$((i + w))
  awk -v dt=$((t2 - t1)) -v di=$((i2 - i1)) -v n="$(nproc)" 'BEGIN{printf "%.2f", n * (dt - di) / dt}'
}

wait_quiet() {
  local waited=0 busy
  while :; do
    busy=$(busy_cpus)
    awk -v b="$busy" -v m="$MAX_BUSY" 'BEGIN{exit !(b<m)}' && { echo "$busy"; return 0; }
    [ "$waited" -ge "$WAIT_MAX" ] && die "$busy CPUs stayed busy (>= $MAX_BUSY) for ${WAIT_MAX}s"
    [ $((waited % 120)) -eq 0 ] && log "$busy CPUs busy >= $MAX_BUSY, waiting (${waited}s)"
    sleep 3
    waited=$((waited + 5))
  done
}

# oha against the running server. $1 = get|post, $2 = seconds, $3.. extra flags.
oha_run() {
  local kind=$1 secs=$2
  shift 2
  local args=(--no-tui --output-format json -z "${secs}s" -c "$CONNECTIONS" "$@")
  [ "$kind" = post ] && args+=(-m POST -T application/json -d "$POST_BODY")
  taskset -c "$LOAD_CPUS" "$OHA" "${args[@]}" "http://127.0.0.1:$PORT/$([ "$kind" = post ] && echo v1/notes || echo "$HEALTH")"
}

# What produced the numbers: printed at the top of results.md.
meta() {
  mkdir -p "$OUT"
  [ -f "$OUT/meta.txt" ] && return 0
  {
    echo "cpu        $(lscpu | sed -n 's/^Model name: *//p')"
    echo "kernel     $(uname -r)"
    echo "governor   $(cat /sys/devices/system/cpu/cpufreq/policy0/scaling_governor 2>/dev/null || echo n/a)"
    echo "rustc      $(rustc -V)"
    echo "oha        $("$OHA" --version 2>/dev/null || echo n/a)"
    echo "commit     $(git -C "$HERE" rev-parse --short HEAD 2>/dev/null || echo n/a)"
    echo "server     CPUs $SERVER_CPUS, $WORKERS workers"
    echo "load gen   CPUs $LOAD_CPUS, $CONNECTIONS connections"
    echo "passes     ${WARMUP}s warmup, ${DURATION}s measured, $REPS rounds, fixed rate $RATE req/s"
    echo "quiet gate fewer than $MAX_BUSY of $(nproc) CPUs busy before each pass"
    echo "compile    -j $COMPILE_JOBS on CPUs $SERVER_CPUS"
  } >"$OUT/meta.txt"
}

cmd_build() {
  for app in $(built_apps); do
    log "build $app"
    (cd "$HERE/$app" && cargo build --release --locked)
  done
}

cmd_check() {
  mkdir -p "$OUT"
  local f="$OUT/contract.txt" ok=1
  : >"$f"
  for app in $(apps); do
    start_server "$app" "$OUT/server-$app-check.log"
    local h c i
    h=$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$PORT/$HEALTH")
    c=$(curl -s -w ' %{http_code}' -H 'content-type: application/json' -d "$POST_BODY" "http://127.0.0.1:$PORT/v1/notes")
    i=$(curl -s -w ' %{http_code}' -H 'content-type: application/json' -d '{"title":"   "}' "http://127.0.0.1:$PORT/v1/notes")
    printf '%s\n  GET  /%-17s -> %s\n  POST /v1/notes          -> %s\n  POST /v1/notes (blank)  -> %s\n' \
      "$app" "$HEALTH" "$h" "$c" "$i" | tee -a "$f" >&2
    [ "$h" = 200 ] && [ "${c##* }" = 201 ] && [ "${i##* }" = 422 ] || { echo "  CONTRACT BROKEN" | tee -a "$f" >&2; ok=0; }
    # How much each framework logs per request with its defaults: 100 GETs
    # and 100 POSTs, counting the lines the server wrote meanwhile.
    local before after
    sleep 0.3
    before=$(wc -l <"$OUT/server-$app-check.log")
    "$OHA" --no-tui -n 100 -c 1 "http://127.0.0.1:$PORT/$HEALTH" >/dev/null
    "$OHA" --no-tui -n 100 -c 1 -m POST -T application/json -d "$POST_BODY" "http://127.0.0.1:$PORT/v1/notes" >/dev/null
    sleep 0.3
    after=$(wc -l <"$OUT/server-$app-check.log")
    printf '  log lines per 200 requests: %s\n' "$((after - before))" | tee -a "$f" >&2
    stop_server
  done
  [ "$ok" = 1 ] || die "an app breaks the contract; see $f"
}

cmd_load() {
  [ -n "$OHA" ] || die "oha not found (cargo install oha --locked)"
  meta
  local tsv="$OUT/load.tsv" list n r i app load
  printf 'round\tframework\tpass\trps\tp50_ms\tp99_ms\tok\ttotal\tbusy_cpus\trss_idle_kib\trss_peak_kib\n' >"$tsv"
  read -ra list <<<"$(apps | tr '\n' ' ')"
  n=${#list[@]}
  for r in $(seq 1 "$REPS"); do
    for i in $(seq 0 $((n - 1))); do
      app=${list[$(((i + r - 1) % n))]} # rotate the order each round
      load=$(wait_quiet)
      log "round $r/$REPS: $app ($load CPUs busy)"
      start_server "$app" /dev/null
      local idle
      idle=$(rss_kib "$SERVER_PID" VmRSS)
      oha_run get "$WARMUP" >/dev/null
      oha_run post "$WARMUP" >/dev/null
      for pass in get post rate; do
        local json
        case $pass in
          get) json=$(oha_run get "$DURATION") ;;
          post) json=$(oha_run post "$DURATION") ;;
          rate) json=$(oha_run post "$DURATION" -q "$RATE" --latency-correction) ;;
        esac
        echo "$json" >"$OUT/oha-$app-$pass-r$r.json"
        local want=200
        [ "$pass" = get ] || want=201
        jq -r --arg r "$r" --arg a "$app" --arg p "$pass" --arg w "$want" --arg l "$load" \
          --arg idle "$idle" --arg peak "$(rss_kib "$SERVER_PID" VmHWM)" '
          [ $r, $a, $p,
            (.summary.requestsPerSec | floor),
            (.latencyPercentiles.p50 * 1000 * 1000 | round / 1000),
            (.latencyPercentiles.p99 * 1000 * 1000 | round / 1000),
            (.statusCodeDistribution[$w] // 0),
            ([.statusCodeDistribution[]] | add // 0),
            $l, $idle, $peak ] | @tsv' <<<"$json" >>"$tsv"
      done
      stop_server
    done
  done
  log "load results: $tsv"
}

# The source file that holds each app's handlers (touched for the incremental
# rebuild): a hand-written main, Loco's controller, Seiva's interface layer.
handlers_file() {
  case "$1" in
    loco) echo src/controllers/notes.rs ;;
    seiva) echo modules/notes/interface/src/lib.rs ;;
    *) echo src/main.rs ;;
  esac
}

# Wall-clock seconds of a command, pinned to SERVER_CPUS with -j COMPILE_JOBS.
timed() {
  local t0 t1
  t0=$(date +%s.%N)
  taskset -c "$SERVER_CPUS" "$@" >/dev/null 2>&1 || die "failed: $*"
  t1=$(date +%s.%N)
  awk -v a="$t0" -v b="$t1" 'BEGIN{printf "%.1f", b-a}'
}

cmd_compile() {
  meta
  local tsv="$OUT/compile.tsv" scratch
  printf 'framework\tunits\tclean_release_s\tincr_debug_s\tbinary_bytes\tstripped_bytes\tbusy_cpus\n' >"$tsv"
  scratch=$(mktemp -d)
  for app in $(built_apps); do
    local dir="$HERE/$app" target="$scratch/$app" load clean incr crates bin
    (cd "$dir" && cargo fetch --locked >/dev/null)
    load=$(wait_quiet)
    log "compile $app ($load CPUs busy)"
    clean=$(cd "$dir" && timed env CARGO_TARGET_DIR="$target" cargo build --release --locked --offline -j "$COMPILE_JOBS")
    bin="$target/release/$(basename "$(binary "$app")")"
    crates=$(find "$target/release/.fingerprint" -mindepth 1 -maxdepth 1 -type d | wc -l)
    cp "$bin" "$target/stripped" && strip "$target/stripped"
    (cd "$dir" && timed env CARGO_TARGET_DIR="$target" cargo build --locked --offline -j "$COMPILE_JOBS" >/dev/null)
    # Incremental: touch the file that holds the handlers, the way an edit
    # would, and rebuild debug.
    local handlers
    handlers="$dir/$(handlers_file "$app")"
    [ -f "$handlers" ] || die "$handlers does not exist"
    touch "$handlers"
    incr=$(cd "$dir" && timed env CARGO_TARGET_DIR="$target" cargo build --locked --offline -j "$COMPILE_JOBS")
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$app" "$crates" "$clean" "$incr" \
      "$(stat -c %s "$bin")" "$(stat -c %s "$target/stripped")" "$load" >>"$tsv"
    rm -rf "$target"
  done
  rmdir "$scratch"
  log "compile results: $tsv"
}

report() {
  [ -d "$OUT" ] || return 0
  python3 "$HERE/report.py" "$OUT" >"$OUT/results.md"
  log "report: $OUT/results.md"
}

# One command per line, never `a && b`: bash ignores `set -e` inside a
# function that runs as part of an `&&` list, and a failed build would go on
# to record an empty measurement.
case "${1:-}" in
  build) cmd_build ;;
  check) cmd_check ;;
  load)
    cmd_check
    cmd_load
    report
    ;;
  compile)
    cmd_compile
    report
    ;;
  all)
    cmd_build
    cmd_check
    cmd_load
    cmd_compile
    report
    ;;
  *) sed -n '3,12p' "$0" | sed 's/^# \{0,1\}//'; exit 64 ;;
esac
