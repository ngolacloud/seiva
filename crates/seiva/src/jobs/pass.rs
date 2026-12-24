//! The one-pass function the shared worker loop drives.
//!
//! ADR 0034 is explicit that this module must not write a loop: `seiva::worker`
//! already carries interval, drain-fast, graceful shutdown and metrics, and
//! duplicating it would fork the loop's semantics. So the unit here is a single
//! *pass* — claim, dispatch, record — and the loop is somebody else's.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use seiva_core::ports::{BoxError, Id};

use crate::jobs::{Backoff, JobQueue, JobResult, LeasedJob};

/// How a handler failed, and therefore what the pass does next.
///
/// The distinction is the one a retry budget cannot make for itself: a timeout
/// against a struggling dependency deserves another attempt, and a payload that
/// will not parse deserves none. Spending five attempts on the second is five
/// times the log noise and five times the delay before an operator sees it.
#[derive(Debug)]
#[non_exhaustive]
pub enum HandlerError {
    /// Try again later, within the job's attempt budget.
    Retryable(BoxError),
    /// Do not try again: dead-letter now, whatever the budget allows.
    Permanent(BoxError),
}

impl HandlerError {
    /// A retryable failure from anything error-shaped.
    #[must_use]
    pub fn retryable(error: impl Into<BoxError>) -> Self {
        HandlerError::Retryable(error.into())
    }

    /// A permanent failure from anything error-shaped.
    #[must_use]
    pub fn permanent(error: impl Into<BoxError>) -> Self {
        HandlerError::Permanent(error.into())
    }

    /// Whether another attempt is worth making.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(self, HandlerError::Retryable(_))
    }

    /// The underlying error.
    #[must_use]
    pub fn source_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
        match self {
            HandlerError::Retryable(error) | HandlerError::Permanent(error) => &**error,
        }
    }
}

impl fmt::Display for HandlerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HandlerError::Retryable(error) => write!(f, "retryable: {error}"),
            HandlerError::Permanent(error) => write!(f, "permanent: {error}"),
        }
    }
}

impl std::error::Error for HandlerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source_error())
    }
}

/// Runs one job of one kind.
///
/// A handler is the product's policy; the queue is the framework's mechanism. It
/// receives the job's [`Scope`](seiva_core::ports::Scope) and must open its data-layer
/// session for exactly that scope, so a handler cannot read across tenants.
///
/// **Idempotence is the handler's job.** The lease guarantees at-least-once, so a
/// handler that runs twice must produce the same result once — claim the inbox key
/// (ADR 0011) inside the same transaction as the effect.
///
/// A handler that panics is not caught here. The panic aborts this pass, the job
/// stays `in_flight`, and the next claim recovers it once the lease lapses — which
/// is exactly the crashed-worker path the lease exists for. Swallowing the panic
/// would instead mark a job whose effect is in an unknown state.
#[async_trait]
pub trait JobHandler: Send + Sync {
    /// Handles `job`.
    ///
    /// # Errors
    ///
    /// [`HandlerError::Retryable`] to spend an attempt, [`HandlerError::Permanent`]
    /// to dead-letter immediately.
    async fn handle(&self, job: &LeasedJob) -> Result<(), HandlerError>;
}

/// The kinds this worker can run, and what runs them.
///
/// The registry is also the claim filter: [`job_pass`] claims only the kinds
/// registered here. A job of an unregistered kind is left in the queue rather
/// than claimed and dead-lettered, because in a fleet where one deployment runs
/// `transcode` and another runs `mail`, "I have no handler for this" is a fact
/// about *this* worker and not about the job.
#[derive(Clone, Default)]
pub struct JobHandlers {
    handlers: BTreeMap<String, Arc<dyn JobHandler>>,
}

impl JobHandlers {
    /// An empty registry. A worker holding one claims nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `handler` for `kind`, replacing any handler already registered
    /// for it.
    #[must_use]
    pub fn with(mut self, kind: impl Into<String>, handler: Arc<dyn JobHandler>) -> Self {
        self.handlers.insert(kind.into(), handler);
        self
    }

    /// Registers `handler` for `kind` in place.
    pub fn register(&mut self, kind: impl Into<String>, handler: Arc<dyn JobHandler>) {
        self.handlers.insert(kind.into(), handler);
    }

