//! What ADR 0034 promises, proved against the in-memory backend.
//!
//! The tests are grouped by the promise they hold the queue to: a job is claimed
//! once, a lapsed lease recovers work, a stale claim cannot corrupt a job another
//! worker took, the attempt budget is spent in a way that ends a crash loop, and
//! a payload never reaches a log.

#![cfg(all(feature = "jobs", feature = "testing"))]

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use seiva::jobs::testing::{InMemoryJobQueue, RecordingHandler};
use seiva::jobs::{
    job_pass, Backoff, Enqueued, HandlerError, JobError, JobHandlers, JobPolicy, JobQueue,
    JobStatus, LeasedJob, NewJob, LEASE_LAPSED_WITH_NO_ATTEMPTS_LEFT,
};
use seiva_core::ports::Scope;
use seiva_core::testing::FixedClock;

fn tenant() -> Scope {
    Scope::tenant("acme").expect("a non-empty tenant")
}

fn other_tenant() -> Scope {
    Scope::tenant("globex").expect("a non-empty tenant")
}

fn queue(clock: FixedClock) -> InMemoryJobQueue<FixedClock> {
    InMemoryJobQueue::new(clock)
}

fn policy(lease: Duration) -> JobPolicy {
    JobPolicy::new(
        16,
        lease,
        Backoff::new(Duration::from_secs(10), Duration::from_secs(60)),
    )
}

// --- a job is claimed once --------------------------------------------------

#[tokio::test]
async fn a_job_is_claimed_once_and_the_next_claim_sees_nothing() {
    let q = queue(FixedClock::at_unix_secs(1_000));
    q.enqueue(NewJob::new("mail", b"payload".to_vec(), tenant()))
        .await
        .expect("enqueue");

    let first = q
        .claim(&["mail"], 10, Duration::from_secs(60))
        .await
        .expect("claim");
    let second = q
        .claim(&["mail"], 10, Duration::from_secs(60))
        .await
        .expect("claim");

    assert_eq!(
        first.len(),
        1,
        "the one due job is leased to the first claim"
    );
    assert!(
        second.is_empty(),
        "a second worker must not get a job that is already leased"
    );
}

#[tokio::test]
async fn a_claim_only_returns_the_kinds_it_asked_for() {
    let q = queue(FixedClock::at_unix_secs(1_000));
    q.enqueue(NewJob::new("mail", b"m".to_vec(), tenant()))
        .await
        .expect("enqueue");
    q.enqueue(NewJob::new("transcode", b"t".to_vec(), tenant()))
        .await
        .expect("enqueue");

    let leased = q
        .claim(&["mail"], 10, Duration::from_secs(60))
        .await
        .expect("claim");

    assert_eq!(leased.len(), 1);
    assert_eq!(leased[0].kind(), "mail");
    assert_eq!(
        q.counts().get("pending").copied(),
        Some(1),
        "the transcode job is untouched, not claimed and discarded"
    );
}

#[tokio::test]
async fn an_empty_kinds_list_claims_nothing_and_is_not_an_error() {
    let q = queue(FixedClock::at_unix_secs(1_000));
    q.enqueue(NewJob::new("mail", b"m".to_vec(), tenant()))
        .await
        .expect("enqueue");

    let leased = q
        .claim(&[], 10, Duration::from_secs(60))
        .await
        .expect("a worker with no handlers idles rather than failing");

    assert!(leased.is_empty());
}

// --- the lease recovers work ------------------------------------------------

#[tokio::test]
async fn a_lapsed_lease_returns_the_job_to_the_queue() {
    let clock = FixedClock::at_unix_secs(1_000);
    let q = queue(clock.clone());
    q.enqueue(NewJob::new("transcode", b"big".to_vec(), tenant()))
        .await
        .expect("enqueue");

    let first = q
        .claim(&["transcode"], 10, Duration::from_secs(30))
        .await
        .expect("claim");
    assert_eq!(first.len(), 1, "one worker holds it");

    // The worker dies here: no ack, no retry, no fail. Only time passes.
    clock.advance(Duration::from_secs(31));

    let second = q
        .claim(&["transcode"], 10, Duration::from_secs(30))
        .await
        .expect("claim");

    assert_eq!(
        second.len(),
        1,
        "a crashed worker's job must come back, or the queue loses work silently"
    );
    assert_ne!(
        second[0].claim(),
        first[0].claim(),
        "the recovering claim gets a fresh token, which is what fences the dead worker out"
    );
}

