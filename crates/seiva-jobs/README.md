# seiva-jobs

The ADR 0034 durable job queue: the **port** and the **one-pass function**. No
loop, no backend.

Seiva had a worker *loop* and no worker *queue*. `seiva::worker::run_worker`
already carries interval, drain-fast, graceful shutdown and metrics, so this
crate supplies only the *pass* that loop drives — and
`tests/drives_the_shared_loop.rs` hands `job_pass` to the real `run_worker` to
prove it, rather than asserting it in a comment.

## The two rules

**A lease is fenced, not just timed.** A claimed job holds a visibility timeout,
so a worker that dies mid-handle has its job returned to the queue. That alone is
not safe: two workers can believe they hold the same job — one stalled past its
lease, the other having claimed it since — and a late `ack` from the first would
mark done work the second is still running. So every claim stamps a fresh
`ClaimToken` and every write is conditional on it, returning `false` when the
claim has gone stale. A *lapsed lease on its own* does not refuse the write: a
worker whose lease expired but whose job nobody retook still owns it, and
refusing there would throw away a completed effect.

**An attempt is spent when the job is handed out, not when it is acked.** A job
that reliably kills its worker would otherwise be retried forever and never
dead-lettered.

## What is not here

No database, no Redis, no scheduler and no endpoints. The only `JobQueue`
implementation in the tree is the in-memory double behind the `testing` feature,
which is off by default — nothing a product enqueues survives a restart until a
durable backend lands, and the type names do not pretend otherwise. ADR 0034's
"Implementation status" lists the rest.

## It used to share a name with the delivery service

The ADR 0033 webhook delivery composition root was also called `seiva-jobs` until
2026-12-16, and its own comments called it "the ADR 0034 job" — meaning the job
*concept*. It is now `apps/webhook-delivery-service`, which is what its contents
always described.

Being `publish = false` and excluded from the workspace was **not** enough to make
the shared name harmless: `cargo-semver-checks` scans the whole repository root
and does not honour the workspace `exclude`, so two manifests declaring one
package name aborted it with `package seiva-jobs is ambiguous` — on every pull
request, and on a crate the pull request had not touched.
