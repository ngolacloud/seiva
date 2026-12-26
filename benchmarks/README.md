# Benchmarks

Three harnesses, each answering a different question. Numbers are meaningful
only next to the machine and method that produced them; each harness states
both.

| Harness | Question | Results |
|---|---|---|
| [`rust-frameworks/`](rust-frameworks/README.md) | What does Seiva cost per request and per build, next to bare axum, actix-web, Poem, Rocket and Loco.rs, on the same contract? Over real sockets, pinned CPUs, repeated rounds. | [`docs/benchmarks.md`](../docs/benchmarks.md) |
| [`hot-path/`](hot-path/RESULTS-baseline.md) | What does each Seiva middleware layer cost, in-process (`tower::oneshot`, no socket), against a bare axum route? `criterion`, for tracking optimisations. | [`hot-path/RESULTS-baseline.md`](hot-path/RESULTS-baseline.md) |
| [`production/`](production/run.sh) | What does the secure path cost: authentication on, two replicas over a real PostgreSQL through `seiva::orm`? | written by `production/run.sh` |

The earlier comparison against FastAPI and Django (and its `notesbench`
scaffold, which no longer built) was replaced by `rust-frameworks/`: the
useful comparison for a Rust framework is other Rust frameworks. It remains in
the git history.