#[tokio::test]
async fn a_lease_that_has_not_lapsed_keeps_the_job_hidden() {
    let clock = FixedClock::at_unix_secs(1_000);
    let q = queue(clock.clone());
    q.enqueue(NewJob::new("transcode", b"big".to_vec(), tenant()))
        .await
        .expect("enqueue");
    q.claim(&["transcode"], 10, Duration::from_secs(30))
        .await
        .expect("claim");

    clock.advance(Duration::from_secs(29));

    let during = q
        .claim(&["transcode"], 10, Duration::from_secs(30))
        .await
        .expect("claim");

    assert!(
        during.is_empty(),
        "one second before the lease lapses the job is still its owner's"
    );
}

// --- the fencing token ------------------------------------------------------

#[tokio::test]
async fn a_stale_claim_cannot_ack_a_job_another_worker_took() {
    let clock = FixedClock::at_unix_secs(1_000);
    let q = queue(clock.clone());
    q.enqueue(NewJob::new("mail", b"m".to_vec(), tenant()))
        .await
        .expect("enqueue");

    let stalled = q
        .claim(&["mail"], 10, Duration::from_secs(30))
        .await
        .expect("claim")
        .remove(0);

    clock.advance(Duration::from_secs(31));
    let fresh = q
        .claim(&["mail"], 10, Duration::from_secs(30))
        .await
        .expect("claim")
        .remove(0);

    // The stalled worker finally finishes and tries to record its outcome.
    let applied = q.ack(&stalled).await.expect("ack");

    assert!(
        !applied,
        "a late ack from a lease that lapsed must not mark done a job someone else is running"
    );
    assert_eq!(
        q.status(fresh.id()),
        Some(JobStatus::InFlight),
        "the job stays with the worker that actually holds it"
    );

    assert!(
        q.ack(&fresh).await.expect("ack"),
        "the current claim holder's ack applies"
    );
}

#[tokio::test]
async fn a_lapsed_lease_nobody_retook_can_still_record_its_outcome() {
    let clock = FixedClock::at_unix_secs(1_000);
    let q = queue(clock.clone());
    q.enqueue(NewJob::new("mail", b"m".to_vec(), tenant()))
        .await
        .expect("enqueue");

    let slow = q
        .claim(&["mail"], 10, Duration::from_secs(30))
        .await
        .expect("claim")
        .remove(0);

    // The lease lapses, but no other worker claims the job in the meantime.
    clock.advance(Duration::from_secs(600));

    assert!(
        q.ack(&slow).await.expect("ack"),
        "a lapsed lease alone must not refuse the write: between 'my lease expired' and \
         'someone else claimed it' the job is still mine, and refusing here would throw away \
         a completed effect and run it again"
    );
    assert_eq!(q.status(slow.id()), Some(JobStatus::Done));
}

#[tokio::test]
async fn a_retry_releases_the_claim_so_the_same_worker_cannot_also_ack() {
    let clock = FixedClock::at_unix_secs(1_000);
    let q = queue(clock.clone());
    q.enqueue(NewJob::new("mail", b"m".to_vec(), tenant()))
        .await
        .expect("enqueue");
    let job = q
        .claim(&["mail"], 10, Duration::from_secs(30))
        .await
        .expect("claim")
        .remove(0);

    assert!(q.retry(&job, Duration::from_secs(10)).await.expect("retry"));
    assert!(
        !q.ack(&job).await.expect("ack"),
        "a worker that handed the job back cannot then claim it succeeded"
    );
    assert_eq!(q.status(job.id()), Some(JobStatus::Pending));
}

// --- scheduling -------------------------------------------------------------