    /// The handler for `kind`, if one is registered.
    #[must_use]
    pub fn get(&self, kind: &str) -> Option<&Arc<dyn JobHandler>> {
        self.handlers.get(kind)
    }

    /// The registered kinds, sorted, as a claim filter.
    #[must_use]
    pub fn kinds(&self) -> Vec<&str> {
        self.handlers.keys().map(String::as_str).collect()
    }

    /// How many kinds are registered.
    #[must_use]
    pub fn len(&self) -> usize {
        self.handlers.len()
    }

    /// Whether no kind is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.handlers.is_empty()
    }
}

impl fmt::Debug for JobHandlers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JobHandlers")
            .field("kinds", &self.kinds())
            .finish()
    }
}

/// How one pass claims and retries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobPolicy {
    batch: usize,
    lease: Duration,
    backoff: Backoff,
}

impl JobPolicy {
    /// A policy claiming `batch` jobs under a `lease`, retrying with `backoff`.
    ///
    /// A zero `batch` is raised to one and a zero `lease` to one second: both are
    /// configuration that would otherwise make the worker silently do nothing or
    /// hand out a lease another worker can take in the same instant.
    #[must_use]
    pub fn new(batch: usize, lease: Duration, backoff: Backoff) -> Self {
        Self {
            batch: batch.max(1),
            lease: lease.max(Duration::from_secs(1)),
            backoff,
        }
    }

    /// How many jobs one pass claims.
    #[must_use]
    pub fn batch(self) -> usize {
        self.batch
    }

    /// The visibility timeout each claim stamps, and how long a dead worker's jobs wait
    /// before another takes them.
    ///
    /// It need not exceed the slowest handler: [`job_pass`] renews it every third of its
    /// length. It must exceed the longest a handler goes without yielding, because a
    /// handler that blocks its thread blocks the renewal too.
    #[must_use]
    pub fn lease(self) -> Duration {
        self.lease
    }

    /// The retry schedule.
    #[must_use]
    pub fn backoff(self) -> Backoff {
        self.backoff
    }
}

impl Default for JobPolicy {
    /// Sixteen jobs under a five-minute lease with the default backoff: a batch
    /// large enough that drain-fast empties a backlog, a lease long enough for
    /// ordinary work, both well inside what one worker can hold.
    fn default() -> Self {
        Self::new(16, Duration::from_secs(300), Backoff::default())
    }
}

/// What one pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PassReport {
    /// Jobs leased this pass.
    pub claimed: u64,
    /// Jobs handled and acknowledged.
    pub acked: u64,
    /// Jobs returned to the queue for another attempt.
    pub retried: u64,
    /// Jobs moved to the dead-letter state.
    pub dead: u64,
    /// Jobs whose claim had gone stale: another worker has them, so this one
    /// stopped, or its write was refused. A non-zero count means renewals are not
    /// arriving in time — a handler that blocks its thread, or a queue that cannot be
    /// reached — and is worth an alert rather than a debug line.
    pub lost: u64,
}

impl PassReport {
    /// How many jobs this pass reached a decision on, which is what
    /// `seiva::worker::run_worker` compares against its drain threshold.
    #[must_use]
    pub fn processed(self) -> u64 {
        self.acked + self.retried + self.dead
    }
}

