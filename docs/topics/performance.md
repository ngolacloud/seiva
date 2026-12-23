# Performance and cloud-native readiness

Seiva's structural advantage is that it is **native and compiled**: no
interpreter, no GC, one binary. This page is where that cashes out.

## No GC, no runtime

A Seiva service is a Rust binary on an async runtime (tokio). There is no
garbage-collector pausing under load and no interpreter overhead per request, so
throughput is high and — more importantly for a critical platform — **tail
latency is predictable** (no GC stop-the-world at p99). This is the "native, not
interpreted" bet: the win is not just average throughput, it is the shape of the
latency distribution.

## One distroless, non-root binary

The generated `Delonixfile` builds a multi-stage, **distroless** image: only the
binary and its runtime libraries, no shell, no package manager, running as uid
65532. Deploy is "copy one binary", not "ship a Python/Node runtime and its
dependency tree". Smaller image, smaller attack surface, faster cold start. See
[tutorial part 9](../getting-started/shop/part-9-monolith-to-microservices.md).

## Readiness and graceful drain

`/health/ready` and `/health/live` expose a `Starting → Ready → Draining`
lifecycle; `SIGTERM` drains in-flight requests before exit. A rolling update neither
drops a request nor serves one before the service is ready.

## Efficient by construction

- Bodies are bounded (1 MiB) and requests are timed out (30 s) by default. Bound one
  expensive route further with `with_route_controls` (ADR 0026).
- With sqlx you write the SQL, so a list is one query and not one per row; page it by
  [keyset](pagination.md).
- Slow work leaves the request: hand it to a [durable job](durable-jobs.md).
- CQRS query-cache middleware caches reads where invalidation is known
  ([caching](caching.md)).

## Benchmarking

The honest way to back the performance claim is a published, reproducible
benchmark against equivalent services on the same workload and hardware
(throughput and p50/p95/p99). The architectural reasons above are *why* the
numbers should favour Seiva, but the numbers themselves should be measured and
published, not asserted.

### Measured

That harness lives in [`benchmarks/rust-frameworks/`](https://github.com/ngolacloud/seiva/tree/main/benchmarks/rust-frameworks)
(`./run.sh all`): a scaffolded Seiva service against bare axum, actix-web, Poem,
Rocket and Loco.rs on one trivial, **no-database** contract, with pinned CPUs, five
rounds and median plus spread. On the reference machine (Intel Core Ultra 9 185H,
loopback, 4 worker threads each) Seiva served about **60% of bare axum's
throughput**, at Rocket's level and above Loco, with a **p99 of about 0.4 ms** at
an equal offered load; that gap is what its always-on layers cost, about 13 µs of
CPU per request. Full tables, build cost, versions and caveats are in
[Benchmarks](../benchmarks.md). The figures are environment-dependent: re-run the
harness to measure your own hardware.

## Related

- [Configuration](configuration.md) · [Observability](observability.md) · [Competitive landscape](../competitive-landscape.md)

---

*Part of the [Seiva documentation](../index.md).*