#[tokio::test]
async fn a_job_scheduled_for_later_is_pending_but_not_due() {
    let clock = FixedClock::at_unix_secs(1_000);
    let q = queue(clock.clone());
    let later = SystemTime::UNIX_EPOCH + Duration::from_secs(1_100);
    let enqueued = q
        .enqueue(NewJob::new("reminder", b"r".to_vec(), tenant()).run_at(later))
        .await
        .expect("enqueue");

    assert_eq!(
        q.status(enqueued.id()),
        Some(JobStatus::Pending),
        "a delayed job is pending"
    );
    assert!(
        q.claim(&["reminder"], 10, Duration::from_secs(30))
            .await
            .expect("claim")
            .is_empty(),
        "pending is not the same as due"
    );

    clock.advance(Duration::from_secs(100));
    assert_eq!(
        q.claim(&["reminder"], 10, Duration::from_secs(30))
            .await
            .expect("claim")
            .len(),
        1,
        "at run_at it becomes claimable"
    );
}

// --- attempts and dead-lettering --------------------------------------------

#[tokio::test]
async fn a_retry_reschedules_and_does_not_spend_a_second_attempt() {
    // `JobQueue::retry` used to be documented as returning the job "with its
    // attempt incremented". No implementation does that, and none should: the
    // attempt is spent at claim time (see the test below), so incrementing again
    // on the way back would charge a failure twice and dead-letter a job at half
    // the budget its caller asked for. The sentence was corrected on 2026-12-19;
    // this test is what keeps the code and the sentence from drifting apart
    // again, because the test below holds only the claim half.
    let clock = FixedClock::at_unix_secs(1_000);
    let q = queue(clock.clone());
    let enqueued = q
        .enqueue(NewJob::new("flaky", b"p".to_vec(), tenant()).max_attempts(4))
        .await
        .expect("enqueue");

    let leased = q
        .claim(&["flaky"], 10, Duration::from_secs(30))
        .await
        .expect("claim");
    assert_eq!(leased[0].attempt(), 1, "the claim spent the first attempt");

    assert!(
        q.retry(&leased[0], Duration::from_secs(5))
            .await
            .expect("retry"),
        "the claim is still this worker's"
    );
    assert_eq!(
        q.attempt(enqueued.id()),
        Some(1),
        "and the handback charged nothing on top of it"
    );

    clock.advance(Duration::from_secs(6));
    let again = q
        .claim(&["flaky"], 10, Duration::from_secs(30))
        .await
        .expect("claim");
    assert_eq!(
        again[0].attempt(),
        2,
        "so the second try is the second attempt, not the third"
    );
}

#[tokio::test]
async fn the_attempt_is_spent_at_claim_time_so_a_crash_loop_ends() {
    let clock = FixedClock::at_unix_secs(1_000);
    let q = queue(clock.clone());
    let enqueued = q
        .enqueue(NewJob::new("poison", b"p".to_vec(), tenant()).max_attempts(3))
        .await
        .expect("enqueue");

    // Three claims, each ending in a crash: no ack, no retry, just a lapsed lease.
    for expected in 1..=3 {
        let leased = q
            .claim(&["poison"], 10, Duration::from_secs(30))
            .await
            .expect("claim");
        assert_eq!(leased.len(), 1);
        assert_eq!(
            leased[0].attempt(),
            expected,
            "the attempt is spent when the job is handed out, not when it is acked — \
             otherwise a job that reliably kills its worker is retried forever"
        );
        clock.advance(Duration::from_secs(31));
    }

    assert_eq!(q.attempt(enqueued.id()), Some(3));

    // This is where the test used to stop, and stopping here is what let the
    // defect live: it claimed a FOURTH time and asserted only that the job
    // `is_final_attempt()`, which was already true at attempt 3. The loop it is
    // named after did not end — the job came back at attempt 4, 5 and 6, and
    // would have come back for ever.
    let after = q
        .claim(&["poison"], 10, Duration::from_secs(30))
        .await
        .expect("claim");
    assert!(
        after.is_empty(),
        "the budget is spent, so there is nothing left to hand out: got {} job(s) at \
         attempt {:?}",
        after.len(),
        q.attempt(enqueued.id())
    );
    assert_eq!(
        q.status(enqueued.id()),
        Some(JobStatus::Dead),
        "a crash loop ends in the dead-letter queue, where an operator can see it, \
         and not in an `in_flight` row nobody is looking at"
    );
    assert_eq!(
        q.last_error(enqueued.id()).as_deref(),
        Some(LEASE_LAPSED_WITH_NO_ATTEMPTS_LEFT),
        "and it says why, in the words every backend uses for this one event"
    );
    assert_eq!(
        q.attempt(enqueued.id()),
        Some(3),
        "the sweep does not spend a fourth attempt on a budget of three"
    );
}

