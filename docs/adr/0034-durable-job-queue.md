# ADR 0034 — `seiva-jobs`: a durable job queue with leases on top of the `seiva-worker` loop

- Status: Accepted (2026-12-19; built in part — see "Implementation status")
- Date: 2026-11-23
- Deciders: NgolaCloud
- Follows: ADR 0011 (durable idempotency), ADR 0012 (cloud-native health and limits), ADR 0021 (in-process event bus and choreography), ADR 0028 (worker concurrency safety)

## Context

Seiva has a worker **loop** but no worker **queue**. `seiva-worker::run_worker`
is exactly the half the architecture assigns to the framework: a generic loop that
repeats a one-pass function with an interval, fast-drain, graceful shutdown and
metrics — "the one-pass functions belong to the data layer … the loop is the
framework's". But the *passes* that exist are all bespoke: the outbox relay's
`forward`, RAG's `run_once`. There is **no general-purpose durable queue** a
product can enqueue arbitrary work onto and trust it to run exactly-enough-once,
survive a crash, retry, and dead-letter.

Every platform needs that. delonix-meet enqueues transcription, ffmpeg
transcoding, export generation and outbound mail — long, failable, retry-worthy
work that must not run on the request path and must survive a restart. Today each
is a hand-rolled table-poll loop. ADR 0028 already decided the **safety** model
for competitive workers (`FOR UPDATE SKIP LOCKED`, a lease, atomic
claim-effect-mark); what is missing is the generic **queue** that packages that
model as a reusable primitive: `enqueue`, `claim`, `ack`/`retry`/`fail`,
dead-letter, scheduling. This is the horizontal mechanism; the jobs themselves are
the product's policy.

The forces:

- **The loop exists; the queue is new.** `run_worker` already carries timing,
  drain and shutdown. `seiva-jobs` provides the *pass* it drives: claim a batch of
  due jobs under a lease, hand each to a handler, record the outcome. It must not
  re-derive the loop.
- **A lease, not a mark.** A claimed job holds a **visibility timeout**: if the
  worker dies mid-handle, the lease expires and the job returns to the queue and is
  re-claimed — at-least-once, never stuck (the recovery property ADR 0028 proved).
- **Safe at N replicas by construction.** Competitive consumers must share the
  queue via `SKIP LOCKED` with no leader and no single-reader bottleneck (ADR
  0028), and each effect must be idempotent through the inbox (ADR 0011), so
  scaling the worker out is the safe default, not a footgun.
- **A port, not a table.** The queue is defined as a `JobQueue` port with a
  DORM/`sqlx` backend as the default and a Redis backend as an option — the data
  layer stays pluggable (same line as ADR 0030). The core stays DORM-free.
- **Scheduling is part of the mechanism.** Delayed jobs (`run_at`) and recurring
  jobs (a cron expression) are generic; the product should not re-implement a
  scheduler to send a reminder in an hour or run a nightly export.
- **Graceful drain.** On shutdown (ADR 0012) a worker must stop claiming, finish or
  release its in-flight leases, and exit — no job is lost and none is left locked
  past the drain.

## Decision

Add a new workspace member **`seiva-jobs`** — the durable queue; the loop stays in
`seiva-worker`, the safety model stays ADR 0028's.

- **`JobQueue`** — the port:
  - `enqueue(job: NewJob) -> JobId` — persist a job with a `kind`, an opaque
    payload, a `Scope` (tenant stamped on the row), an optional `run_at`, a
    `max_attempts`, and an optional idempotency key (a duplicate enqueue under the
    same key is a no-op, ADR 0011).
  - `claim(kinds, limit, lease) -> Vec<LeasedJob>` — atomically select up to
    `limit` **due** jobs (`status = 'pending' AND run_at <= now`) with
    `FOR UPDATE SKIP LOCKED`, stamp `owner` + `lease_expires_at`, mark
    `in_flight`, commit (ADR 0028). A job whose lease expires returns to `pending`.
  - `ack(job)` — mark `done`; `retry(job, backoff)` — re-schedule with
    `next_attempt_at` and an incremented `attempt`; `fail(job)` / dead-letter — on
    exhausting `max_attempts` move to `dead` for inspection/replay.
- **The claim pass drives `run_worker`.** A `job_pass(queue, handlers)` is a
  one-pass function (claim → dispatch each to its `kind` handler inside one
  `UnitOfWork::transaction`, the atomic claim-effect-mark of ADR 0028 → ack/retry)
  returning how many it handled; `seiva-worker` loops it with drain-fast and
  graceful shutdown. No new loop is written.
