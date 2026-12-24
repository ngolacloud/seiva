# seiva-jobs-sqlx

The Postgres `JobQueue` and `DeadLetterQueue` of [`seiva::jobs`](../seiva/src/jobs/mod.rs) —
[ADR 0034](https://github.com/ngolacloud/seiva/blob/main/docs/adr/0034-durable-job-queue.md).
DORM-free; built on sqlx (the query layer of `seiva-data-sqlx` and
`seiva-rag-pgvector`), so it is kept out of Seiva's default build.

Until this crate existed the only implementation of `JobQueue` was the in-memory
double, so **nothing a product enqueued survived a restart**. The port, the pass
and the worker loop were all built; the word "durable" was not yet true.

```rust
use seiva_jobs::{JobQueue, NewJob};
use seiva_jobs_sqlx::{sqlx::PgPool, PgJobQueue, PgJobsConfig};

let pool = PgPool::connect(&database_url).await?;
let config = PgJobsConfig::new().with_table("hr_jobs")?;   // default: seiva_jobs
let queue = PgJobQueue::new(pool, config);
queue.migrate().await?;                                    // table + indexes — idempotent

queue.enqueue(NewJob::new("invoice.email", payload, scope)).await?;
```

| Guarantee | How |
|---|---|
| Two workers never lease the same job | `claim` is one `UPDATE … WHERE id IN (SELECT … FOR UPDATE SKIP LOCKED)`; `SKIP LOCKED` is the whole reason this is a database and not a mutex — a lock-waiting claim turns N workers into one |
| A crashed worker's job comes back | a lapsed `lease_expires_at` makes an `in_flight` row claimable again, which is why a lease exists rather than a timeout that merely reports |
| A crash mid-handle does not refund the attempt | `attempt = attempt + 1` is in the claim's own `UPDATE`, exactly where the in-memory double spends it; otherwise a job that reliably kills its worker retries forever and never dead-letters |
| A stalled worker cannot record work it lost | `ack`, `retry` and `fail` carry `AND claim_token = $token`, and report `false` rather than erroring — losing a race is the fence working |
| `retry` cannot be followed by the same worker's `ack` | it releases the claim to `ClaimToken::UNCLAIMED` in the same statement |
| A duplicate key is settled by the database | a **partial unique** index on `(scope, idempotency_key)`, and an `INSERT … ON CONFLICT DO NOTHING RETURNING id`: the loser reads the winner's id back, where a read-then-write would let two callers both win |
| One tenant never reads another's dead payload | `scope` is in the `WHERE` of `list_dead`, `dead_payload`, `replay` and `purge`, not compared after the row is already in the process |
| `purge` destroys only dead work | `AND status = 'dead'`, so it is never a `DELETE` by id that takes a job a worker still holds |

## The table

`migrate()` creates one table and three indexes, each earning its place:
`(status, run_at)` is ADR 0034's own index and the one `claim` reads;
`(status, lease_expires_at)` is the orphan-recovery path, without which finding a
crashed worker's rows scans every job the table ever held, `done` ones included;
and the partial unique index on `(scope, idempotency_key)` is what makes a
duplicate `enqueue` a no-op under concurrency.

The id is `BYTEA` — sixteen bytes of OS entropy, `seiva_core::ports::Id` verbatim — and
the claim token is `BIGINT`, reinterpreted from `u64` and back. The cast is
lossless in both directions and wrapping is exactly what `ClaimToken::next` does:
the token is a fence, never an ordering, so the only property that matters is that
a fresh claim differs from the one before it.

## What it is not

No `LISTEN/NOTIFY` wake, so a worker sees a job on its next poll and not before;
no recurring jobs; and no transactional claim-effect-mark — the handler runs
outside the claim's transaction, so delivery is at-least-once and a handler must be
idempotent, which is what `JobQueue`'s own documentation says. ADR 0034's
implementation status records each of those.

## Testing

The live tests run against a real Postgres and skip, loudly, without one:

```console
$ podman run -d --rm --name seiva-jobs-pg \
    -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=seiva_jobs \
    -p 127.0.0.1:55460:5432 postgres:16
$ SEIVA_JOBS_TEST_DSN=postgres://postgres:postgres@127.0.0.1:55460/seiva_jobs \
    cargo test --manifest-path crates/seiva-jobs-sqlx/Cargo.toml
```

Each test owns its own table, so the file runs in parallel against one database.

## Licence

MIT OR Apache-2.0, like the rest of Seiva.
