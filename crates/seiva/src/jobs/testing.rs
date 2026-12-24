//! In-memory doubles for the queue and the handlers.
//!
//! The queue here implements the **whole** lifecycle a SQL backend must, lease
//! recovery and claim fencing included, so a test proves the contract and not
//! just the happy path. What it does not implement is durability: everything is
//! gone when the process ends, which is why the `testing` feature is off by
//! default.
//!
//! One lock covers the read *and* the write in every method. A backend meets the
//! same requirement with one conditional statement whose affected-row count it
//! checks; splitting it into a read and a later write is the bug the fencing
//! token exists to catch, and a double that split it would never catch it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use seiva_core::ports::{Clock, Id, Scope};

use crate::jobs::{
    check_claim_arguments, check_new_job, dead_page_size, idempotency_scope, ClaimToken, DeadJob,
    DeadLetterQueue, Enqueued, JobHandler, JobQueue, JobResult, JobStatus, LeasedJob, NewJob,
    StatusCounts, LEASE_LAPSED_WITH_NO_ATTEMPTS_LEFT,
};

/// A stored job, as a backend's row would hold it.
#[derive(Clone, Debug)]
struct Row {
    id: Id,
    kind: String,
    payload: Vec<u8>,
    scope: Scope,
    status: JobStatus,
    attempt: u32,
    max_attempts: u32,
    run_at: SystemTime,
    claim: ClaimToken,
    lease_expires_at: Option<SystemTime>,
    last_error: Option<String>,
    /// When the last attempt gave up. A backend's column; `None` until it does.
    failed_at: Option<SystemTime>,
}

#[derive(Default)]
struct State {
    rows: Vec<Row>,
    keys: HashMap<(String, String), Id>,
    next_claim: u64,
    next_id: u128,
}

/// A queue that forgets everything on drop.
///
/// Deterministic by construction: ids are a counter, not random, and time comes
/// from the injected [`Clock`], so a test advances a `FixedClock` to expire a
/// lease instead of sleeping.
pub struct InMemoryJobQueue<C> {
    state: Mutex<State>,
    clock: C,
}

impl<C: Clock> InMemoryJobQueue<C> {
    /// An empty queue reading time from `clock`.
    #[must_use]
    pub fn new(clock: C) -> Self {
        Self {
            state: Mutex::new(State::default()),
            clock,
        }
    }

    /// How many jobs the queue holds, in any state.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().rows.len()
    }

    /// Whether the queue is empty.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The status of the job with `id`, if it is there.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn status(&self, id: Id) -> Option<JobStatus> {
        self.lock()
            .rows
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.status)
    }

    /// Which attempt the job with `id` is on.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn attempt(&self, id: Id) -> Option<u32> {
        self.lock()
            .rows
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.attempt)
    }

    /// The error recorded when the job with `id` was dead-lettered.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn last_error(&self, id: Id) -> Option<String> {
        self.lock()
            .rows
            .iter()
            .find(|row| row.id == id)
            .and_then(|row| row.last_error.clone())
    }

    /// When the job with `id` next becomes due.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn due_at(&self, id: Id) -> Option<SystemTime> {
        self.lock()
            .rows
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.run_at)
    }

    /// A count per status, for asserting on a whole queue rather than a row.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn counts(&self) -> StatusCounts {
        let mut counts = StatusCounts::new();
        for row in &self.lock().rows {
            *counts.entry(row.status.as_str()).or_insert(0) += 1;
        }
        counts
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .expect("the in-memory job queue is poisoned")
    }
}

impl<C: Clock> InMemoryJobQueue<C> {
    /// Whether `row`'s lease has lapsed with no attempt left to spend.
    ///
    /// This is the end of the orphan path. Without it the reclaim has no stop:
    /// a job that kills its worker every time is handed back for ever, the
    /// attempt counter climbing past `max_attempts` with nobody reading it.
    /// The boundary is `attempt >= max_attempts`, the same one
    /// [`LeasedJob::is_final_attempt`] gives the live worker, so a worker that
    /// dies and a worker that reports a permanent failure end the job in the
    /// same place.
    fn expired_with_no_attempts_left(row: &Row, now: SystemTime) -> bool {
        row.status == JobStatus::InFlight
            && row.lease_expires_at.is_some_and(|expires| expires <= now)
            && row.attempt >= row.max_attempts
    }

    /// Whether `row` may be claimed now: due and pending, or an orphan whose lease
    /// has lapsed. The orphan arm is the lease's whole purpose — without it a
    /// crashed worker's job is stuck `in_flight` forever.
    ///
    /// A row this returns `true` for has **not** had its budget checked; the
    /// sweep in `claim` runs first and takes the exhausted ones out of its way.
    fn claimable(row: &Row, now: SystemTime) -> bool {
        match row.status {
            JobStatus::Pending => row.run_at <= now,
            JobStatus::InFlight => row.lease_expires_at.is_some_and(|expires| expires <= now),
            JobStatus::Done | JobStatus::Dead => false,
        }
    }