#[tokio::test]
async fn a_live_lease_is_never_swept_however_many_attempts_are_spent() {
    // The other side of the sweep, and the one that matters more: a sweep that
    // forgot to check the lease would kill the job a worker is holding RIGHT NOW.
    // The handler would finish, ack, and the ack would be refused because somebody
    // declared the job dead underneath it — worse than the defect it fixes,
    // because the work was actually done.
    let clock = FixedClock::at_unix_secs(1_000);
    let q = queue(clock.clone());
    let enqueued = q
        .enqueue(NewJob::new("held", b"p".to_vec(), tenant()).max_attempts(1))
        .await
        .expect("enqueue");

    let held = q
        .claim(&["held"], 10, Duration::from_secs(30))
        .await
        .expect("claim");
    assert_eq!(held[0].attempt(), 1, "the budget of one is now spent");
    assert!(held[0].is_final_attempt(), "and this is the final attempt");

    // Another worker's claim is what runs the sweep. The clock has NOT advanced,
    // so the lease is live.
    let other = q
        .claim(&["held"], 10, Duration::from_secs(30))
        .await
        .expect("claim");
    assert!(other.is_empty(), "the live lease still hides it");
    assert_eq!(
        q.status(enqueued.id()),
        Some(JobStatus::InFlight),
        "a job whose lease is live is not dead, whatever its attempt count says"
    );
    assert!(
        q.ack(&held[0]).await.expect("ack"),
        "and the worker that holds it can still record the work"
    );
}

#[tokio::test]
async fn a_lapsed_lease_with_budget_left_is_handed_back_and_not_buried() {
    // A sweep one comparison too eager turns every slow handler into a dead job.
    let clock = FixedClock::at_unix_secs(1_000);
    let q = queue(clock.clone());
    let enqueued = q
        .enqueue(NewJob::new("slow", b"p".to_vec(), tenant()).max_attempts(3))
        .await
        .expect("enqueue");

    let first = q
        .claim(&["slow"], 10, Duration::from_secs(30))
        .await
        .expect("claim");
    assert_eq!(first[0].attempt(), 1);
    clock.advance(Duration::from_secs(31));

    let second = q
        .claim(&["slow"], 10, Duration::from_secs(30))
        .await
        .expect("claim");
    assert_eq!(
        second.len(),
        1,
        "two attempts of three are left, so the lapsed lease hands the job back"
    );
    assert_eq!(second[0].attempt(), 2);
    assert_eq!(
        q.status(enqueued.id()),
        Some(JobStatus::InFlight),
        "and nothing was buried on the way"
    );
}

#[tokio::test]
async fn exhausting_the_budget_dead_letters_and_keeps_the_error() {
    let clock = FixedClock::at_unix_secs(1_000);
    let q = Arc::new(queue(clock.clone()));
    let enqueued = q
        .enqueue(NewJob::new("poison", b"p".to_vec(), tenant()).max_attempts(2))
        .await
        .expect("enqueue");

    let handler = RecordingHandler::failing("the dependency is down");
    let handlers = JobHandlers::new().with("poison", handler.clone());
    let policy = policy(Duration::from_secs(30));

    let first = job_pass(&*q, &handlers, &policy).await.expect("pass");
    assert_eq!(first.retried, 1, "attempt 1 of 2 buys another try");
    assert_eq!(q.status(enqueued.id()), Some(JobStatus::Pending));

    clock.advance(Duration::from_secs(60));
    let second = job_pass(&*q, &handlers, &policy).await.expect("pass");

    assert_eq!(second.dead, 1, "attempt 2 of 2 exhausts the budget");
    assert_eq!(q.status(enqueued.id()), Some(JobStatus::Dead));
    assert_eq!(
        q.last_error(enqueued.id()).as_deref(),
        Some("retryable: the dependency is down"),
        "a dead job keeps why it died: it is evidence, not litter"
    );
    assert_eq!(handler.runs(), 2);
}

