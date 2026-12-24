//! The ADR 0034 durable job queue: the **port** and the **one-pass function**.
//!
//! Seiva already had a worker *loop* and no worker *queue*. `seiva::worker` owns
//! the loop — interval, drain-fast, graceful shutdown, metrics — and ADR 0034
//! rejects writing a second one. This crate supplies the *pass* that loop drives:
//! claim a batch of due jobs under a lease, hand each to the handler registered
//! for its `kind`, record the outcome.
//!
//! # The lease is fenced, not just timed
//!
//! A claimed job holds a **visibility timeout**: if the worker dies mid-handle the
//! lease lapses and the job returns to the queue. That is the recovery property,
//! and on its own it is not enough. Two workers can believe they hold the same
//! job — the first one stalled past its lease, the second claimed the row after it
//! lapsed — and if `ack` only checked "is this job mine by id?", the stalled
//! worker's late `ack` would mark done a job the second worker is still running,
//! or its late `retry` would reset an attempt that already succeeded.
//!
//! So every claim stamps a fresh [`ClaimToken`] and every write is **conditional
//! on that token**: [`ack`](JobQueue::ack), [`retry`](JobQueue::retry) and
//! [`fail`](JobQueue::fail) return `false` when the job has moved on, and the
//! stalled worker learns it lost the race instead of corrupting the row. This is
//! the same fencing ADR 0033's delivery ledger arrived at, generalised.
//!
//! # What this crate does not contain
//!
//! No loop, no database, no Redis, no scheduler — in *this* crate. [`job_pass`]
//! is shaped to be handed straight to `seiva::worker::run_worker`.
//!
//! The in-memory doubles behind the `testing` feature are **not** the only
//! implementations of [`JobQueue`] in the tree: `seiva-jobs-sqlx` carries
//! `PgJobQueue`, a durable backend over Postgres with leases, fencing and a
//! dead-letter queue, so what a product enqueues through it **does** survive a
//! restart. It is an excluded crate with its own lockfile, and its live proofs
//! run against a real Postgres in the `jobs-sqlx` CI job.

#![forbid(unsafe_code)]
#![warn(missing_docs, clippy::pedantic)]

use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use seiva_core::ports::{BoxError, Id, PortResult, Scope};

mod dead_letter;
mod pass;
#[cfg(feature = "testing")]
pub mod testing;

pub use dead_letter::{dead_page_size, DeadJob, DeadLetterQueue, DEFAULT_DEAD_PAGE, MAX_DEAD_PAGE};
pub use pass::{job_pass, HandlerError, JobHandler, JobHandlers, JobPolicy, PassReport};

/// Where a job is in its lifecycle.
///
/// `#[non_exhaustive]`: a backend that grows a state (a paused queue, say) must
/// not be a breaking change for a product matching on this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum JobStatus {
    /// Waiting to be claimed. A job whose `run_at` is in the future is `Pending`
    /// but **not due**, which is why "pending" alone never means "claimable".
    Pending,
    /// Leased to a worker; an attempt is in progress. A job stuck here past its
    /// lease is recovered by a later [`claim`](JobQueue::claim) — that recovery is
    /// the whole point of a lease.
    InFlight,
    /// Handled successfully. Terminal.
    Done,
    /// Out of attempts. Terminal, and kept for inspection and replay rather than
    /// deleted: a dead job is evidence, and a queue that silently drops poison
    /// work teaches an operator nothing.
    Dead,
}

impl JobStatus {
    /// The wire/column spelling, stable across backends.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            JobStatus::Pending => "pending",
            JobStatus::InFlight => "in_flight",
            JobStatus::Done => "done",
            JobStatus::Dead => "dead",
        }
    }

    /// Whether no further transition is possible.
    #[must_use]
    pub fn is_terminal(self) -> bool {
        matches!(self, JobStatus::Done | JobStatus::Dead)
    }
}

impl fmt::Display for JobStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The fence that makes a lease safe.
///
/// Every [`claim`](JobQueue::claim) that leases a job stamps a **fresh** token,
/// and a job accepts a write only from the claim holding its current one. A
/// worker whose lease lapsed — and whose job another worker has since claimed —
/// holds a stale token, so its late `ack`/`retry`/`fail` is refused rather than
/// applied to work it no longer owns.
///
/// A lapsed lease alone does **not** fence the write: between "my lease expired"
/// and "someone else claimed it" the job is still mine, and refusing that write
/// would lose a completed effect. The token is what distinguishes the two.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClaimToken(u64);