- **Backends behind the port:**
  - **`DormJobQueue`** (default, feature-gated) — a `jobs` table, `SKIP LOCKED`
    claim, indexed on `(status, run_at)`; the authoritative durable store.
  - **`RedisJobQueue`** (optional) — for lower-latency, lower-durability work.
  - Poll uses the worker's drain-fast + interval; a `LISTEN/NOTIFY` wake is an
    optimisation over busy-polling where the backend supports it.
- **Scheduling.** `run_at` gives delayed jobs; a `schedule(cron, kind, payload)`
  registers a recurring job a scheduler pass materialises into due jobs — generic,
  so the product never writes a cron loop.
- **Idempotent handlers.** A job handler claims its inbox key (ADR 0011) inside the
  same transaction, so an at-least-once redelivery runs the effect once.

`tokio` enters `default-features = false` (`sync`, `time`); the DORM/Redis backends
are optional features, so the default build links no queue backend.

## Alternatives considered

- **Reach for an external broker (RabbitMQ/Kafka/SQS) as the primitive.** Rejected as
  the default: it adds an operational dependency for work that the database the product
  already runs can carry correctly via `SKIP LOCKED` + leases (ADR 0028). A broker can
  still be a `JobQueue` backend for a deployment that wants one — the port makes it a
  choice, not a requirement.
- **A second worker loop inside `seiva-jobs`.** Rejected: `run_worker` already carries
  interval, drain-fast, shutdown and metrics. Duplicating it would fork the loop
  semantics; the queue provides a *pass*, the worker provides the *loop*.
- **Leader election / pin the worker to one replica.** Rejected for the same reason as
  ADR 0028: it caps throughput at one worker and needs a coordinator the framework does
  not ship. Competitive `SKIP LOCKED` consumers scale out with no leader.
- **A fire-and-forget `tokio::spawn` for background work.** Rejected: a spawned task
  dies with the process, loses the job on a crash, and cannot retry or dead-letter. The
  whole point is durability across restarts.

## Consequences

- **Performance.** Batch `claim` with `SKIP LOCKED` and an index on `(status, run_at)`
  partitions work across replicas without contention; the worker's drain-fast path
  empties a backlog without idle waits; `LISTEN/NOTIFY` replaces busy-polling where
  available. The crate links no backend unless a feature is on — zero-cost when unused.
- **Security.** Each job carries its `Scope` (tenant stamped on the row) so a handler
  runs under the right tenant and cannot read across tenants; payloads are the product's
  and should be non-sensitive or encrypted at rest; the queue never logs payload
  contents.
- **Resilience.** A **lease with a visibility timeout** recovers a job whose worker died
  mid-handle (at-least-once, never stuck, ADR 0028); retry with bounded backoff and a
  **dead-letter** after `max_attempts` bound the blast radius of a poison job; idempotent
  handlers through the inbox (ADR 0011) make the at-least-once guarantee safe; graceful
  drain on shutdown (ADR 0012) finishes or releases in-flight leases so nothing is lost
  or left locked.
- delonix-meet enqueues transcription, ffmpeg, export and mail as **jobs** (its policy —
  the `kind` handlers) and deletes its hand-rolled poll loops; the generic queue,
  leasing, retry and scheduling become the framework's.
- It does **not** replace a stream-processing platform for high-throughput event pipelines:
  this is a durable task queue for a product's own asynchronous work, on the database it
  already runs — not a Kafka.

## Implementation status (measured 2026-12-18, replacing the 2026-12-16 entry)