#[tokio::test]
async fn a_permanent_failure_dead_letters_without_spending_the_budget() {
    let q = Arc::new(queue(FixedClock::at_unix_secs(1_000)));
    let enqueued = q
        .enqueue(NewJob::new("parse", b"not json".to_vec(), tenant()).max_attempts(5))
        .await
        .expect("enqueue");

    let handler = RecordingHandler::poisoned("the payload will never parse");
    let handlers = JobHandlers::new().with("parse", handler.clone());

    let report = job_pass(&*q, &handlers, &policy(Duration::from_secs(30)))
        .await
        .expect("pass");

    assert_eq!(report.dead, 1);
    assert_eq!(report.retried, 0);
    assert_eq!(
        q.attempt(enqueued.id()),
        Some(1),
        "a payload that will not parse does not improve on the fifth try: the remaining \
         four attempts are log noise and four more backoff delays before an operator sees it"
    );
    assert_eq!(handler.runs(), 1);
}

#[tokio::test]
async fn a_retry_defers_the_job_by_the_backoff() {
    let clock = FixedClock::at_unix_secs(1_000);
    let q = Arc::new(queue(clock.clone()));
    let enqueued = q
        .enqueue(NewJob::new("mail", b"m".to_vec(), tenant()))
        .await
        .expect("enqueue");

    let handlers = JobHandlers::new().with("mail", RecordingHandler::failing("smtp timeout"));
    job_pass(&*q, &handlers, &policy(Duration::from_secs(30)))
        .await
        .expect("pass");

    assert_eq!(
        q.due_at(enqueued.id()),
        Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_010)),
        "attempt 1 waits the ten-second base"
    );
    assert!(
        q.claim(&["mail"], 10, Duration::from_secs(30))
            .await
            .expect("claim")
            .is_empty(),
        "the retried job is not immediately claimable, or the backoff is decorative"
    );
}

// --- idempotent enqueue -----------------------------------------------------

#[tokio::test]
async fn an_idempotency_key_makes_the_second_enqueue_a_no_op() {
    let q = queue(FixedClock::at_unix_secs(1_000));
    let first = q
        .enqueue(NewJob::new("invoice", b"i".to_vec(), tenant()).idempotency_key("order-42"))
        .await
        .expect("enqueue");
    let second = q
        .enqueue(NewJob::new("invoice", b"i".to_vec(), tenant()).idempotency_key("order-42"))
        .await
        .expect("enqueue");

    assert!(matches!(first, Enqueued::Accepted(_)));
    assert!(matches!(second, Enqueued::Duplicate(_)));
    assert_eq!(
        second.id(),
        first.id(),
        "the duplicate reports the first job's id, so a caller can still track it"
    );
    assert_eq!(q.len(), 1, "one job, not two");
}

#[tokio::test]
async fn the_same_idempotency_key_in_another_tenant_is_another_job() {
    let q = queue(FixedClock::at_unix_secs(1_000));
    q.enqueue(NewJob::new("invoice", b"i".to_vec(), tenant()).idempotency_key("order-42"))
        .await
        .expect("enqueue");
    let elsewhere = q
        .enqueue(NewJob::new("invoice", b"i".to_vec(), other_tenant()).idempotency_key("order-42"))
        .await
        .expect("enqueue");

    assert!(
        elsewhere.is_new(),
        "two tenants numbering their own orders must not cancel each other's work"
    );
    assert_eq!(q.len(), 2);
}

// --- the pass and the registry ----------------------------------------------

#[tokio::test]
async fn an_unregistered_kind_is_left_in_the_queue_not_dead_lettered() {
    let q = Arc::new(queue(FixedClock::at_unix_secs(1_000)));
    q.enqueue(NewJob::new("transcode", b"t".to_vec(), tenant()))
        .await
        .expect("enqueue");

    let handlers = JobHandlers::new().with("mail", RecordingHandler::succeeding());
    let report = job_pass(&*q, &handlers, &policy(Duration::from_secs(30)))
        .await
        .expect("pass");

    assert_eq!(report.claimed, 0);
    assert_eq!(
        q.counts().get("pending").copied(),
        Some(1),
        "in a fleet where one deployment runs transcode and another runs mail, \
         'I have no handler' is a fact about this worker, not about the job"
    );
}