impl ClaimToken {
    /// The token of a job no claim has leased yet. No leased job matches it.
    pub const UNCLAIMED: Self = Self(0);

    /// Wraps a backend's stored token.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// The stored value, for a backend persisting it in a column.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The next token in sequence, for a backend minting one per claim.
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

impl fmt::Display for ClaimToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A job to enqueue.
///
/// The payload is opaque bytes. This crate never parses it, never logs it and
/// never puts it in a `Debug` rendering — see [`LeasedJob::payload`] and the `Debug`
/// implementations below. The queue is a mechanism; the payload is the product's
/// policy, and may well be personal data.
#[derive(Clone)]
pub struct NewJob {
    kind: String,
    payload: Vec<u8>,
    scope: Scope,
    run_at: Option<SystemTime>,
    max_attempts: u32,
    idempotency_key: Option<String>,
}

impl NewJob {
    /// A job of `kind`, due immediately, with the default attempt budget.
    ///
    /// `kind` is trimmed; an empty or whitespace-only kind is refused at
    /// [`enqueue`](JobQueue::enqueue) rather than here, so a caller building a
    /// job from configuration gets one error path and not two.
    #[must_use]
    pub fn new(kind: impl Into<String>, payload: impl Into<Vec<u8>>, scope: Scope) -> Self {
        Self {
            kind: kind.into(),
            payload: payload.into(),
            scope,
            run_at: None,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            idempotency_key: None,
        }
    }

    /// Delays the job until `at`. Before that instant it is `Pending` and **not
    /// due**, so no claim returns it.
    #[must_use]
    pub fn run_at(mut self, at: SystemTime) -> Self {
        self.run_at = Some(at);
        self
    }

    /// Sets the attempt budget. Zero is raised to one: a job nobody may ever try
    /// is a job that would be born dead, which is a caller's bug, not a queue
    /// state worth representing.
    #[must_use]
    pub fn max_attempts(mut self, attempts: u32) -> Self {
        self.max_attempts = attempts.max(1);
        self
    }

    /// Sets the idempotency key. A second `enqueue` under the same key, within the
    /// same scope, is a no-op that returns the first job's id (ADR 0011).
    #[must_use]
    pub fn idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }

    /// The job's kind, as given.
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The opaque payload.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// The tenant (or the audited global scope) this job runs under.
    #[must_use]
    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// When the job becomes due, if it was delayed.
    #[must_use]
    pub fn due_at(&self) -> Option<SystemTime> {
        self.run_at
    }

    /// The attempt budget.
    #[must_use]
    pub fn attempt_budget(&self) -> u32 {
        self.max_attempts
    }

    /// The idempotency key, if any.
    #[must_use]
    pub fn key(&self) -> Option<&str> {
        self.idempotency_key.as_deref()
    }
}

/// Deliberately payload-free: a `NewJob` is often built in a logging path.
impl fmt::Debug for NewJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewJob")
            .field("kind", &self.kind)
            .field("payload", &Redacted(self.payload.len()))
            .field("scope", &self.scope)
            .field("run_at", &self.run_at)
            .field("max_attempts", &self.max_attempts)
            .field("idempotency_key", &self.idempotency_key.is_some())
            .finish()
    }
}

/// The default attempt budget: the first try plus four retries.
pub const DEFAULT_MAX_ATTEMPTS: u32 = 5;

/// What a backend records when it dead-letters a job whose worker never came
/// back and whose attempt budget is spent.
///
/// It is a constant rather than a string each backend writes, because a job's
/// last error is what an operator reads at three in the morning, and two
/// backends that word the same event differently make one incident look like
/// two. Every implementation of [`JobQueue`] writes exactly this.
///
/// # Why there is an error to record at all
///
/// Spending the attempt at claim time is necessary and **not sufficient**. The
/// counter went up on every reclaim and nothing ever read it, so a job that
/// reliably kills its worker — an OOM, an abort, a pod evicted mid-handle — was
/// handed back for ever: measured against a real Postgres at `max_attempts = 3`,
/// claimed again at attempt 4, 5 and 6, `in_flight` throughout and never `dead`.
/// `max_attempts` was enforced only on the path where the worker survived to
/// report, which is the one path that does not need protecting.
pub const LEASE_LAPSED_WITH_NO_ATTEMPTS_LEFT: &str =
    "the worker holding the lease never reported back and the attempt budget is spent";