    /// Lets every lease lapse at once, as if each worker holding one had died.
    pub fn expire_leases(&self) {
        let now = self.clock.now();
        for row in &mut self.lock().rows {
            row.lease_expires_at = row.lease_expires_at.map(|_| now);
        }
    }

    /// Finds the row `job` claims, **only if** it still holds that claim's token.
    /// A stale claim resolves to `None`, which every write reports as `false`.
    fn fenced<'a>(state: &'a mut State, job: &LeasedJob) -> Option<&'a mut Row> {
        state
            .rows
            .iter_mut()
            .find(|row| row.id == job.id() && row.claim == job.claim())
    }
}

#[async_trait]
impl<C: Clock> JobQueue for InMemoryJobQueue<C> {
    async fn enqueue(&self, new: NewJob) -> JobResult<Enqueued> {
        check_new_job(&new)?;
        let now = self.clock.now();
        let mut state = self.lock();

        if let Some(key) = new.key() {
            let scoped = (idempotency_scope(new.scope()), key.to_string());
            if let Some(existing) = state.keys.get(&scoped) {
                return Ok(Enqueued::Duplicate(*existing));
            }
            let id = next_id(&mut state);
            state.keys.insert(scoped, id);
            push(&mut state, &new, id, now);
            return Ok(Enqueued::Accepted(id));
        }

        let id = next_id(&mut state);
        push(&mut state, &new, id, now);
        Ok(Enqueued::Accepted(id))
    }

    async fn claim(
        &self,
        kinds: &[&str],
        limit: usize,
        lease: Duration,
    ) -> JobResult<Vec<LeasedJob>> {
        check_claim_arguments(limit, lease)?;
        if kinds.is_empty() {
            return Ok(Vec::new());
        }
        let now = self.clock.now();
        let mut state = self.lock();
        let mut leased = Vec::new();

        // The sweep comes first, and it is not an optimisation: a row whose lease
        // lapsed with its budget spent is dead, and claiming it again would spend
        // an attempt that does not exist. Doing it here rather than in a
        // background task means a product that never runs a sweeper still cannot
        // accumulate a job that retries for ever.
        for row in &mut state.rows {
            if Self::expired_with_no_attempts_left(row, now) {
                row.status = JobStatus::Dead;
                row.lease_expires_at = None;
                row.failed_at = Some(now);
                row.last_error = Some(LEASE_LAPSED_WITH_NO_ATTEMPTS_LEFT.to_owned());
            }
        }

        for index in 0..state.rows.len() {
            if leased.len() == limit {
                break;
            }
            if !kinds.contains(&state.rows[index].kind.as_str())
                || !Self::claimable(&state.rows[index], now)
            {
                continue;
            }

            state.next_claim += 1;
            let token = ClaimToken::new(state.next_claim);
            let expires = now + lease;
            let row = &mut state.rows[index];
            // The attempt is spent at claim time, not at ack time: a worker that
            // crashes mid-handle must not get its attempt back, or a job that
            // reliably crashes its worker is retried forever and never
            // dead-lettered.
            row.attempt += 1;
            row.status = JobStatus::InFlight;
            row.claim = token;
            row.lease_expires_at = Some(expires);
            leased.push(LeasedJob::new(
                row.id,
                row.kind.clone(),
                row.payload.clone(),
                row.scope.clone(),
                row.attempt,
                row.max_attempts,
                token,
                expires,
            ));
        }

        Ok(leased)
    }