#[tokio::test]
async fn an_empty_registry_claims_nothing() {
    let q = Arc::new(queue(FixedClock::at_unix_secs(1_000)));
    q.enqueue(NewJob::new("mail", b"m".to_vec(), tenant()))
        .await
        .expect("enqueue");

    let report = job_pass(&*q, &JobHandlers::new(), &policy(Duration::from_secs(30)))
        .await
        .expect("pass");

    assert_eq!(report, seiva::jobs::PassReport::default());
    assert_eq!(q.counts().get("pending").copied(), Some(1));
}

#[tokio::test]
async fn the_pass_reports_what_the_loop_compares_against_its_drain_threshold() {
    let q = Arc::new(queue(FixedClock::at_unix_secs(1_000)));
    for n in 0..3_u8 {
        q.enqueue(NewJob::new("mail", vec![n], tenant()))
            .await
            .expect("enqueue");
    }
    q.enqueue(NewJob::new("parse", b"bad".to_vec(), tenant()))
        .await
        .expect("enqueue");

    let handlers = JobHandlers::new()
        .with("mail", RecordingHandler::succeeding())
        .with("parse", RecordingHandler::poisoned("unparseable"));

    let report = job_pass(&*q, &handlers, &policy(Duration::from_secs(30)))
        .await
        .expect("pass");

    assert_eq!(report.claimed, 4);
    assert_eq!(report.acked, 3);
    assert_eq!(report.dead, 1);
    assert_eq!(report.lost, 0);
    assert_eq!(
        report.processed(),
        4,
        "the loop's drain-fast decision counts every job that reached a decision"
    );
}

/// A handler slower than its own lease: while it runs, the lease lapses and
/// another worker claims the job. This is the shape of the production bug the
/// `lost` counter exists to surface, and it has to be written as a real async
/// handler because the theft is itself a queue call.
struct StealsItsOwnJob {
    queue: Arc<InMemoryJobQueue<FixedClock>>,
    clock: FixedClock,
}

#[async_trait::async_trait]
impl seiva::jobs::JobHandler for StealsItsOwnJob {
    async fn handle(&self, _job: &LeasedJob) -> Result<(), HandlerError> {
        self.clock.advance(Duration::from_secs(31));
        self.queue
            .claim(&["slow"], 1, Duration::from_secs(30))
            .await
            .expect("the rival claim");
        Ok(())
    }
}

#[tokio::test]
async fn a_lost_race_is_counted_rather_than_swallowed() {
    let clock = FixedClock::at_unix_secs(1_000);
    let q = Arc::new(queue(clock.clone()));
    q.enqueue(NewJob::new("slow", b"s".to_vec(), tenant()))
        .await
        .expect("enqueue");

    let handlers = JobHandlers::new().with(
        "slow",
        Arc::new(StealsItsOwnJob {
            queue: Arc::clone(&q),
            clock: clock.clone(),
        }),
    );
    let report = job_pass(&*q, &handlers, &policy(Duration::from_secs(30)))
        .await
        .expect("pass");

    assert_eq!(report.claimed, 1);
    assert_eq!(
        report.acked, 0,
        "the ack was refused, so nothing was recorded"
    );
    assert_eq!(
        report.lost, 1,
        "a lease shorter than its handler is duplicated work an idempotent handler hides \
         from every other signal, so the counter is the only place it shows"
    );
}

// --- refusals and arithmetic ------------------------------------------------

#[tokio::test]
async fn a_zero_batch_and_a_zero_lease_are_refused() {
    let q = queue(FixedClock::at_unix_secs(1_000));

    assert!(matches!(
        q.claim(&["mail"], 0, Duration::from_secs(30)).await,
        Err(JobError::EmptyBatch)
    ));
    assert!(matches!(
        q.claim(&["mail"], 10, Duration::ZERO).await,
        Err(JobError::ZeroLease)
    ));
}

#[tokio::test]
async fn a_job_with_no_kind_is_refused_at_the_door() {
    let q = queue(FixedClock::at_unix_secs(1_000));

    assert!(matches!(
        q.enqueue(NewJob::new("   ", b"p".to_vec(), tenant())).await,
        Err(JobError::MissingKind)
    ));
    assert!(
        q.is_empty(),
        "a job nothing can dispatch is not parked in the queue forever"
    );
}