/// A job leased to this worker.
///
/// Holding one is the worker's licence to run the work *and* its proof of
/// ownership: the [`claim`](LeasedJob::claim) token is what a conditional
/// `ack`/`retry`/`fail` is checked against.
#[derive(Clone)]
pub struct LeasedJob {
    id: Id,
    kind: String,
    payload: Vec<u8>,
    scope: Scope,
    attempt: u32,
    max_attempts: u32,
    claim: ClaimToken,
    lease_expires_at: SystemTime,
}

impl LeasedJob {
    /// Assembles a leased job. A backend calls this after a successful claim; a
    /// product never does.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: Id,
        kind: impl Into<String>,
        payload: impl Into<Vec<u8>>,
        scope: Scope,
        attempt: u32,
        max_attempts: u32,
        claim: ClaimToken,
        lease_expires_at: SystemTime,
    ) -> Self {
        Self {
            id,
            kind: kind.into(),
            payload: payload.into(),
            scope,
            attempt,
            max_attempts,
            claim,
            lease_expires_at,
        }
    }

    /// The job's identifier.
    #[must_use]
    pub fn id(&self) -> Id {
        self.id
    }

    /// The job's kind — which handler runs it.
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The opaque payload the handler interprets.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// The tenant this job runs under. A handler opens its session for exactly
    /// this scope, so it cannot read across tenants.
    #[must_use]
    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// Which attempt this is, counting from one.
    #[must_use]
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// The attempt budget.
    #[must_use]
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }

    /// Whether this attempt is the last one the budget allows — i.e. a failure now
    /// dead-letters rather than retries.
    #[must_use]
    pub fn is_final_attempt(&self) -> bool {
        self.attempt >= self.max_attempts
    }

    /// The fencing token this claim holds.
    #[must_use]
    pub fn claim(&self) -> ClaimToken {
        self.claim
    }

    /// When this lease lapses. A handler still running past it has lost the right
    /// to assume exclusivity — though not yet the right to write (see
    /// [`ClaimToken`]).
    #[must_use]
    pub fn lease_expires_at(&self) -> SystemTime {
        self.lease_expires_at
    }
}

/// Deliberately payload-free: a leased job is logged on every pass.
impl fmt::Debug for LeasedJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LeasedJob")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("payload", &Redacted(self.payload.len()))
            .field("scope", &self.scope)
            .field("attempt", &self.attempt)
            .field("max_attempts", &self.max_attempts)
            .field("claim", &self.claim)
            .field("lease_expires_at", &self.lease_expires_at)
            .finish()
    }
}

/// Renders a payload's size and nothing of its content.
struct Redacted(usize);

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{} bytes>", self.0)
    }
}

/// What an [`enqueue`](JobQueue::enqueue) did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enqueued {
    /// A new job was persisted.
    Accepted(Id),
    /// An earlier job already held this idempotency key in this scope, so nothing
    /// was written. The id is that first job's, so a caller can still track it.
    Duplicate(Id),
}

impl Enqueued {
    /// The job's id, however it got there.
    #[must_use]
    pub fn id(self) -> Id {
        match self {
            Enqueued::Accepted(id) | Enqueued::Duplicate(id) => id,
        }
    }

    /// Whether this call wrote a job.
    #[must_use]
    pub fn is_new(self) -> bool {
        matches!(self, Enqueued::Accepted(_))
    }
}

/// Why a queue call failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum JobError {
    /// The kind was empty or whitespace-only. A job nothing can be dispatched by
    /// is refused at the door rather than parked in the queue forever.
    MissingKind,
    /// The claim batch size was zero. A pass that claims nothing would report
    /// "idle" to the loop and spin the interval, so this is a caller's bug.
    EmptyBatch,
    /// The lease was zero. A job leased for no time is claimable by another worker
    /// the instant it is handed out, which is the opposite of a lease.
    ZeroLease,
    /// The backend failed.
    Backend(BoxError),
}

impl fmt::Display for JobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JobError::MissingKind => f.write_str("a job must carry a non-empty kind"),
            JobError::EmptyBatch => f.write_str("a claim batch must ask for at least one job"),
            JobError::ZeroLease => f.write_str("a lease must be longer than zero"),
            JobError::Backend(error) => write!(f, "the job backend failed: {error}"),
        }
    }
}

impl std::error::Error for JobError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            JobError::Backend(error) => Some(&**error),
            _ => None,
        }
    }
}