**The port, the lease with its fencing token, the one-pass function and a
Postgres backend are built.** The crate `crates/seiva-jobs` is a workspace member
depending on `seiva-ports`, `async-trait` and `tracing` (and, since 2026-12-22, on
tokio's clock) and nothing else, with
forty-six tests; `crates/seiva-jobs-sqlx` implements both of its ports over one
Postgres table, with twenty-five tests that only run against a real server. The
2026-12-16 entry said no backend was built, and it was right at the time.

Measured again before writing, both ways: `JobQueue`, `JobStore`, `JobHandler`,
`JobRecord`, `dequeue` and `visibility_timeout` returned **zero**. The hits for
`lease`, `enqueue` and `max_attempts` are all ADR 0033's delivery ledger, the
outbox relay and `seiva-resilience` — none of them a general-purpose queue. The
reading of `apps/seiva-jobs` in the 2026-12-15 entry stands. That app has since
been renamed to `apps/webhook-delivery-service`, which its contents always
described — the duplicate package name had broken `cargo-semver-checks` for every
pull request, since it scans the whole root and ignores the workspace `exclude`.

### Built

- **Added 2026-12-22: a lease is renewed while its handler runs.** Until now one number
  answered two questions: how long a job may take, and how long a *dead* worker keeps
  it. A video that takes an hour to transcode needed a lease of over an hour, and a
  worker restarted in the middle left it untouched for all of that. `JobQueue::renew`
  extends a live claim, and `job_pass` calls it every third of the lease for the job
  being worked on and for those of the batch behind it.
  - **A refused renewal stops the handler.** The job belongs to another worker, so
    finishing it would only do the work twice. The handler is dropped where it awaits
    and the job is counted in `lost`. A renewal that *fails* is logged and the work goes
    on, since two more fit in the lease.
  - **`renew` has no default**, so a backend that has not written it does not compile. A
    default that answered "renewed" would leave it with the old defect and no sign of it.
  - A handler that blocks its thread blocks the renewal too.
- **Corrected 2026-12-21: spending the attempt at claim time does not end a crash
  loop on its own, and the loop did not end.** The 2026-12-19 entry below says the
  claim-time placement "is the only placement that ends a crash loop". The first
  half is right — a worker that dies never calls `retry`, so no other placement
  can work. The second half does not follow, and **measuring it showed it false**:
  the counter went up on every reclaim and *nothing ever read it*. Against a real
  Postgres, a job enqueued with `max_attempts = 3` whose worker never reports back
  was claimed again at attempt **4, 5 and 6** — `in_flight` throughout, never
  `dead`. `max_attempts` was enforced only in `job_pass`, on the path where the
  worker survives to report, which is the one path that does not need protecting.
  Worse than losing the job: the orphan branch orders oldest-first, so the poison
  job took a slot of **every** batch, for ever.
  - **Two tests said so and neither looked.** The in-memory
    `the_attempt_is_spent_at_claim_time_so_a_crash_loop_ends` is named after the
    invariant, claimed a fourth time past the budget, and asserted only
    `is_final_attempt()` — which was already true at attempt 3. Its Postgres twin
    `the_attempt_is_spent_at_claim_time_and_a_crash_does_not_refund_it` carries the
    comment "otherwise a job that reliably kills its worker retries forever and
    never dead-letters" and stops at attempt 2 of 3. Both stated the conclusion
    in prose and stopped one assertion short of reaching it.
  - **The fix is a sweep inside `claim`, in both backends.** A row whose lease has
    lapsed *and* whose `attempt >= max_attempts` becomes `dead` before the claim
    runs, with `LEASE_LAPSED_WITH_NO_ATTEMPTS_LEFT` as its recorded error. The
    boundary is the same one `LeasedJob::is_final_attempt` gives the live worker,
    so a worker that dies and a worker that reports a permanent failure end the job
    in the same place. It lives inside `claim` rather than in a background sweeper
    so that a product which never runs one still cannot accumulate a job that
    retries for ever, and the error text is a **shared constant** because an
    operator reading two backends must not see one incident worded two ways.
  - **The other side of the sweep is the one that matters more.** A sweep that
    forgot the lease check would kill the job a worker is holding *right now* — the
    handler finishes, acks, and the ack is refused because somebody declared the
    job dead underneath it, which is worse than the defect it fixes because the
    work was actually done. Both backends have a test that holds a live lease with
    its budget already spent, lets another worker's claim run the sweep, and
    requires the ack to succeed. Eight probes kill eight assertions, among them:
    dropping the lease check, moving the boundary to `>`, and letting each backend
    word the error itself.
- **Corrected 2026-12-19: the port's `retry` now documents what it does.** The
  sentence promised the job comes back "with its attempt incremented". Nothing
  does that — not the in-memory double, not Postgres, whose implementation
  already carried the comment explaining why — and nothing should: the attempt is
  spent at *claim* time, which is the only placement that *can* end a crash loop,
  because a worker that dies mid-handle never calls `retry` at all. (It does not
  end one by itself — see the 2026-12-21 correction above.) The sentence
  was the thing that was wrong, and it was the dangerous kind of wrong: a product
  writing its own backend to the letter of it would charge every failure twice and
  dead-letter a job at half the budget its caller asked for. The doc comment now
  says so and says why.
  - **With a test of its own.** `the_attempt_is_spent_at_claim_time_so_a_crash_loop_ends`
    held the claim half only, so the retry half was pinned by arithmetic rather
    than by an assertion anybody would read. `a_retry_reschedules_and_does_not_spend_a_second_attempt`
    claims, retries, claims again, and measures attempt **2** — not 3.
- **A Postgres backend, so "durable" is now true** (2026-12-18).
  `crates/seiva-jobs-sqlx` implements `JobQueue` **and** `DeadLetterQueue` over
  one table: `claim` is a single `UPDATE … WHERE id IN (SELECT … FOR UPDATE SKIP
  LOCKED)` that stamps the lease and spends the attempt in the same statement;
  `ack`, `retry` and `fail` each carry `AND claim_token = $token` and report the
  affected-row count, which is the "one conditional statement" the port's own
  documentation demands; `retry` releases the claim to `ClaimToken::UNCLAIMED`, so
  the worker that handed the job back cannot also ack it; the idempotency key is a
  **partial unique index** on `(scope, idempotency_key)` settled by
  `INSERT … ON CONFLICT DO NOTHING RETURNING id`, not a read-then-write two callers
  can both win. The ports' tenant `scope` is in the `WHERE` of every dead-letter
  read, not compared after the row is already in the process. The test that
  matters most drops the pool that wrote a job, reconnects and claims it back —
  the one assertion the in-memory double cannot be made to satisfy.
- **The deviation from the Decision, stated rather than slid in.** The Decision
  above names **`DormJobQueue`**. This backend is sqlx, for three reasons: DORM's
  tree carries the advisory debt tracked in `deny.excluded.toml`; ADR 0030 made
  the data layer pluggable precisely so a framework port is not bound to one ORM;
  and `seiva-rag-pgvector` is the repo's most recent live-adapter precedent —
  sqlx, DORM-free, excluded from the workspace, its own CI job. The Decision's
  substance is kept exactly: a jobs table, a `SKIP LOCKED` claim, indexed on
  `(status, run_at)`. A `DormJobQueue` over the same table remains possible and
  nothing here forecloses it.
- **`JobQueue`** — `enqueue`, `claim`, `ack`, `retry`, `fail`, object-safe, with
  the statuses `pending` / `in_flight` / `done` / `dead`.
- **A lease that is fenced, not merely timed.** Every `claim` stamps a fresh
  `ClaimToken` and every write is conditional on it. A *lapsed lease on its own*
  does **not** refuse a write: between "my lease expired" and "someone else
  claimed it" the job is still its owner's, and refusing there would discard a
  completed effect and run it again. Four tests hold that line, and removing the
  token comparison fails three of them.
- **An attempt is spent at claim time.** A job that reliably kills its worker
  would otherwise be retried forever and never dead-lettered; the test that
  proves it crashes a worker three times with no `ack` and no `retry`.
- **Retryable versus permanent failure.** A payload that will not parse
  dead-letters at once instead of spending five attempts and five backoff delays
  before an operator sees it.
- **Bounded exponential backoff with a ceiling**, so a late retry is not a delay
  longer than the deployment's lifetime.
- **Idempotent enqueue, scoped by tenant** — the same key in two tenants is two
  jobs, so two tenants numbering their own orders do not cancel each other's work.
- **Delayed jobs** via `run_at`: `pending` and *not due* is a distinct state, and
  a claim returns only due work.
- **An unregistered kind is left in the queue**, not claimed and dead-lettered: in
  a fleet where one deployment runs `transcode` and another runs `mail`, "I have
  no handler" is a fact about that worker, not about the job.
- **The payload never reaches a log.** `NewJob` and `LeasedJob` render their
  payload as `<N bytes>` and report an idempotency key as present rather than
  quoting it; two tests assert on the rendering.
- **`job_pass` drives the real loop.** `tests/drives_the_shared_loop.rs` hands it
  to `seiva_worker::run_worker` and drains a five-job queue two at a time, which
  is the ADR's "it must not re-derive the loop" demonstrated rather than claimed.
- **A dead letter a person can read, and replay.** `DeadLetterQueue` —
  `list_dead`, `dead_payload`, `replay`, `purge` — is a **separate** port from
  `JobQueue` on purpose: a worker needs `claim`/`ack`/`retry`/`fail` and none of
  these, an admin surface needs these and none of those, and adding four methods
  to `JobQueue` would break every implementation that already exists. Three
  properties carry it, and a probe kills each one:
  - **The listing carries the payload's size, never its bytes.** A mail job's
    payload is a one-time code. `DeadJob` reports `payload_len`; reading the
    bytes is a second call, `dead_payload`, which a product authorises and audits
    on its own terms. The test that proves it does **not** search the rendering
    for the secret — a `Vec<u8>` renders in `Debug` as decimal numbers, so that
    assertion would pass while every byte was carried. It compares the rendered
    length of two listings whose payloads differ in size, which no carried
    payload survives.
  - **Every operation is scoped, and `Scope::Global` is not a master key.** An id
    belonging to another tenant answers exactly what an id belonging to nobody
    answers, for all four methods, so the port is no oracle for which ids exist.
  - **A replay puts the same job back, not a second one.** It resets the attempt
    budget and the claim, drives a real `job_pass` to completion under the
    original id, and returns `false` the second time so two clicks are not two
    runs. It keeps `last_error`: erasing why a job died, at the moment an
    operator presses the button, erases the only record of what they were
    looking at.
  The `last_error` is kept **verbatim** rather than redacted. It is the evidence,
  and a handler that formats its own payload into an error message is a defect in
  that handler, not a reason to blind the operator.
- **A `lost` counter** for a write refused as stale — the signal that a lease is
  shorter than its handler, which an idempotent handler hides from every other
  signal.

**Added on 2026-12-29, after two issues of a product that is moving to Seiva:**

- **`enqueue` joins the unit of work** of the queue's own pool (#316). A job used to be committed
  apart from the change that needs it, so a crash between the two lost it. There is no second
  method that takes a connection: `application` enqueues through the port and names no database.
- **`PgJobsConfig::fair_by_scope`** shares each claim between scopes (#317). It is off by default,
  because the cost of a claim then grows with the number of scopes that have work. It is one
  statement: `FOR UPDATE` cannot be used with a window function, but it can lock rows that a
  subquery with one has chosen.

### Not built

- **No Redis backend, and no DORM one.** `RedisJobQueue` does not exist: the
  Decision offers it for "lower-latency, lower-durability work", and nothing has
  yet asked for a queue that may lose jobs. `DormJobQueue` does not exist either —
  see the deviation above. What a product gets today is Postgres or the in-memory
  double.
- **One index in `seiva-jobs-sqlx` no test can hold.** `migrate` creates
  `(status, lease_expires_at)` for the orphan-recovery scan. Measured: deleting
  that statement leaves all twenty-five tests green, because an index is a query
  plan and not an answer. It stays on the same evidence as any index — a table
  that keeps its `done` rows makes orphan recovery a full scan — and it is written
  here so nobody later reads its presence as something the suite proves.
- **No purge of finished work.** Nothing deletes a `done` row, so the table grows
  without bound and the operator who added a job queue has silently acquired a
  retention policy to write. `DeadLetterQueue::purge` takes one dead job at a
  time, by id, and is not that. The shape of the answer — a `prune(before, status)`
  on the port, or a documented `DELETE` the deployment schedules — is the owner's
  call, and either way it is a slice of its own.
- **No recurring jobs.** `schedule(cron, kind, payload)` and the scheduler pass
  that materialises due jobs from it do not exist; `run_at` gives a one-shot
  delay and nothing more.
- **No `LISTEN/NOTIFY` wake.** The pass is driven by the worker's interval and
  drain-fast path; the notify optimisation needs a backend first.
- **No transactional claim-effect-mark.** ADR 0034 places the handler inside one
  `UnitOfWork::transaction`; `job_pass` calls the handler and then the queue as
  two steps, which is at-least-once and correct only for an idempotent handler —
  as the trait's documentation says in as many words. Closing it needs the
  backend and a `UnitOfWork`, which ADR 0002 records as still absent.
- **Nothing authorises the admin surface, and this crate must not.** `seiva-jobs`
  has no notion of a user; `dead_payload` hands the bytes to whoever calls it.
  Scope keeps one tenant out of another's queue, which is a different question
  from "may *this operator* read this tenant's payloads". A product wiring an
  HTTP route to `dead_payload` without an authorisation check publishes its own
  one-time codes, and no test here can tell it so.
- **A backend may implement `JobQueue` and not this.** Nothing requires the two
  together: `DeadLetterQueue` is not a supertrait of `JobQueue`, deliberately, so
  that a backend is a complete queue without it. Whether a *Seiva-blessed*
  backend may ship without a readable dead letter is the owner's call: making it
  a supertrait closes the hole and breaks every future backend that wanted to
  ship the queue first.
- **No metrics beyond the pass report.** `PassReport` counts; nothing exports. Since
  2026-12-23 `job_pass` does log every failure: a warning for a retry and an error when it
  gives up, with the kind, the attempt and the reason, never the payload.

The status is **Accepted (2026-12-18; built in part — see "Implementation
status")**.
