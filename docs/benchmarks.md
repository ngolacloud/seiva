# Benchmarks: Seiva vs Rust web frameworks

This page measures Seiva against the frameworks a Rust team would actually
weigh it against: **bare axum** (the router Seiva builds on), **actix-web**,
**Poem**, **Rocket** and **Loco.rs** (the closest batteries-included
neighbour). Same contract, same machine, pinned CPUs, five rounds, median and
spread.

The harness lives in
[`benchmarks/rust-frameworks/`](https://github.com/ngolacloud/seiva/tree/main/benchmarks/rust-frameworks);
its README is the full method. Everything below is reproducible with
`./run.sh all`.

> **Read the caveats.** One developer machine, loopback, a near-empty handler.
> The figures show where Seiva stands and what its defaults cost per request;
> they are not a universal ratio. Re-measure on your hardware before you quote
> one.

## In one paragraph

On a trivial request Seiva serves **about 60% of bare axum's throughput**: at
the level of Rocket, above Loco, below actix-web and Poem. At an equal offered
load its latency sits with Rocket and Loco: **p99 about 0.4 ms**, against
0.22–0.24 ms for the bare routers. That gap is what Seiva's always-on layers
cost per request (security headers, request id, a per-request timeout, the
module and facade layers), about **13 µs of CPU per request** on this
machine. Next to
Loco, the other framework with batteries, Seiva is faster on every pass, starts
in half the memory, builds in about half the time and ships a binary less than
half the size.

## What was measured

Seven servers, one contract (no database):

- `GET /health`: a tiny JSON body. Seiva answers its own built-in
  `/health/live` rather than a route added to the generated code.
- `POST /v1/notes`: parse `{"title"}`, `422` on a blank title, take the next
  id, **store** the note in a `Mutex<HashMap>`, answer `201 {"id","title"}`.
  The store is the write Seiva's scaffolded in-memory repository performs, so
  every app does the same work.

| Server | Version | What it is |
|---|---|---|
| axum | 0.8.9 | bare router, the reference |
| actix-web | 4.22.0 | defaults; one single-threaded runtime per worker |
| Poem | 3.1.12 | defaults |
| Rocket | 0.5.4 | release defaults |
| Loco.rs | 1.4.0 | the official starter (`--db none --bg blocking --assets none`), its generated production config |
| Seiva | this commit | `seiva project new` + `seiva module new notes`, with `create` declared `#[public]` and rate limiting off by its variable |
| seiva-quiet | this commit | the same binary with `RUST_LOG=warn` |

`seiva-quiet` exists because the scaffold's event publisher logs one `info`
line per created note (100 lines for 100 POSTs; every other server logs
nothing per request with its defaults). It separates the framework from that
scaffold choice.

**Setup.** Intel Core Ultra 9 185H, Linux 7.0, `performance` governor, rustc
1.99.1, `oha` 1.17.0. Server pinned to two physical P-cores (CPUs 6–9) with
4 worker threads for every framework; load generator on two other P-cores
(CPUs 1–4), 64 connections. Per pass: 3 s warmup, 10 s measured. Five rounds,
the framework order rotating every round, a fresh process each time. Before
each pass the runner waited until fewer than 3 of 22 CPUs were busy; the
measured figure was median 0.37, max 1.43. Every request of every measured
pass answered the expected status.

## Results

Median over five rounds, min–max in brackets.

### GET /health, closed loop

| Server | req/s | vs axum | p50 ms | p99 ms |
|---|---:|---:|---:|---:|
| axum | 192 757 (174 819–194 944) | 100% | 0.317 | 0.733 |
| actix-web | 204 885 (196 502–212 355) | 106% | 0.078 | 5.696 |
| Poem | 175 801 (174 590–181 593) | 91% | 0.350 | 0.784 |
| Rocket | 112 632 (109 131–113 070) | 58% | 0.568 | 1.012 |
| Loco.rs | 93 039 (91 677–96 562) | 48% | 0.686 | 1.260 |
| **Seiva** | 119 119 (112 249–121 671) | 62% | 0.533 | 0.977 |
| seiva-quiet | 121 603 (118 838–122 132) | 63% | 0.524 | 0.944 |

### POST /v1/notes, closed loop

| Server | req/s | vs axum | p50 ms | p99 ms |
|---|---:|---:|---:|---:|
| axum | 154 294 (141 753–155 776) | 100% | 0.397 | 0.810 |
| actix-web | 180 684 (167 309–184 381) | 117% | 0.343 | 0.539 |
| Poem | 156 626 (146 788–158 580) | 102% | 0.391 | 0.794 |
| Rocket | 95 809 (85 989–98 430) | 62% | 0.665 | 1.194 |
| Loco.rs | 85 070 (80 105–85 641) | 55% | 0.716 | 1.508 |
| **Seiva** | 89 782 (86 700–90 219) | 58% | 0.676 | 1.421 |
| seiva-quiet | 99 897 (98 771–101 462) | 65% | 0.607 | 1.261 |

### POST /v1/notes at a fixed 20 000 req/s (latency-corrected)

The same offered load for everyone, so these latencies compare like for like
(closed-loop latency mostly mirrors throughput).

| Server | p50 ms | p99 ms |
|---|---:|---:|
| axum | 0.094 (0.093–0.121) | 0.239 (0.223–2.228) |
| actix-web | 0.084 (0.083–0.102) | 0.220 (0.211–0.341) |
| Poem | 0.095 (0.093–0.096) | 0.236 (0.223–0.260) |
| Rocket | 0.150 (0.146–0.187) | 0.399 (0.384–0.703) |
| Loco.rs | 0.166 (0.162–0.169) | 0.414 (0.407–0.436) |
| **Seiva** | 0.157 (0.154–0.161) | 0.405 (0.373–0.440) |
| seiva-quiet | 0.145 (0.138–0.147) | 0.375 (0.328–0.401) |

### Memory

| Server | RSS idle after start, MiB |
|---|---:|
| axum | 3.6 |
| actix-web | 5.3 |
| Poem | 5.7 |
| Rocket | 5.8 |
| Loco.rs | 11.7 |
| **Seiva** | 5.0 |

The peak after all passes (130–260 MiB) is mostly the notes each server
stored, and the faster servers stored more of them, so it does not compare
frameworks; the raw figures are in the run's `results.md`.

### Build

One clean build per framework from an empty target directory, `-j 4` on the
server CPUs, dependencies already fetched.

| Server | units compiled | clean release build | binary | stripped |
|---|---:|---:|---:|---:|
| axum | 65 | 14.7 s | 1.9 MiB | 1.3 MiB |
| Poem | 116 | 26.0 s | 5.4 MiB | 3.8 MiB |
| **Seiva** | 155 | 35.8 s | 5.5 MiB | 3.9 MiB |
| Rocket | 208 | 47.8 s | 5.4 MiB | 3.8 MiB |
| actix-web | 202 | 63.7 s | 7.2 MiB | 5.1 MiB |
| Loco.rs | 274 | 68.5 s | 12.9 MiB | 9.4 MiB |

An earlier run on the same machine gave 15–30% longer clean builds for every
framework, in the same order; read the column as an order, not as seconds. An
incremental debug rebuild after touching the file that holds the handlers took
0.4–0.6 s for all six, which does not separate them.

## Reading the numbers

- **What Seiva costs per request.** With 4 worker CPUs, 192 757 req/s is
  about 21 µs of CPU per request for bare axum (most of it the kernel's
  loopback TCP, shared by everyone) and 119 119 req/s is about 34 µs for
  Seiva. The ~13 µs difference on `GET` (~19 µs on `POST`) is the price of
  what Seiva adds on top of axum: seven security headers and a request id on
  every response, a per-request timeout and body-size limit, the metrics
  middleware, and on `POST` the facade, application and domain layers with
  `Problem` errors. (With no authenticator configured, as here, the
  authentication layer is not installed.) All of it is on by default and is
  the point of the framework, but the figure is large enough to be worth
  profiling; the
  [`hot-path`](https://github.com/ngolacloud/seiva/tree/main/benchmarks/hot-path)
  harness measures it layer by layer. The first change it drove: the
  always-on layers became hand-written tower layers mounted with one
  `Router::layer` call, which took the framework stack from 61 to 16 heap
  allocations per request over bare axum and from 3.2–3.8 µs to 2.0 µs in
  process (`stack` group). The socket figures above predate that change and
  have not been re-run.
- **The scaffold's log line costs 10% of POST throughput.** `seiva-quiet`
  differs from `seiva` only by `RUST_LOG=warn`, which silences the
  `domain event emitted` line logged per created note: 89 782 → 99 897 req/s.
  That line is a scaffold default, not the framework. The scaffold now logs
  it at `debug` (and builds the payload from a typed struct), so a newly
  generated service behaves as `seiva-quiet` does here.
- **Next to Loco.** Seiva serves 28% more on `GET` and 6% more on `POST` (17%
  with the log line silenced), with the same p99 at equal load, in less than
  half the idle memory, with a binary less than half the size and about half
  the build time.
- **Next to the bare routers.** actix-web, Poem and axum are 1.5–2× Seiva's
  throughput and about 0.17 ms faster at p99 under equal load. They also do
  not set security headers, generate a contract or give a module structure;
  adding those yourself is where the gap goes.
- **actix-web's GET p99** (5.7 ms with a 0.08 ms p50) is its thread-per-core
  model under a closed loop: connections are not rebalanced between workers.
  At a fixed rate it has the lowest tail of all.

## Honest caveats

- **Loopback, one host.** The load generator shares the machine (on separate
  cores). A dedicated client over a real NIC would move the absolute figures.
- **Micro-benchmark.** A near-empty handler isolates framework overhead. A
  real service spends its time in the database and downstream calls, where
  13 µs per request is a small slice; the relative gaps shrink accordingly.
- **Defaults, not tuning.** No server tunes the allocator, LTO or kernel.
- **Versions move.** Each app locks its dependencies; the figures belong to
  those versions.

## Reproduce it

```bash
cd benchmarks/rust-frameworks
cargo install oha --version 1.17.0 --locked
./run.sh all                     # build, check, load, compile
REPS=3 ONLY=seiva,axum ./run.sh load
```

Results land in `benchmarks/rust-frameworks/results/<timestamp>/`: the raw
TSVs, every `oha` JSON, the contract check and `results.md`. The
[README](https://github.com/ngolacloud/seiva/tree/main/benchmarks/rust-frameworks)
documents every control, every edit to the generated apps and how to change
the CPU pinning for another machine.

An earlier version of this page compared Seiva with FastAPI and Django. That
harness was retired: for a Rust framework the useful comparison is other Rust
frameworks. It remains in the git history.

---

*Part of the [Seiva documentation](index.md). See also
[Performance](topics/performance.md) and the
[Competitive landscape](competitive-landscape.md).*