impl From<BoxError> for JobError {
    fn from(error: BoxError) -> Self {
        JobError::Backend(error)
    }
}

/// The result of a queue call.
pub type JobResult<T> = Result<T, JobError>;

/// The durable queue.
///
/// Implemented by a backend (a DORM/`sqlx` table, Redis, a broker); consumed by
/// [`job_pass`] and by a product's enqueue sites. Object-safe on purpose: a
/// product holds `Arc<dyn JobQueue>` and swaps the backend by configuration.
///
/// Every write is **conditional on the caller's [`ClaimToken`]** and reports
/// whether it applied. An implementation must express that as one conditional
/// statement whose affected-row count it checks — not a read followed by a write,
/// which two competing workers interleave.
#[async_trait]
pub trait JobQueue: Send + Sync {
    /// Persists a job. Under an idempotency key already present in this scope,
    /// writes nothing and reports [`Duplicate`](Enqueued::Duplicate).
    async fn enqueue(&self, new: NewJob) -> JobResult<Enqueued>;

    /// Atomically leases up to `limit` jobs that are **due** and whose `kind` is
    /// in `kinds`, stamping each with a fresh [`ClaimToken`] and a lease of
    /// `lease`.
    ///
    /// "Due" is `Pending` with `run_at <= now`, **plus** any `InFlight` job whose
    /// lease has lapsed — a crashed worker's orphan, which is how a lease recovers
    /// work rather than merely timing it. A concurrent `claim` from another worker
    /// must not return the same job: `FOR UPDATE SKIP LOCKED` in a SQL backend.
    ///
    /// An empty `kinds` claims nothing and is not an error: a worker configured
    /// with no handlers has nothing to do, and should idle rather than claim work
    /// it cannot run.
    async fn claim(
        &self,
        kinds: &[&str],
        limit: usize,
        lease: Duration,
    ) -> JobResult<Vec<LeasedJob>>;

    /// Extends the lease of a job still being worked on to `lease` from now. Returns
    /// `false` if the job no longer holds this claim's token, or is no longer in
    /// flight: the caller must stop, because the job is, or may soon be, someone else's.
    ///
    /// [`job_pass`] calls this while a handler runs, so a lease bounds how long a *dead*
    /// worker keeps a job, not how long a live one may take.
    async fn renew(&self, job: &LeasedJob, lease: Duration) -> JobResult<bool>;

    /// Marks `job` [`Done`](JobStatus::Done). Returns `false` if the job no longer
    /// holds this claim's token — the caller lost the race and must not treat the
    /// work as recorded.
    async fn ack(&self, job: &LeasedJob) -> JobResult<bool>;

    /// Returns `job` to [`Pending`](JobStatus::Pending), due `delay` from now.
    /// Returns `false` on a stale claim.
    ///
    /// **The attempt is not incremented here**: [`claim`](JobQueue::claim) already
    /// spent it when it handed the job out. Corrected 2026-12-19 — this sentence
    /// used to promise an increment that no implementation performs, neither the
    /// in-memory double nor Postgres, and a product writing its own backend to the
    /// letter of it would have double-counted every retry and dead-lettered a job
    /// at half its budget.
    ///
    /// Spending at claim time is the deliberate choice, and it is what makes the
    /// budget mean anything: a worker that dies mid-handle never calls `retry` at
    /// all, so a job that reliably kills its worker would otherwise come back for
    /// ever and never reach [`Dead`](JobStatus::Dead).
    async fn retry(&self, job: &LeasedJob, delay: Duration) -> JobResult<bool>;

    /// Moves `job` to [`Dead`](JobStatus::Dead), keeping `error` for inspection.
    /// Returns `false` on a stale claim.
    async fn fail(&self, job: &LeasedJob, error: &str) -> JobResult<bool>;
}

/// Bounded exponential backoff with a ceiling.
///
/// The ceiling is the point: unbounded doubling turns a poison job's fifth retry
/// into a delay longer than the deployment's lifetime, so the job looks lost
/// rather than failing and dead-lettering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backoff {
    base: Duration,
    ceiling: Duration,
}

impl Backoff {
    /// A backoff doubling from `base` up to `ceiling`.
    ///
    /// A `ceiling` below `base` is raised to `base`: the alternative is a
    /// configuration that silently makes every delay the ceiling.
    #[must_use]
    pub fn new(base: Duration, ceiling: Duration) -> Self {
        Self {
            base,
            ceiling: ceiling.max(base),
        }
    }

