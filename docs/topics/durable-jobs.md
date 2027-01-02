# Durable jobs

A job is work you do not want inside a request: a transcode, a report, a mail. The queue
is a PostgreSQL table, so a job survives a restart and needs no other server.

`seiva::jobs` (feature `jobs`) has the types and the loop; `seiva::persistence::sqlx::jobs` (feature
`sqlx` too) has the PostgreSQL queue.

## Enqueue

```rust
let scope = Scope::tenant("acme").ok_or("no tenant")?;
queue
    .enqueue(
        NewJob::new("video.transcode", "videos/42.mp4", scope)
            .idempotency_key("transcode:42")
            .max_attempts(5),
    )
    .await?;
```

| Option | What it does |
|---|---|
| `idempotency_key` | A second enqueue with the same key adds nothing |
| `run_at` | Do not run it before this moment |
| `max_attempts` | How many times to try before giving up |

Every job has a [scope](data-layer/transactions.md#the-scope), so one tenant's jobs are
never listed or replayed by another.

!!! note "Enqueuing is part of your transaction"
    Inside a [unit of work](data-layer/transactions.md), the job is kept only if the change
    commits, and no worker sees it before. The queue and the unit of work must share one pool:
    with another pool, the job is committed at once. Outside a unit of work it is too.

Enqueue last in the unit of work, and several jobs with keys always in the same order: until it ends, another
enqueue with the same key waits for it. Do it after a `with_current_tx` closure and not inside it, where it is an
error because the closure has the transaction.

### With row-level security

A unit of work with a [confined role](data-layer/transactions.md) needs a grant on the table and a policy. Do not
grant `SELECT` on the whole table: it has the payloads of all tenants. With `app_role` as the role:

```sql
GRANT INSERT, SELECT (id, scope, idempotency_key) ON seiva_jobs TO app_role;
ALTER TABLE seiva_jobs ENABLE ROW LEVEL SECURITY;
CREATE POLICY seiva_jobs_tenant ON seiva_jobs TO app_role
    USING (scope = 'tenant:' || current_setting('app.tenant_id', true))
    WITH CHECK (scope = 'tenant:' || current_setting('app.tenant_id', true));
```

The workers must connect as the owner of the table, which the policy does not confine. So do not use `FORCE ROW
LEVEL SECURITY` here. A `Scope::Global` unit of work with this role cannot enqueue: the policy refuses it.

## Handle

```rust
struct Transcode;

#[async_trait]
impl JobHandler for Transcode {
    async fn handle(&self, job: &LeasedJob) -> Result<(), HandlerError> {
        let key = std::str::from_utf8(job.payload()).map_err(HandlerError::permanent)?;
        transcode(key).await.map_err(HandlerError::retryable)
    }
}
```

`retryable` tries again later, waiting longer each time, from 10 seconds to 5 minutes.
`permanent` gives up at once: use it for input that will never be valid.

**A job can run twice**, when a process dies after the work and before the
acknowledgement. Write handlers that can repeat without harm.

## Run

```rust
let queue = Arc::new(PgJobQueue::new(pool, PgJobsConfig::new()));
queue.migrate().await?; // creates its table

let handlers = Arc::new(JobHandlers::new().with("video.transcode", Arc::new(Transcode)));
let config = WorkerConfig::new("jobs", Duration::from_secs(1)).drain_fast_at(1);
run_worker(config, shutdown_signal(), move || {
    let (queue, handlers) = (queue.clone(), handlers.clone());
    async move {
        let report = job_pass(&*queue, &handlers, &JobPolicy::default()).await?;
        Ok(report.processed())
    }
})
.await;
```

A worker holds a job on a lease, 5 minutes by default, renewed while the handler runs. A
long job keeps it, and the job of a process that died returns to the queue when the lease
ends. Several replicas share one queue safely.

### Share the queue between tenants

By default the oldest job goes first, so a tenant with a thousand jobs waiting makes the others
wait for all of them. `fair_by_scope` gives each scope one place in the batch, then a second:

```rust
let config = PgJobsConfig::new().fair_by_scope();
let queue = Arc::new(PgJobQueue::new(pool, config));
queue.migrate().await?; // adds one index
```

A claim reads each scope that has work. With thousands of scopes waiting at the same time it
takes longer than the default: measured on one machine, 0.14 s with 5000 of them. It shares the
claims and not the workers: long jobs of one tenant can still occupy all of them.

## Jobs that failed for good

After the last attempt a job is kept, not deleted. `DeadLetterQueue` works on them, one
scope at a time:

| Method | What it does |
|---|---|
| `list_dead` | Lists them, without the payload |
| `dead_payload` | Reads one payload |
| `replay` | Puts one back on the queue, with its attempts reset |
| `purge` | Deletes one for good |

`PgJobQueue::counts` tells you how many are waiting and dead; alert on the second.

## What it does not do

- **Recurring jobs.** Use a [worker](background-workers.md) that enqueues on its
  interval, with a key per period.
- **Instant start.** The queue is polled, so a job waits up to the worker's interval.

## Related

- [Background workers](background-workers.md) · [Sending email](sending-email.md)
- [ADR 0034 — durable job queue](../adr/0034-durable-job-queue.md)

---

*Part of the [Seiva documentation](../index.md).*