    async fn renew(&self, job: &LeasedJob, lease: Duration) -> JobResult<bool> {
        let expires = self.clock.now() + lease;
        let mut state = self.lock();
        match Self::fenced(&mut state, job) {
            Some(row) if row.status == JobStatus::InFlight => {
                row.lease_expires_at = Some(expires);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    async fn ack(&self, job: &LeasedJob) -> JobResult<bool> {
        let mut state = self.lock();
        let Some(row) = Self::fenced(&mut state, job) else {
            return Ok(false);
        };
        row.status = JobStatus::Done;
        row.lease_expires_at = None;
        Ok(true)
    }

    async fn retry(&self, job: &LeasedJob, delay: Duration) -> JobResult<bool> {
        let now = self.clock.now();
        let mut state = self.lock();
        let Some(row) = Self::fenced(&mut state, job) else {
            return Ok(false);
        };
        row.status = JobStatus::Pending;
        row.run_at = now + delay;
        row.lease_expires_at = None;
        // The claim is released, so the worker that just retried cannot also ack
        // the job it handed back.
        row.claim = ClaimToken::UNCLAIMED;
        Ok(true)
    }

    async fn fail(&self, job: &LeasedJob, error: &str) -> JobResult<bool> {
        let now = self.clock.now();
        let mut state = self.lock();
        let Some(row) = Self::fenced(&mut state, job) else {
            return Ok(false);
        };
        row.status = JobStatus::Dead;
        row.lease_expires_at = None;
        row.last_error = Some(error.to_string());
        row.failed_at = Some(now);
        Ok(true)
    }
}

#[async_trait]
impl<C: Clock> DeadLetterQueue for InMemoryJobQueue<C> {
    async fn list_dead(&self, scope: &Scope, limit: u32) -> JobResult<Vec<DeadJob>> {
        let take = dead_page_size(limit) as usize;
        let state = self.lock();
        let mut dead: Vec<DeadJob> = state
            .rows
            .iter()
            // The scope filter comes FIRST, and the double applies it: a double
            // that ignored it would make every isolation test in a product pass
            // without the product being isolated.
            .filter(|r| r.status == JobStatus::Dead && &r.scope == scope)
            .map(|r| DeadJob {
                id: r.id,
                kind: r.kind.clone(),
                scope: r.scope.clone(),
                attempts: r.attempt,
                max_attempts: r.max_attempts,
                payload_len: r.payload.len(),
                failed_at: r.failed_at.unwrap_or(r.run_at),
                last_error: r.last_error.clone(),
            })
            .collect();
        // Newest failure first: during an incident the rows an operator wants are
        // the ones that just arrived.
        dead.sort_by(|a, b| b.failed_at.cmp(&a.failed_at).then(a.id.0.cmp(&b.id.0)));
        dead.truncate(take);
        Ok(dead)
    }

    async fn dead_payload(&self, scope: &Scope, id: Id) -> JobResult<Option<Vec<u8>>> {
        let state = self.lock();
        Ok(state
            .rows
            .iter()
            .find(|r| r.id == id && r.status == JobStatus::Dead && &r.scope == scope)
            .map(|r| r.payload.clone()))
    }

    async fn replay(&self, scope: &Scope, id: Id) -> JobResult<bool> {
        let now = self.clock.now();
        let mut state = self.lock();
        let Some(row) = state
            .rows
            .iter_mut()
            .find(|r| r.id == id && r.status == JobStatus::Dead && &r.scope == scope)
        else {
            // Unknown, another tenant's, or not dead — one answer for all three.
            return Ok(false);
        };
        row.status = JobStatus::Pending;
        row.attempt = 0;
        row.run_at = now;
        row.claim = ClaimToken::UNCLAIMED;
        row.lease_expires_at = None;
        row.failed_at = None;
        // `last_error` stays: the next attempt has not happened yet, and erasing
        // why it died the first time is erasing the evidence mid-incident.
        Ok(true)
    }

    async fn purge(&self, scope: &Scope, id: Id) -> JobResult<bool> {
        let mut state = self.lock();
        let before = state.rows.len();
        state
            .rows
            .retain(|r| !(r.id == id && r.status == JobStatus::Dead && &r.scope == scope));
        Ok(state.rows.len() < before)
    }
}

fn next_id(state: &mut State) -> Id {
    state.next_id += 1;
    Id(state.next_id.to_be_bytes())
}

fn push(state: &mut State, new: &NewJob, id: Id, now: SystemTime) {
    state.rows.push(Row {
        id,
        kind: new.kind().trim().to_string(),
        payload: new.payload().to_vec(),
        scope: new.scope().clone(),
        status: JobStatus::Pending,
        attempt: 0,
        max_attempts: new.attempt_budget(),
        run_at: new.due_at().unwrap_or(now),
        claim: ClaimToken::UNCLAIMED,
        lease_expires_at: None,
        last_error: None,
        failed_at: None,
    });
}

/// Decides what a [`RecordingHandler`] answers for a given job.
pub type Outcome = dyn Fn(&LeasedJob) -> Result<(), crate::jobs::HandlerError> + Send + Sync;

/// A handler that records every job it ran and answers with a fixed outcome.
pub struct RecordingHandler {
    seen: Mutex<Vec<(Id, u32)>>,
    outcome: Box<Outcome>,
}

impl RecordingHandler {
    /// A handler that always succeeds.
    #[must_use]
    pub fn succeeding() -> Arc<Self> {
        Self::with(|_| Ok(()))
    }

    /// A handler that always fails retryably.
    #[must_use]
    pub fn failing(message: &'static str) -> Arc<Self> {
        Self::with(move |_| Err(crate::jobs::HandlerError::retryable(message)))
    }

    /// A handler that always fails permanently.
    #[must_use]
    pub fn poisoned(message: &'static str) -> Arc<Self> {
        Self::with(move |_| Err(crate::jobs::HandlerError::permanent(message)))
    }

    /// A handler whose outcome `outcome` decides per job.
    #[must_use]
    pub fn with(
        outcome: impl Fn(&LeasedJob) -> Result<(), crate::jobs::HandlerError> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::new(Vec::new()),
            outcome: Box::new(outcome),
        })
    }

    /// The `(id, attempt)` of every job this handler ran, in order.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn seen(&self) -> Vec<(Id, u32)> {
        self.seen
            .lock()
            .expect("the recording handler is poisoned")
            .clone()
    }

    /// How many jobs this handler ran.
    ///
    /// # Panics
    ///
    /// If the lock is poisoned.
    #[must_use]
    pub fn runs(&self) -> usize {
        self.seen().len()
    }
}

#[async_trait]
impl JobHandler for RecordingHandler {
    async fn handle(&self, job: &LeasedJob) -> Result<(), crate::jobs::HandlerError> {
        self.seen
            .lock()
            .expect("the recording handler is poisoned")
            .push((job.id(), job.attempt()));
        (self.outcome)(job)
    }
}