    /// The delay before attempt `attempt + 1`, counting attempts from one.
    ///
    /// Attempt 1 waits `base`, attempt 2 waits `2 × base`, and so on to the
    /// ceiling. Attempt 0 is treated as 1 rather than producing a zero delay.
    #[must_use]
    pub fn delay_after(self, attempt: u32) -> Duration {
        let steps = attempt.saturating_sub(1).min(32);
        let factor = 1_u64 << steps;
        self.base
            .checked_mul(u32::try_from(factor).unwrap_or(u32::MAX))
            .unwrap_or(self.ceiling)
            .min(self.ceiling)
    }

    /// The first delay.
    #[must_use]
    pub fn base(self) -> Duration {
        self.base
    }

    /// The longest delay this backoff will ever produce.
    #[must_use]
    pub fn ceiling(self) -> Duration {
        self.ceiling
    }
}

impl Default for Backoff {
    /// Ten seconds doubling to five minutes: short enough that a transient blip
    /// clears within one interval, long enough that five attempts do not hammer a
    /// struggling dependency.
    fn default() -> Self {
        Self::new(Duration::from_secs(10), Duration::from_secs(300))
    }
}

/// A queue behind an `Arc` is a queue.
///
/// Every composition root holds `Arc<dyn JobQueue>`, and without this each one
/// has to deref at the call site. `seiva-mail` already does the same for its
/// `Mailer`, so the two ports behave alike.
#[async_trait]
impl<T: JobQueue + ?Sized> JobQueue for std::sync::Arc<T> {
    async fn enqueue(&self, new: NewJob) -> JobResult<Enqueued> {
        (**self).enqueue(new).await
    }

    async fn claim(
        &self,
        kinds: &[&str],
        limit: usize,
        lease: std::time::Duration,
    ) -> JobResult<Vec<LeasedJob>> {
        (**self).claim(kinds, limit, lease).await
    }

    async fn renew(&self, job: &LeasedJob, lease: Duration) -> JobResult<bool> {
        (**self).renew(job, lease).await
    }

    async fn ack(&self, job: &LeasedJob) -> JobResult<bool> {
        (**self).ack(job).await
    }

    async fn retry(&self, job: &LeasedJob, delay: std::time::Duration) -> JobResult<bool> {
        (**self).retry(job, delay).await
    }

    async fn fail(&self, job: &LeasedJob, error: &str) -> JobResult<bool> {
        (**self).fail(job, error).await
    }
}

/// Validates the arguments every backend's `claim` must reject identically, so
/// the refusal does not depend on which backend is linked.
///
/// # Errors
///
/// [`JobError::EmptyBatch`] for a zero `limit`, [`JobError::ZeroLease`] for a
/// zero `lease`.
pub fn check_claim_arguments(limit: usize, lease: Duration) -> JobResult<()> {
    if limit == 0 {
        return Err(JobError::EmptyBatch);
    }
    if lease.is_zero() {
        return Err(JobError::ZeroLease);
    }
    Ok(())
}

/// Validates a job every backend's `enqueue` must reject identically.
///
/// # Errors
///
/// [`JobError::MissingKind`] when the kind is empty or whitespace-only.
pub fn check_new_job(new: &NewJob) -> JobResult<()> {
    if new.kind.trim().is_empty() {
        return Err(JobError::MissingKind);
    }
    Ok(())
}

/// The scope key a backend stores an idempotency key under, so the same key in
/// two tenants is two jobs and not one.
#[must_use]
pub fn idempotency_scope(scope: &Scope) -> String {
    match scope.tenant_id() {
        Some(tenant) => format!("tenant:{tenant}"),
        None => "global".to_string(),
    }
}

/// Counts per status, for a backend's introspection and an operator's dashboard.
pub type StatusCounts = BTreeMap<&'static str, usize>;

/// Converts a backend error into a [`JobError`].
///
/// # Errors
///
/// Never returns `Ok`; this exists so `map_err(backend)` reads as one word.
pub fn backend(error: impl Into<BoxError>) -> JobError {
    JobError::Backend(error.into())
}

/// Adapts a [`JobResult`] to the [`PortResult`] the worker loop consumes.
///
/// # Errors
///
/// Propagates the [`JobError`] as a boxed error.
pub fn into_port_result<T>(result: JobResult<T>) -> PortResult<T> {
    result.map_err(|error| Box::new(error) as BoxError)
}
