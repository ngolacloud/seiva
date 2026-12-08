# Seiva vs real Rust web frameworks

A reproducible benchmark of Seiva against **bare axum, actix-web, Poem, Rocket
and Loco.rs**, on one trivial contract, on one machine, with controls. It
answers two questions honestly:

1. **What does Seiva cost per request** over the router it builds on (axum)
   and over the other mainstream Rust choices?
2. **What does it cost to build**: compile time, binary size, memory?

Measured results and their reading live in
[`docs/benchmarks.md`](../../docs/benchmarks.md). This file is the method.
Do not quote a number without the machine it came from.

## The contract

Six apps, each answering the same two endpoints with the same logic:

| Endpoint | Behaviour |
|---|---|
| `GET /health` | `200` with a tiny JSON body. |
| `POST /v1/notes` | Parse `{"title": "..."}`; an empty or blank title is `422`; otherwise take the next id from an atomic counter, **store** the note in a `Mutex<HashMap>`, and answer `201` with `{"id", "title"}`. |

There is no database. The store is the same write the Seiva scaffold's
in-memory repository performs (`Arc<Mutex<HashMap<u128, Record>>>`), so every
app does equal work and the difference is the framework.

| App | What it is |
|---|---|
| `axum/` | Bare axum 0.8: the router Seiva builds on. The reference point. |
| `actix/` | actix-web 4 with its defaults. One single-threaded runtime per worker. |
| `poem/` | Poem 3 with its defaults. |
| `rocket/` | Rocket 0.5 with its release defaults. |
| `loco/` | The official Loco starter (`loco new --db none --bg blocking --assets none`), its generated production config and default middleware, plus one controller with the contract. |
| `seiva/` | `seiva project new` + `seiva module new notes` from this checkout, untouched except one line (below). The composition root, the module's five layers, the `Problem` errors, the security headers and the request-id layer all stay. |

Each app is its own cargo workspace with its own `Cargo.lock`, so a clean
build compiles that framework alone. The Seiva app takes the framework from
this checkout through a relative `[patch.crates-io]`, as the CLI generates it.

### What was changed in the generated apps, and why

- **Seiva: `create` is `#[public]` instead of `#[requires("notes.create")]`**
  (`seiva/modules/notes/facade/src/lib.rs`). With no authenticator wired the
  guard answers 403, and no other app here has an auth layer. Seiva refuses a
  facade method with no declared policy, so the exception is explicit.
- **Seiva: rate limiting is off**, through its own variable
  (`SEIVA_RATE_LIMIT_MAX_REQUESTS=0`), not a code edit. A load generator is one
  client IP; the default budget would answer it with 429s.
- **Loco: one controller added** (`loco/src/controllers/notes.rs`); the agent
  files and CI workflow the starter also writes were dropped.

Both Seiva controls are security features, not request speed; they stay on in
a real deployment.

### Logging

Each framework keeps its own default. That is part of what it costs:

- axum, actix-web, Poem: no request logging unless you add it.
- Rocket: release profile logs at `critical`, so nothing per request.
- Loco: production config logs JSON at `info`, with its logger middleware on.
- Seiva: JSON at `info`; the scaffold's event publisher logs one line per
  created note.

`./run.sh check` counts the lines each server writes over 100 GETs plus 100
POSTs, so the table in the results shows who logs what. During the load
passes the output goes to `/dev/null`, so no app pays for a disk or a
terminal.

## Controls

- **Pinned CPUs.** The server runs on two physical P-cores (`SERVER_CPUS`,
  default `6-9`), the load generator on two others (`LOAD_CPUS`, `1-4`). They
  never share a core. The defaults were chosen on an Intel Core Ultra 9 185H
  from `thread_siblings_list`; read yours before reusing them.
- **Same thread count.** `WORKERS` (default 4) sets every server's worker
  threads: the tokio runtime of axum, Poem and Rocket built in their `main`,
  `TOKIO_WORKER_THREADS` for the `#[tokio::main]` of Seiva and Loco, and
  `.workers()` for actix-web.
- **Release builds with default profiles.** No app tunes LTO, codegen units or
  the allocator.
- **Quiet machine.** Before every pass, with no server running, the runner
  samples `/proc/stat` for 2 s and waits until fewer than `MAX_BUSY` (default
  3 of 22) CPUs are busy machine-wide, and records the figure. (A load average
  would not do: it still carries the harness's own previous pass for a
  minute.)
- **Repetitions with a rotating order.** `REPS` rounds (default 5); the
  framework order rotates every round, so drift (thermal, other processes)
  does not always hit the same app. A fresh server process per app per round.
- **Median and spread.** Results report the median and the min–max over the
  rounds, never a single best run.
- **Correctness first.** `./run.sh check` proves every app answers 200, 201
  and 422 before anything is measured, and every measured pass records how
  many responses had the expected status.

## Passes, per app per round

1. Warmup: `WARMUP` seconds of each endpoint, discarded.
2. `GET /health`, closed loop: `CONNECTIONS` (64) connections as fast as the
   server answers, `DURATION` seconds. Throughput and latency.
3. `POST /v1/notes`, closed loop. Throughput and latency.
4. `POST /v1/notes` at a **fixed rate** (`RATE`, default 20 000 req/s) with
   `oha --latency-correction`, so every framework gets the same offered load
   and the latencies compare like for like, without coordinated omission.
5. Memory: resident set at idle after start and the peak after all passes.
   The peak includes the notes each app stored, so read it next to the idle
   figure.

`./run.sh compile` then measures, per app, from an empty target directory and
pinned to the server CPUs with `-j COMPILE_JOBS` (4): a clean release build,
an incremental debug rebuild after touching the entry point, the number of
compilation units, and the binary size (as built and stripped). Dependencies
are fetched first, so the network is never timed.

## Run it

```sh
cargo install oha --version 1.17.0 --locked
cargo install loco --version 1.4.0 --locked   # only to regenerate loco/
./run.sh build      # release-build the six apps
./run.sh check      # the contract, and the log lines per request
./run.sh load       # throughput, latency, memory
./run.sh compile    # build cost
```

Each run writes `results/<timestamp>/` (git-ignored): the raw TSVs, every
`oha` JSON, the contract check and `results.md`, made by `report.py` (standard
library only). `ONLY=seiva,axum ./run.sh load` restricts the set.

## What this does not measure

- A database, real business logic or network I/O. A real service spends its
  time there, and the gaps here shrink accordingly.
- Production tuning: allocator, LTO, kernel settings. Every app gets the same
  defaults.
- Features the bare frameworks do not have. Seiva and Loco ship more (contract
  generation, layered modules, security headers, generators). This measures
  what those features cost per request; it does not price them.