/// Claims a batch, runs each job through its handler, records each outcome.
///
/// This is the function handed to `seiva::worker::run_worker`:
///
/// ```ignore
/// let report = run_worker(worker_config, shutdown, || async {
///     into_port_result(job_pass(&*queue, &handlers, &policy).await).map(PassReport::processed)
/// })
/// .await;
/// ```
///
/// While a handler runs, the leases of its job and of those still waiting behind it are
/// renewed every third of [`JobPolicy::lease`]. A job whose renewal is refused belongs to
/// another worker: its handler is **dropped where it awaits**, so whatever it holds must
/// be released on drop, and it is counted in [`PassReport::lost`].
///
/// Jobs run **in sequence** within a pass. Concurrency across jobs comes from
/// running more worker replicas — which `SKIP LOCKED` makes safe by construction
/// (ADR 0028) — rather than from fanning out inside one pass, where a slow job
/// would hold the whole batch's leases while the others finished.
///
/// A queue failure mid-batch returns immediately with the error: the jobs already
/// recorded stay recorded, and the ones still leased are recovered when their
/// lease lapses. The worker loop logs the error and keeps going, which is why a
/// transient backend blip does not kill the worker.
///
/// # Errors
///
/// Propagates a [`JobError`](crate::jobs::JobError) from `claim`, `ack`, `retry` or
/// `fail`. A renewal that fails is only logged: two more fit in the lease.
pub async fn job_pass<Q>(
    queue: &Q,
    handlers: &JobHandlers,
    policy: &JobPolicy,
) -> JobResult<PassReport>
where
    Q: JobQueue + ?Sized,
{
    let mut report = PassReport::default();
    if handlers.is_empty() {
        return Ok(report);
    }

    let kinds = handlers.kinds();
    let jobs = queue.claim(&kinds, policy.batch(), policy.lease()).await?;
    report.claimed = jobs.len() as u64;

    let mut taken = HashSet::new();
    for (position, job) in jobs.iter().enumerate() {
        // Unreachable while the registry is the claim filter, but a backend that
        // ignores `kinds` would otherwise reach a `None` unwrap here. Leaving the
        // job leased lets its lease lapse and another worker — one that does have
        // the handler — pick it up.
        let Some(handler) = handlers.get(job.kind()) else {
            continue;
        };

        let held = &jobs[position..];
        let Some(outcome) = handle(queue, &**handler, held, policy.lease(), &mut taken).await
        else {
            report.lost += 1;
            warn_lost(job);
            continue;
        };
        let applied = match outcome {
            Ok(()) => {
                let applied = queue.ack(job).await?;
                if applied {
                    report.acked += 1;
                }
                applied
            }
            Err(error) if error.is_retryable() && !job.is_final_attempt() => {
                let delay = policy.backoff().delay_after(job.attempt());
                tracing::warn!(
                    job = ?job.id(),
                    kind = job.kind(),
                    attempt = job.attempt(),
                    retry_in = ?delay,
                    %error,
                    "a job failed and will be tried again"
                );
                let applied = queue.retry(job, delay).await?;
                if applied {
                    report.retried += 1;
                }
                applied
            }
            Err(error) => {
                tracing::error!(
                    job = ?job.id(),
                    kind = job.kind(),
                    attempt = job.attempt(),
                    %error,
                    "a job failed for good and is kept as dead"
                );
                let applied = queue.fail(job, &error.to_string()).await?;
                if applied {
                    report.dead += 1;
                }
                applied
            }
        };

        if !applied {
            report.lost += 1;
            warn_lost(job);
        }
    }

    Ok(report)
}

/// Runs the first job of `held`, renewing the lease of all of them meanwhile. `None` if
/// another worker took it; every job found taken is added to `taken`.
async fn handle<Q>(
    queue: &Q,
    handler: &dyn JobHandler,
    held: &[LeasedJob],
    lease: Duration,
    taken: &mut HashSet<Id>,
) -> Option<Result<(), HandlerError>>
where
    Q: JobQueue + ?Sized,
{
    let job = held.first()?;
    if taken.contains(&job.id()) {
        return None;
    }
    let mut work = handler.handle(job);
    loop {
        if let Ok(outcome) = tokio::time::timeout(lease / 3, &mut work).await {
            return Some(outcome);
        }
        for other in held {
            match queue.renew(other, lease).await {
                Ok(true) => {}
                Ok(false) => {
                    taken.insert(other.id());
                }
                Err(error) => {
                    tracing::warn!(job = ?other.id(), %error, "a lease could not be renewed");
                }
            }
        }
        if taken.contains(&job.id()) {
            return None;
        }
    }
}

/// Records a lost race.
///
/// A non-zero `lost` count is the signal that renewals do not arrive in time: another
/// worker has the job and it runs twice. It
/// is a `warn` and not a `debug` because the cost is duplicated work, and an
/// idempotent handler hides that cost from every other signal.
fn warn_lost(job: &LeasedJob) {
    tracing::warn!(
        job = ?job.id(),
        kind = job.kind(),
        attempt = job.attempt(),
        claim = %job.claim(),
        "another worker took this job: its lease lapsed before it was renewed"
    );
}