#[test]
fn the_backoff_doubles_up_to_its_ceiling_and_stops() {
    let backoff = Backoff::new(Duration::from_secs(10), Duration::from_secs(60));

    assert_eq!(backoff.delay_after(1), Duration::from_secs(10));
    assert_eq!(backoff.delay_after(2), Duration::from_secs(20));
    assert_eq!(backoff.delay_after(3), Duration::from_secs(40));
    assert_eq!(backoff.delay_after(4), Duration::from_secs(60), "capped");
    assert_eq!(
        backoff.delay_after(40),
        Duration::from_secs(60),
        "unbounded doubling would turn a late retry into a delay longer than the \
         deployment's lifetime, and the job would look lost rather than dead"
    );
    assert_eq!(
        backoff.delay_after(0),
        Duration::from_secs(10),
        "attempt zero is treated as the first, not as a zero delay"
    );
}

#[test]
fn a_ceiling_below_the_base_is_raised_to_it() {
    let backoff = Backoff::new(Duration::from_secs(30), Duration::from_secs(5));

    assert_eq!(backoff.ceiling(), Duration::from_secs(30));
    assert_eq!(backoff.delay_after(1), Duration::from_secs(30));
}

#[test]
fn a_zero_attempt_budget_is_raised_to_one() {
    let job = NewJob::new("mail", b"m".to_vec(), tenant()).max_attempts(0);

    assert_eq!(
        job.attempt_budget(),
        1,
        "a job nobody may ever try would be born dead: that is a caller's bug, \
         not a queue state worth representing"
    );
}

#[test]
fn a_degenerate_policy_is_clamped_rather_than_obeyed() {
    let p = JobPolicy::new(0, Duration::ZERO, Backoff::default());

    assert_eq!(
        p.batch(),
        1,
        "a zero batch would make the worker silently idle"
    );
    assert_eq!(
        p.lease(),
        Duration::from_secs(1),
        "a zero lease hands out a job another worker can take in the same instant"
    );
}

// --- the payload never reaches a log ----------------------------------------

#[test]
fn no_debug_rendering_carries_the_payload() {
    let secret = b"iban=AO06000600000100037131174".to_vec();
    let new = NewJob::new("payout", secret.clone(), tenant());
    let leased = LeasedJob::new(
        seiva_core::ports::Id([7; 16]),
        "payout",
        secret.clone(),
        tenant(),
        1,
        5,
        seiva::jobs::ClaimToken::new(1),
        SystemTime::UNIX_EPOCH,
    );

    for rendering in [format!("{new:?}"), format!("{leased:?}")] {
        assert!(
            !rendering.contains("iban"),
            "the queue is a mechanism and the payload is the product's — often personal \
             data. It must not leak through a Debug line: {rendering}"
        );
        assert!(
            rendering.contains(&format!("<{} bytes>", secret.len())),
            "the size is useful and safe, so it is what is shown: {rendering}"
        );
    }
}

#[test]
fn an_idempotency_key_is_reported_as_present_not_quoted() {
    let new = NewJob::new("payout", b"p".to_vec(), tenant()).idempotency_key("order-42");
    let rendering = format!("{new:?}");

    assert!(
        !rendering.contains("order-42"),
        "an idempotency key is often a business identifier: {rendering}"
    );
    assert!(rendering.contains("idempotency_key: true"));
}

// --- the scope reaches the handler ------------------------------------------

#[tokio::test]
async fn the_job_carries_its_tenant_all_the_way_to_the_handler() {
    let q = Arc::new(queue(FixedClock::at_unix_secs(1_000)));
    q.enqueue(NewJob::new("report", b"r".to_vec(), other_tenant()))
        .await
        .expect("enqueue");

    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let recorder = Arc::clone(&seen);
    let handler = RecordingHandler::with(move |job: &LeasedJob| {
        recorder
            .lock()
            .expect("not poisoned")
            .push(format!("{:?}", job.scope()));
        Ok::<(), HandlerError>(())
    });

    job_pass(
        &*q,
        &JobHandlers::new().with("report", handler),
        &policy(Duration::from_secs(30)),
    )
    .await
    .expect("pass");

    assert_eq!(
        seen.lock().expect("not poisoned").as_slice(),
        ["Scope::Tenant(globex)"],
        "the handler opens its session for exactly this scope, so it cannot read across tenants"
    );
}
