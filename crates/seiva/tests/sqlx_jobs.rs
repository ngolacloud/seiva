//! The Postgres queue against a real Postgres.
//!
//! These are the only tests that can prove anything about this queue. A mock of
//! `SKIP LOCKED` proves that the mock skips locked rows; a lease that lapses in a
//! fake clock proves nothing about the row Postgres hands back. So the file needs
//! a server, and **skips with a message** when `SEIVA_JOBS_TEST_DSN` is unset
//! rather than passing quietly — a green run that touched no database would read
//! as evidence that the durable queue works.
//!
//! ```console
//! $ podman run -d --rm --name seiva-jobs-pg \
//!     -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=seiva_jobs \
//!     -p 127.0.0.1:55460:5432 postgres:16
//! $ SEIVA_JOBS_TEST_DSN=postgres://postgres:postgres@127.0.0.1:55460/seiva_jobs \
//!     cargo test -p seiva --features sqlx,jobs,testing --test sqlx_jobs
//! ```
//!
//! Every test owns its own table, named after itself, so the file runs in parallel
//! against one database and a failure names the table left behind.

#![cfg(all(feature = "sqlx", feature = "jobs", feature = "testing"))]

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use seiva::jobs::{DeadLetterQueue, DEFAULT_DEAD_PAGE};
use seiva::jobs::{Enqueued, JobError, JobQueue, NewJob, LEASE_LAPSED_WITH_NO_ATTEMPTS_LEFT};
use seiva::persistence::sqlx::jobs::{PgJobQueue, PgJobsConfig};
use seiva::persistence::sqlx::{
    ensure_role, with_current_tx, RlsConfig, RlsUnitOfWork, SqlxUnitOfWork,
};
use seiva_core::ports::{Scope, UnitOfWork};
use sqlx::PgPool;

/// A lease short enough to let a test watch one lapse, long enough that a loaded
/// machine does not lapse it mid-assertion.
const SHORT_LEASE: Duration = Duration::from_millis(300);
/// A lease no test waits out.
const LONG_LEASE: Duration = Duration::from_secs(60);

/// A queue over its own table, or `None` with a reason printed.
async fn queue(table: &str) -> Option<PgJobQueue> {
    let Ok(dsn) = std::env::var("SEIVA_JOBS_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_JOBS_TEST_DSN to a Postgres to run the live queue proofs");
        return None;
    };
    let pool = PgPool::connect(&dsn)
        .await
        .expect("SEIVA_JOBS_TEST_DSN is set, so a connection to it must succeed");
    let config = PgJobsConfig::new()
        .with_table(table)
        .expect("the test's own table name is a bare identifier");
    // Dropped from a previous failing run, so a rerun starts from an empty table
    // rather than inheriting rows whose provenance nobody can reconstruct.
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
        .execute(&pool)
        .await
        .expect("dropping the test's own table must succeed");
    let queue = PgJobQueue::new(pool, config);
    queue.migrate().await.expect("migrate must succeed");
    Some(queue)
}

/// The scope every test uses unless it is about scoping.
fn acme() -> Scope {
    Scope::tenant("acme").expect("acme is a tenant id")
}

/// Another tenant, for the isolation tests.
fn other() -> Scope {
    Scope::tenant("other").expect("other is a tenant id")
}

macro_rules! live {
    ($table:expr) => {
        match queue($table).await {
            Some(queue) => queue,
            None => return,
        }
    };
}

#[tokio::test]
async fn a_job_outlives_the_process_that_enqueued_it() {
    let table = "jobs_survives";
    let queue = live!(table);
    let id = queue
        .enqueue(NewJob::new("invoice.email", b"to:ana".to_vec(), acme()))
        .await
        .expect("enqueue")
        .id();

    // The whole slice in one assertion: drop the pool that wrote the row, so
    // nothing about this job is left in this process, then connect again and
    // claim it. With the in-memory double this test cannot be written at all.
    drop(queue);
    let dsn = std::env::var("SEIVA_JOBS_TEST_DSN").expect("checked above");
    let pool = PgPool::connect(&dsn).await.expect("reconnect");
    let reopened = PgJobQueue::new(pool, PgJobsConfig::new().with_table(table).expect("table"));

    let claimed = reopened
        .claim(&["invoice.email"], 10, LONG_LEASE)
        .await
        .expect("claim");
    assert_eq!(
        claimed.len(),
        1,
        "the row written by a dead pool is still due"
    );
    assert_eq!(claimed[0].id(), id, "and it is the same job, by id");
    assert_eq!(claimed[0].payload(), b"to:ana", "with its payload intact");
    assert_eq!(claimed[0].scope(), &acme(), "and its tenant intact");
}

#[tokio::test]
async fn two_workers_claiming_at_once_never_get_the_same_job() {
    let table = "jobs_skip_locked";
    let queue = live!(table);
    for n in 0..20 {
        queue
            .enqueue(NewJob::new("report.build", format!("n={n}"), acme()))
            .await
            .expect("enqueue");
    }

    // Two real connections claiming at the same instant. Without SKIP LOCKED one
    // of them blocks on the other's row locks and the test still passes — so the
    // assertion is not "both got work", it is that the union is disjoint and
    // complete.
    let left = queue.clone();
    let right = queue.clone();
    let (a, b) = tokio::join!(
        tokio::spawn(async move { left.claim(&["report.build"], 10, LONG_LEASE).await }),
        tokio::spawn(async move { right.claim(&["report.build"], 10, LONG_LEASE).await }),
    );
    let a = a.expect("task").expect("claim");
    let b = b.expect("task").expect("claim");

    let mut ids: Vec<_> = a.iter().chain(b.iter()).map(|job| job.id().0).collect();
    let total = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), total, "no job was leased to both workers");
    assert_eq!(total, 20, "and between them they took every due job");
}

#[tokio::test]
async fn a_row_another_transaction_holds_is_skipped_and_never_waited_for() {
    let table = "jobs_skip_not_wait";
    let queue = live!(table);
    let locked = queue
        .enqueue(NewJob::new("contended", b"locked".to_vec(), acme()))
        .await
        .expect("enqueue")
        .id();
    // A second later, so `ORDER BY run_at` puts the locked row first and a claim
    // that waits on it waits before it ever reaches the free one.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let free = queue
        .enqueue(NewJob::new("contended", b"free".to_vec(), acme()))
        .await
        .expect("enqueue")
        .id();

    // Hold a real row lock, the way a long transaction in another service does.
    let mut tx = queue.pool().begin().await.expect("begin");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT id FROM {table} WHERE id = $1 FOR UPDATE"
    )))
    .bind(locked.0.as_slice())
    .fetch_one(&mut *tx)
    .await
    .expect("lock the row");

    // This is the only test that can tell `FOR UPDATE SKIP LOCKED` from plain
    // `FOR UPDATE`. Without SKIP LOCKED the statement blocks on the held lock and
    // the timeout fires; every other test in this file passes either way, because
    // a blocked claim eventually re-evaluates its predicate and still takes
    // disjoint rows — correctness survives, concurrency does not.
    let claimed = tokio::time::timeout(
        Duration::from_secs(3),
        queue.claim(&["contended"], 10, LONG_LEASE),
    )
    .await
    .expect("a claim must not wait on a row another transaction holds")
    .expect("claim");

    assert_eq!(claimed.len(), 1, "it took the row nobody was holding");
    assert_eq!(claimed[0].id(), free, "and that row only");
    assert_eq!(claimed[0].payload(), b"free");
    tx.rollback().await.expect("rollback");
}

#[tokio::test]
async fn the_attempt_is_spent_at_claim_time_and_a_crash_does_not_refund_it() {
    let queue = live!("jobs_attempt_spent");
    queue
        .enqueue(NewJob::new("poison", b"x".to_vec(), acme()).max_attempts(3))
        .await
        .expect("enqueue");

    let first = queue
        .claim(&["poison"], 1, SHORT_LEASE)
        .await
        .expect("claim");
    assert_eq!(first[0].attempt(), 1, "the claim itself spends the attempt");

    // No ack, no retry, no fail: this is a worker that died holding the lease.
    tokio::time::sleep(SHORT_LEASE + Duration::from_millis(200)).await;
    let second = queue
        .claim(&["poison"], 1, SHORT_LEASE)
        .await
        .expect("claim");
    assert_eq!(second.len(), 1, "the lapsed lease returned the job");
    assert_eq!(
        second[0].attempt(),
        2,
        "and the attempt the dead worker spent was not given back; otherwise a job \
         that reliably kills its worker retries forever and never dead-letters"
    );
    assert_eq!(
        second[0].max_attempts(),
        3,
        "the budget is the one enqueued"
    );
}

#[tokio::test]
async fn a_job_that_kills_its_worker_every_time_ends_in_the_dead_letter_queue() {
    // The test above proves the attempt is not refunded, and stops at 2 of 3. That
    // is where the defect lived: spending the attempt is necessary and not
    // sufficient, because nothing read the counter. Measured against this very
    // Postgres before the fix, `max_attempts = 3` was claimed again at attempt 4,
    // 5 and 6 — `in_flight` throughout, never `dead`, and oldest-first so it took
    // a slot of every batch for ever.
    let table = "jobs_crash_loop_ends";
    let queue = live!(table);
    let id = queue
        .enqueue(NewJob::new("poison", b"x".to_vec(), acme()).max_attempts(3))
        .await
        .expect("enqueue")
        .id();

    for expected in 1..=3 {
        let claimed = queue
            .claim(&["poison"], 1, SHORT_LEASE)
            .await
            .expect("claim");
        assert_eq!(
            claimed.len(),
            1,
            "attempt {expected} of 3 is still inside the budget"
        );
        assert_eq!(claimed[0].attempt(), expected);
        // The worker dies: no ack, no retry, no fail.
        tokio::time::sleep(SHORT_LEASE + Duration::from_millis(200)).await;
    }

    let after = queue
        .claim(&["poison"], 1, SHORT_LEASE)
        .await
        .expect("claim");
    assert!(
        after.is_empty(),
        "the budget is spent, so there is nothing left to hand out: got {} job(s)",
        after.len()
    );

    let dead = queue
        .list_dead(&acme(), DEFAULT_DEAD_PAGE)
        .await
        .expect("list_dead");
    assert_eq!(
        dead.len(),
        1,
        "the crash loop ends where an operator can see it"
    );
    assert_eq!(dead[0].id, id, "and it is the job that kept crashing");
    assert_eq!(
        dead[0].attempts, 3,
        "the sweep does not spend a fourth attempt on a budget of three"
    );
    assert_eq!(
        dead[0].last_error.as_deref(),
        Some(LEASE_LAPSED_WITH_NO_ATTEMPTS_LEFT),
        "and it says why, in the words every backend uses for this one event — an \
         operator reading two backends must not see one incident worded two ways"
    );
}

#[tokio::test]
async fn a_lapsed_lease_with_budget_left_is_handed_back_and_not_buried() {
    // The other side of the same statement, because a sweep that is one comparison
    // too eager turns every slow handler into a dead job. `max_attempts = 3` with
    // one attempt spent must come back, not die.
    let queue = live!("jobs_lapsed_with_budget");
    queue
        .enqueue(NewJob::new("slow", b"x".to_vec(), acme()).max_attempts(3))
        .await
        .expect("enqueue");

    let first = queue.claim(&["slow"], 1, SHORT_LEASE).await.expect("claim");
    assert_eq!(first[0].attempt(), 1);
    tokio::time::sleep(SHORT_LEASE + Duration::from_millis(200)).await;

    let second = queue.claim(&["slow"], 1, SHORT_LEASE).await.expect("claim");
    assert_eq!(
        second.len(),
        1,
        "two attempts of three are left, so the lapsed lease hands the job back"
    );
    assert_eq!(second[0].attempt(), 2);
    assert!(
        queue
            .list_dead(&acme(), DEFAULT_DEAD_PAGE)
            .await
            .expect("list_dead")
            .is_empty(),
        "and nothing was buried on the way"
    );
}

#[tokio::test]
async fn a_live_lease_is_never_swept_however_many_attempts_are_spent() {
    // The sweep keys on `lease_expires_at <= now` as well as the budget. A sweep
    // that forgot the lease would kill the job a worker is holding RIGHT NOW,
    // which is worse than the defect it fixes: the handler finishes, acks, and the
    // ack is refused because somebody declared the job dead underneath it.
    let queue = live!("jobs_live_lease_not_swept");
    queue
        .enqueue(NewJob::new("held", b"x".to_vec(), acme()).max_attempts(1))
        .await
        .expect("enqueue");

    let held = queue.claim(&["held"], 1, LONG_LEASE).await.expect("claim");
    assert_eq!(held[0].attempt(), 1, "the budget of one is now spent");
    assert!(held[0].is_final_attempt(), "and this is the final attempt");

    // A claim by somebody else runs the sweep. The held job must survive it.
    let other_worker = queue.claim(&["held"], 1, LONG_LEASE).await.expect("claim");
    assert!(other_worker.is_empty(), "the live lease still hides it");
    assert!(
        queue
            .list_dead(&acme(), DEFAULT_DEAD_PAGE)
            .await
            .expect("list_dead")
            .is_empty(),
        "a job whose lease is live is not dead, whatever its attempt count says"
    );

    assert!(
        queue.ack(&held[0]).await.expect("ack"),
        "and the worker that holds it can still record the work"
    );
}

#[tokio::test]
async fn a_live_lease_hides_the_job_from_every_other_worker() {
    let queue = live!("jobs_live_lease");
    queue
        .enqueue(NewJob::new("slow", b"x".to_vec(), acme()))
        .await
        .expect("enqueue");

    let held = queue.claim(&["slow"], 10, LONG_LEASE).await.expect("claim");
    assert_eq!(held.len(), 1);
    let again = queue.claim(&["slow"], 10, LONG_LEASE).await.expect("claim");
    assert!(
        again.is_empty(),
        "an in-flight job whose lease still holds is not due: {} were handed out twice",
        again.len()
    );
}

#[tokio::test]
async fn a_worker_that_lost_its_lease_cannot_record_the_work() {
    let queue = live!("jobs_fencing");
    queue
        .enqueue(NewJob::new("fenced", b"x".to_vec(), acme()))
        .await
        .expect("enqueue");

    let stalled = queue
        .claim(&["fenced"], 1, SHORT_LEASE)
        .await
        .expect("claim");
    let stalled = stalled.into_iter().next().expect("one job");
    tokio::time::sleep(SHORT_LEASE + Duration::from_millis(200)).await;
    let current = queue
        .claim(&["fenced"], 1, LONG_LEASE)
        .await
        .expect("claim");
    let current = current.into_iter().next().expect("the orphan came back");
    assert_eq!(current.id(), stalled.id(), "the same row, re-leased");
    assert_ne!(
        current.claim().get(),
        stalled.claim().get(),
        "with a fresh token; a reused token is no fence at all"
    );

    assert!(
        !queue.ack(&stalled).await.expect("ack"),
        "the stalled worker's ack must not mark done a job somebody else is running"
    );
    assert!(
        !queue.retry(&stalled, Duration::ZERO).await.expect("retry"),
        "nor reset it"
    );
    assert!(
        !queue.fail(&stalled, "too late").await.expect("fail"),
        "nor kill it"
    );
    assert!(
        queue.ack(&current).await.expect("ack"),
        "while the worker that does hold the lease records its work"
    );
}

#[tokio::test]
async fn retry_hands_the_job_back_and_the_same_worker_cannot_then_ack_it() {
    let queue = live!("jobs_retry_releases");
    queue
        .enqueue(NewJob::new("flaky", b"x".to_vec(), acme()))
        .await
        .expect("enqueue");
    let job = queue.claim(&["flaky"], 1, LONG_LEASE).await.expect("claim");
    let job = job.into_iter().next().expect("one job");

    assert!(
        queue.retry(&job, Duration::ZERO).await.expect("retry"),
        "the holder of the claim may hand the job back"
    );
    assert!(
        !queue.ack(&job).await.expect("ack"),
        "and may not then also ack it: retry released the claim to UNCLAIMED"
    );

    let again = queue.claim(&["flaky"], 1, LONG_LEASE).await.expect("claim");
    assert_eq!(again.len(), 1, "it is due again, immediately");
    assert_eq!(
        again[0].attempt(),
        2,
        "retry does not touch the attempt — it was spent at the first claim and is \
         spent again at this one"
    );
}

#[tokio::test]
async fn a_retry_with_a_delay_is_not_due_until_the_delay_has_passed() {
    let queue = live!("jobs_retry_delay");
    queue
        .enqueue(NewJob::new("backoff", b"x".to_vec(), acme()))
        .await
        .expect("enqueue");
    let job = queue
        .claim(&["backoff"], 1, LONG_LEASE)
        .await
        .expect("claim")
        .remove(0);
    assert!(queue
        .retry(&job, Duration::from_secs(3600))
        .await
        .expect("retry"));

    let now = queue
        .claim(&["backoff"], 1, LONG_LEASE)
        .await
        .expect("claim");
    assert!(
        now.is_empty(),
        "a job due in an hour is not due now; a backoff that claims immediately is \
         no backoff"
    );
    let counts = queue.counts(&acme()).await.expect("counts");
    assert_eq!(counts.get("pending"), Some(&1), "it is waiting, not lost");
}

#[tokio::test]
async fn a_job_scheduled_for_later_is_not_claimed_yet() {
    let queue = live!("jobs_not_due");
    queue
        .enqueue(
            NewJob::new("later", b"x".to_vec(), acme())
                .run_at(SystemTime::now() + Duration::from_secs(3600)),
        )
        .await
        .expect("enqueue");
    let claimed = queue
        .claim(&["later"], 10, LONG_LEASE)
        .await
        .expect("claim");
    assert!(claimed.is_empty(), "run_at is honoured, not decoration");
}

#[tokio::test]
async fn a_worker_claims_only_the_kinds_it_can_run() {
    let queue = live!("jobs_kinds");
    queue
        .enqueue(NewJob::new("mine", b"x".to_vec(), acme()))
        .await
        .expect("enqueue");
    queue
        .enqueue(NewJob::new("somebody.elses", b"x".to_vec(), acme()))
        .await
        .expect("enqueue");

    let claimed = queue.claim(&["mine"], 10, LONG_LEASE).await.expect("claim");
    assert_eq!(claimed.len(), 1, "one kind asked for, one job leased");
    assert_eq!(
        claimed[0].kind(),
        "mine",
        "a worker that leases a kind it has no handler for holds the job for a \
         lease and then hands it back unrun"
    );
}

#[tokio::test]
async fn a_worker_with_no_handlers_claims_nothing_and_is_not_an_error() {
    let queue = live!("jobs_no_kinds");
    queue
        .enqueue(NewJob::new("anything", b"x".to_vec(), acme()))
        .await
        .expect("enqueue");
    let claimed = queue.claim(&[], 10, LONG_LEASE).await.expect("claim");
    assert!(
        claimed.is_empty(),
        "it idles rather than claiming work it cannot run"
    );
}

#[tokio::test]
async fn the_arguments_every_backend_must_refuse_are_refused_here_too() {
    let queue = live!("jobs_arguments");
    assert!(
        matches!(
            queue.claim(&["x"], 0, LONG_LEASE).await,
            Err(JobError::EmptyBatch)
        ),
        "a zero limit is EmptyBatch, as the port's own helper says"
    );
    assert!(
        matches!(
            queue.claim(&["x"], 1, Duration::ZERO).await,
            Err(JobError::ZeroLease)
        ),
        "a zero lease is ZeroLease: a job leased for no time is claimable by the \
         next worker before this one has read it"
    );
    assert!(
        matches!(
            queue
                .enqueue(NewJob::new("   ", b"x".to_vec(), acme()))
                .await,
            Err(JobError::MissingKind)
        ),
        "and a blank kind is MissingKind, before a row is written that no handler \
         will ever match"
    );
}

#[tokio::test]
async fn one_idempotency_key_is_one_job() {
    let queue = live!("jobs_idempotency");
    let first = queue
        .enqueue(NewJob::new("charge", b"inv-1".to_vec(), acme()).idempotency_key("invoice-1"))
        .await
        .expect("enqueue");
    let second = queue
        .enqueue(
            NewJob::new("charge", b"inv-1-again".to_vec(), acme()).idempotency_key("invoice-1"),
        )
        .await
        .expect("enqueue");

    assert!(matches!(first, Enqueued::Accepted(_)));
    assert!(
        matches!(second, Enqueued::Duplicate(_)),
        "the second call reports Duplicate rather than writing a second charge"
    );
    assert_eq!(
        second.id(),
        first.id(),
        "and reports the id of the job that is actually queued, so a caller that \
         stores the id stores a row that exists"
    );
    let claimed = queue
        .claim(&["charge"], 10, LONG_LEASE)
        .await
        .expect("claim");
    assert_eq!(claimed.len(), 1, "one row, not two");
    assert_eq!(
        claimed[0].payload(),
        b"inv-1",
        "and it is the first caller's payload; the duplicate wrote nothing"
    );
}

#[tokio::test]
async fn two_callers_racing_on_one_key_still_produce_one_job() {
    let queue = live!("jobs_idempotency_race");
    // The reason the key is a unique index and not a read-then-write: here both
    // callers would read "absent" and both insert.
    let left = queue.clone();
    let right = queue.clone();
    let (a, b) = tokio::join!(
        tokio::spawn(async move {
            left.enqueue(NewJob::new("charge", b"a".to_vec(), acme()).idempotency_key("k"))
                .await
        }),
        tokio::spawn(async move {
            right
                .enqueue(NewJob::new("charge", b"b".to_vec(), acme()).idempotency_key("k"))
                .await
        }),
    );
    let a = a.expect("task").expect("enqueue");
    let b = b.expect("task").expect("enqueue");
    assert_eq!(a.id(), b.id(), "both callers end up pointing at one job");
    assert_eq!(
        usize::from(a.is_new()) + usize::from(b.is_new()),
        1,
        "and exactly one of them was told it was the one that queued it"
    );

    let claimed = queue
        .claim(&["charge"], 10, LONG_LEASE)
        .await
        .expect("claim");
    assert_eq!(claimed.len(), 1, "one row in the table, whoever won");
}

#[tokio::test]
async fn the_same_key_in_two_tenants_is_two_jobs() {
    let queue = live!("jobs_key_per_tenant");
    let mine = queue
        .enqueue(NewJob::new("charge", b"x".to_vec(), acme()).idempotency_key("invoice-1"))
        .await
        .expect("enqueue");
    let theirs = queue
        .enqueue(NewJob::new("charge", b"x".to_vec(), other()).idempotency_key("invoice-1"))
        .await
        .expect("enqueue");
    assert!(
        matches!(theirs, Enqueued::Accepted(_)),
        "one tenant's invoice-1 must not swallow another's: {mine:?} vs {theirs:?}"
    );
    assert_ne!(mine.id(), theirs.id());
    let claimed = queue
        .claim(&["charge"], 10, LONG_LEASE)
        .await
        .expect("claim");
    assert_eq!(claimed.len(), 2, "two tenants, two jobs");
}

#[tokio::test]
async fn a_dead_job_is_readable_without_its_payload() {
    let queue = live!("jobs_dead_listing");
    queue
        .enqueue(NewJob::new("poison", b"secret-payload".to_vec(), acme()).max_attempts(1))
        .await
        .expect("enqueue");
    let job = queue
        .claim(&["poison"], 1, LONG_LEASE)
        .await
        .expect("claim")
        .remove(0);
    assert!(
        job.is_final_attempt(),
        "a budget of one is spent at the first claim"
    );
    assert!(queue
        .fail(&job, "the handler panicked")
        .await
        .expect("fail"));

    let dead = queue.list_dead(&acme(), 0).await.expect("list_dead");
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].id, job.id());
    assert_eq!(dead[0].kind, "poison");
    assert_eq!(dead[0].scope, acme());
    assert_eq!(dead[0].attempts, 1, "the attempts it spent");
    assert_eq!(dead[0].max_attempts, 1, "out of the budget it had");
    assert_eq!(
        dead[0].payload_len,
        b"secret-payload".len(),
        "the size is what the listing carries"
    );
    assert_eq!(dead[0].last_error.as_deref(), Some("the handler panicked"));
    assert!(
        dead[0].failed_at > SystemTime::UNIX_EPOCH,
        "and when it gave up, not the epoch this backend falls back to"
    );

    assert!(
        queue
            .claim(&["poison"], 10, LONG_LEASE)
            .await
            .expect("claim")
            .is_empty(),
        "a dead job is never claimable again by a worker"
    );
}

#[tokio::test]
async fn a_dead_payload_is_a_separate_request_and_stops_at_the_tenant() {
    let queue = live!("jobs_dead_payload");
    queue
        .enqueue(NewJob::new("poison", b"acme-secret".to_vec(), acme()).max_attempts(1))
        .await
        .expect("enqueue");
    let job = queue
        .claim(&["poison"], 1, LONG_LEASE)
        .await
        .expect("claim")
        .remove(0);
    assert!(queue.fail(&job, "boom").await.expect("fail"));

    assert_eq!(
        queue
            .dead_payload(&acme(), job.id())
            .await
            .expect("dead_payload")
            .as_deref(),
        Some(&b"acme-secret"[..]),
        "its own tenant reads it"
    );
    assert_eq!(
        queue
            .dead_payload(&other(), job.id())
            .await
            .expect("dead_payload"),
        None,
        "and another tenant holding the id reads nothing — the scope is in the \
         WHERE, not compared after the row is already in this process"
    );
    assert_eq!(
        queue.list_dead(&other(), 0).await.expect("list_dead").len(),
        0,
        "nor does it appear in that tenant's listing"
    );
}

#[tokio::test]
async fn a_replay_is_the_same_job_running_again_with_a_fresh_budget() {
    let queue = live!("jobs_replay");
    queue
        .enqueue(
            NewJob::new("poison", b"x".to_vec(), acme())
                .max_attempts(1)
                .idempotency_key("once"),
        )
        .await
        .expect("enqueue");
    let job = queue
        .claim(&["poison"], 1, LONG_LEASE)
        .await
        .expect("claim")
        .remove(0);
    assert!(queue.fail(&job, "boom").await.expect("fail"));

    assert!(
        queue.replay(&acme(), job.id()).await.expect("replay"),
        "the operator's replay is the call that revived it"
    );
    assert!(
        !queue.replay(&acme(), job.id()).await.expect("replay"),
        "and a second replay changes nothing, so replaying twice is not two runs"
    );

    let again = queue
        .claim(&["poison"], 10, LONG_LEASE)
        .await
        .expect("claim");
    assert_eq!(again.len(), 1, "it is due now");
    assert_eq!(
        again[0].id(),
        job.id(),
        "the id does not change on a replay"
    );
    assert_eq!(
        again[0].attempt(),
        1,
        "with its budget reset: a replay that kept a spent budget would die on its \
         first try with no attempt to show for it"
    );
    assert!(
        queue
            .list_dead(&acme(), 0)
            .await
            .expect("list_dead")
            .is_empty(),
        "and it has left the dead letter"
    );
}

#[tokio::test]
async fn another_tenant_cannot_replay_or_purge_what_is_not_theirs() {
    let queue = live!("jobs_dead_scoping");
    queue
        .enqueue(NewJob::new("poison", b"x".to_vec(), acme()).max_attempts(1))
        .await
        .expect("enqueue");
    let job = queue
        .claim(&["poison"], 1, LONG_LEASE)
        .await
        .expect("claim")
        .remove(0);
    assert!(queue.fail(&job, "boom").await.expect("fail"));

    assert!(
        !queue.replay(&other(), job.id()).await.expect("replay"),
        "a replay under the wrong tenant revives nothing"
    );
    assert!(
        !queue.purge(&other(), job.id()).await.expect("purge"),
        "and a purge under the wrong tenant destroys nothing"
    );
    assert_eq!(
        queue.list_dead(&acme(), 0).await.expect("list_dead").len(),
        1,
        "the job is still there, dead, for its own tenant to decide about"
    );
}

#[tokio::test]
async fn a_purge_destroys_dead_work_and_only_dead_work() {
    let queue = live!("jobs_purge");
    let live_id = queue
        .enqueue(NewJob::new("ordinary", b"x".to_vec(), acme()))
        .await
        .expect("enqueue")
        .id();
    queue
        .enqueue(NewJob::new("poison", b"x".to_vec(), acme()).max_attempts(1))
        .await
        .expect("enqueue");
    let job = queue
        .claim(&["poison"], 1, LONG_LEASE)
        .await
        .expect("claim")
        .remove(0);
    assert!(queue.fail(&job, "boom").await.expect("fail"));

    assert!(
        !queue.purge(&acme(), live_id).await.expect("purge"),
        "a pending job is not poison work nobody will fix"
    );
    assert_eq!(
        queue
            .claim(&["ordinary"], 10, LONG_LEASE)
            .await
            .expect("claim")
            .len(),
        1,
        "and it is still there to be run"
    );

    assert!(queue.purge(&acme(), job.id()).await.expect("purge"));
    assert!(
        queue
            .list_dead(&acme(), 0)
            .await
            .expect("list_dead")
            .is_empty(),
        "the dead one is gone for good"
    );
    assert_eq!(
        queue
            .dead_payload(&acme(), job.id())
            .await
            .expect("payload"),
        None,
        "payload included: this is the only operation here that destroys evidence"
    );
    assert!(
        !queue.purge(&acme(), job.id()).await.expect("purge"),
        "and purging it again deletes nothing"
    );
}

#[tokio::test]
async fn the_dead_page_is_the_ports_arithmetic_and_not_this_backends() {
    let queue = live!("jobs_dead_page");
    for n in 0..3 {
        queue
            .enqueue(NewJob::new("poison", format!("n={n}"), acme()).max_attempts(1))
            .await
            .expect("enqueue");
        let job = queue
            .claim(&["poison"], 1, LONG_LEASE)
            .await
            .expect("claim")
            .remove(0);
        assert!(queue.fail(&job, &format!("boom {n}")).await.expect("fail"));
    }

    assert_eq!(
        queue.list_dead(&acme(), 2).await.expect("list_dead").len(),
        2,
        "a limit is a limit"
    );
    // The premise of the next assertion: three rows fit in the default page.
    const { assert!(DEFAULT_DEAD_PAGE >= 3) };
    assert_eq!(
        queue.list_dead(&acme(), 0).await.expect("list_dead").len(),
        3,
        "and zero means the port's default page, not zero rows"
    );
}

#[tokio::test]
async fn the_counts_are_what_an_operator_would_see() {
    let queue = live!("jobs_counts");
    for n in 0..4 {
        queue
            .enqueue(NewJob::new("mixed", format!("n={n}"), acme()).max_attempts(1))
            .await
            .expect("enqueue");
    }
    let mut claimed = queue.claim(&["mixed"], 3, LONG_LEASE).await.expect("claim");
    let dead = claimed.pop().expect("three");
    let done = claimed.pop().expect("two");
    assert!(queue.fail(&dead, "boom").await.expect("fail"));
    assert!(queue.ack(&done).await.expect("ack"));

    let counts = queue.counts(&acme()).await.expect("counts");
    assert_eq!(counts.get("pending"), Some(&1), "one never claimed");
    assert_eq!(counts.get("in_flight"), Some(&1), "one still leased");
    assert_eq!(counts.get("done"), Some(&1));
    assert_eq!(counts.get("dead"), Some(&1));
    assert_eq!(
        queue.counts(&other()).await.expect("counts").len(),
        0,
        "and another tenant's dashboard is empty, not this one's"
    );
}

#[tokio::test]
async fn a_global_job_and_a_tenant_job_do_not_mix() {
    let queue = live!("jobs_global_scope");
    queue
        .enqueue(NewJob::new("sweep", b"x".to_vec(), Scope::Global))
        .await
        .expect("enqueue");
    queue
        .enqueue(NewJob::new("sweep", b"x".to_vec(), acme()))
        .await
        .expect("enqueue");

    let claimed = queue
        .claim(&["sweep"], 10, LONG_LEASE)
        .await
        .expect("claim");
    assert_eq!(claimed.len(), 2, "a worker claims across scopes");
    let scopes: Vec<_> = claimed.iter().map(seiva::jobs::LeasedJob::scope).collect();
    assert!(
        scopes.contains(&&Scope::Global),
        "and the global one comes back as Global, not as a tenant called \"global\""
    );
    assert!(scopes.contains(&&acme()), "beside the tenant's own");

    assert_eq!(
        queue
            .counts(&Scope::Global)
            .await
            .expect("counts")
            .get("in_flight"),
        Some(&1),
        "and the two are counted apart"
    );
}

#[tokio::test]
async fn a_queue_behind_an_arc_is_a_queue() {
    let queue = live!("jobs_arc");
    // The composition root holds `Arc<dyn JobQueue>`; if this does not compile and
    // run, every product has to deref at the call site.
    let shared: Arc<dyn JobQueue> = Arc::new(queue.clone());
    shared
        .enqueue(NewJob::new("via.arc", b"x".to_vec(), acme()))
        .await
        .expect("enqueue");
    let claimed = shared
        .claim(&["via.arc"], 1, LONG_LEASE)
        .await
        .expect("claim");
    assert_eq!(claimed.len(), 1);
    assert!(shared.ack(&claimed[0]).await.expect("ack"));

    let admin: Arc<dyn DeadLetterQueue> = Arc::new(queue);
    assert!(admin
        .list_dead(&acme(), 0)
        .await
        .expect("list_dead")
        .is_empty());
}

#[tokio::test]
async fn a_table_name_that_is_not_an_identifier_is_refused_before_it_reaches_sql() {
    // No server needed: this is the one thing in the crate that reaches SQL by
    // interpolation, so it is checked once, at construction.
    for bad in [
        "",
        "1jobs",
        "jobs; DROP TABLE users",
        "jobs\"",
        "jobs--",
        "pg_catalog.jobs",
    ] {
        assert!(
            PgJobsConfig::new().with_table(bad).is_err(),
            "{bad:?} must not become part of a statement"
        );
    }
    assert_eq!(
        PgJobsConfig::new()
            .with_table("hr_jobs_2")
            .expect("a bare identifier")
            .table(),
        "hr_jobs_2"
    );
    assert_eq!(
        PgJobsConfig::new().table(),
        "seiva_jobs",
        "the default table"
    );
}

// ---------------------------------------------------------------------------
// Three invariants only the in-memory double held.
//
// Measured 2026-12-21: this file and the `jobs_*` tests of `seiva` share **zero**
// test names — forty-one against the double, twenty-six here, two suites written
// by hand for the same two ports. Most of the overlap is real under different
// wording, and the three below were not covered at all on this side. Reading the
// SQL says each of them holds today; nothing on this side would say so if the SQL
// changed, and the backend that runs in production is this one.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_global_scope_is_not_a_master_key_here_either() {
    // `Scope::Global` is a scope, not an administrator. A product that wants a
    // cross-tenant view builds it deliberately, tenant by tenant. The double has
    // held this since it was written; this backend is the one an operator's
    // console actually reads, and it was never asked.
    let queue = live!("jobs_global_not_master");
    queue
        .enqueue(NewJob::new("secret", b"acme's work".to_vec(), acme()).max_attempts(1))
        .await
        .expect("enqueue");
    let claimed = queue
        .claim(&["secret"], 1, LONG_LEASE)
        .await
        .expect("claim");
    assert!(
        queue
            .fail(&claimed[0], "so there is a dead row to try to read")
            .await
            .expect("fail"),
        "the fixture needs one dead job"
    );

    assert_eq!(
        queue
            .list_dead(&acme(), DEFAULT_DEAD_PAGE)
            .await
            .expect("list_dead")
            .len(),
        1,
        "the tenant that owns it sees it"
    );
    assert!(
        queue
            .list_dead(&Scope::Global, DEFAULT_DEAD_PAGE)
            .await
            .expect("list_dead")
            .is_empty(),
        "and the platform scope sees platform work, not everybody's"
    );
}

#[tokio::test]
async fn a_job_that_is_not_dead_cannot_be_replayed() {
    // `replay` carries `AND status = 'dead'`. Without it this is an UPDATE by id
    // that would reset a job somebody is holding right now — attempt back to zero,
    // claim token back to zero, which also un-fences the worker's ack.
    let queue = live!("jobs_replay_only_dead");
    let pending = queue
        .enqueue(NewJob::new("quiet", b"x".to_vec(), acme()))
        .await
        .expect("enqueue")
        .id();
    assert!(
        !queue.replay(&acme(), pending).await.expect("replay"),
        "a pending job is not dead work to replay"
    );

    let claimed = queue.claim(&["quiet"], 1, LONG_LEASE).await.expect("claim");
    assert!(
        !queue
            .replay(&acme(), claimed[0].id())
            .await
            .expect("replay"),
        "nor is a job a worker is holding"
    );
    assert!(
        queue.ack(&claimed[0]).await.expect("ack"),
        "and the holder's claim survived the attempt, token and all"
    );
    assert!(
        !queue.replay(&acme(), pending).await.expect("replay"),
        "nor is a job that finished"
    );
}

#[tokio::test]
async fn replaying_twice_does_not_produce_two_runs() {
    // The second replay has nothing to do: the first one took the row out of
    // `dead`. An operator who clicks twice — or two operators who both click —
    // must not get the work done twice, and the report of `false` is how the
    // surface knows to say "already replayed" rather than "replayed".
    let queue = live!("jobs_replay_twice");
    queue
        .enqueue(NewJob::new("twice", b"x".to_vec(), acme()).max_attempts(1))
        .await
        .expect("enqueue");
    let claimed = queue.claim(&["twice"], 1, LONG_LEASE).await.expect("claim");
    let id = claimed[0].id();
    assert!(queue.fail(&claimed[0], "dead").await.expect("fail"));

    assert!(
        queue.replay(&acme(), id).await.expect("replay"),
        "the first replay is the one that does something"
    );
    assert!(
        !queue.replay(&acme(), id).await.expect("replay"),
        "and the second reports that there was nothing to do"
    );

    // One run, not two: exactly one job is due, and it is that one.
    let due = queue
        .claim(&["twice"], 10, LONG_LEASE)
        .await
        .expect("claim");
    assert_eq!(due.len(), 1, "two replays did not become two jobs");
    assert_eq!(due[0].id(), id);
    assert_eq!(due[0].attempt(), 1, "the replay reset the budget, once");
}

#[tokio::test]
async fn a_renewed_lease_keeps_the_job_and_a_stale_or_finished_one_cannot_be_renewed() {
    let queue = live!("jobs_renew");
    queue
        .enqueue(NewJob::new("slow", b"x".to_vec(), acme()))
        .await
        .expect("enqueue");
    let claim = |lease| {
        let queue = &queue;
        async move { queue.claim(&["slow"], 1, lease).await.expect("claim") }
    };
    let first = claim(SHORT_LEASE).await.remove(0);
    assert!(queue.renew(&first, SHORT_LEASE * 4).await.expect("renew"));
    tokio::time::sleep(SHORT_LEASE * 2).await;
    assert!(claim(LONG_LEASE).await.is_empty(), "the lease was extended");

    tokio::time::sleep(SHORT_LEASE * 3).await;
    let second = claim(LONG_LEASE).await.remove(0);
    let stale = queue.renew(&first, LONG_LEASE).await.expect("renew");
    assert!(!stale, "another worker holds it");
    assert!(queue.ack(&second).await.expect("ack"));
    let finished = queue.renew(&second, LONG_LEASE).await.expect("renew");
    assert!(!finished, "a finished job is nobody's");
}

#[tokio::test]
async fn every_instant_the_queue_writes_or_compares_is_the_databases() {
    // The database runs an hour ahead of this process: a function of that name in a schema
    // searched before `pg_catalog`. A queue that read the worker's clock would stamp the
    // hour before, and two workers would then judge one lease by two clocks.
    const AHEAD: Duration = Duration::from_secs(3600);
    let table = "jobs_one_clock";
    let queue = live!(table);
    let ahead = |instant: SystemTime, extra: Duration| {
        let expected = SystemTime::now() + AHEAD + extra;
        let off = instant
            .duration_since(expected)
            .unwrap_or_else(|earlier| earlier.duration());
        assert!(off < Duration::from_secs(30), "{off:?} from the database");
    };
    sqlx::raw_sql(
        "CREATE SCHEMA IF NOT EXISTS jobs_skew;
         CREATE OR REPLACE FUNCTION jobs_skew.statement_timestamp() RETURNS timestamptz
         LANGUAGE sql STABLE AS
         $$ SELECT pg_catalog.statement_timestamp() + interval '1 hour' $$",
    )
    .execute(queue.pool())
    .await
    .expect("the skewed clock");
    let options = (*queue.pool().connect_options())
        .clone()
        .options([("search_path", "jobs_skew,pg_catalog,public")]);
    let pool = PgPool::connect_with(options).await.expect("connecting");
    let queue = PgJobQueue::new(pool, PgJobsConfig::new().with_table(table).expect("table"));
    let run_at = || async {
        let sql = format!("SELECT run_at FROM {table}");
        sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(sqlx::AssertSqlSafe(sql))
            .fetch_one(queue.pool())
            .await
            .expect("run_at")
            .into()
    };
    let claim = || async {
        let mut jobs = queue.claim(&["k"], 1, LONG_LEASE).await.expect("claim");
        assert_eq!(jobs.len(), 1, "a job due by the database's clock is due");
        jobs.remove(0)
    };

    queue
        .enqueue(NewJob::new("k", b"x".to_vec(), acme()))
        .await
        .expect("enqueue");
    ahead(run_at().await, Duration::ZERO);
    let job = claim().await;
    ahead(job.lease_expires_at(), LONG_LEASE);
    let again = queue.claim(&["k"], 1, LONG_LEASE).await.expect("claim");
    assert!(
        again.is_empty(),
        "the lease holds by the clock it was set by"
    );

    // A longest possible lease is a long one, not an overflow.
    assert!(queue.renew(&job, Duration::MAX).await.expect("renew"));
    assert!(queue.renew(&job, LONG_LEASE).await.expect("renew"));
    assert!(queue.retry(&job, Duration::ZERO).await.expect("retry"));
    ahead(run_at().await, Duration::ZERO);

    let job = claim().await;
    assert!(queue.fail(&job, "no").await.expect("fail"));
    let dead = queue.list_dead(&acme(), DEFAULT_DEAD_PAGE).await.unwrap();
    ahead(dead[0].failed_at, Duration::ZERO);
    assert!(queue.replay(&acme(), dead[0].id).await.expect("replay"));
    ahead(run_at().await, Duration::ZERO);
}

/// Runs `work` in a unit of work of the queue's pool, and ends it as `keep` says.
async fn in_a_unit_of_work(queue: &PgJobQueue, new: NewJob, keep: bool) -> Enqueued {
    let mut enqueued = None;
    let done: Result<(), seiva_core::ports::BoxError> = SqlxUnitOfWork::new(queue.pool().clone())
        .transaction(acme(), || async {
            enqueued = Some(queue.enqueue(new).await?);
            // Another worker does not see it before the commit.
            assert!(claim_kinds(queue, 10).await.is_empty());
            if keep {
                Ok(())
            } else {
                Err("the write was refused".into())
            }
        })
        .await;
    assert_eq!(done.is_ok(), keep, "{done:?}");
    enqueued.expect("enqueued")
}

/// Claims on a connection of its own, as a worker does, and says whose each job is.
async fn claim_kinds(queue: &PgJobQueue, limit: usize) -> Vec<Scope> {
    let claimed = queue.claim(&["k"], limit, LONG_LEASE).await.expect("claim");
    claimed.iter().map(|job| job.scope().clone()).collect()
}

fn job(scope: Scope) -> NewJob {
    NewJob::new("k", Vec::new(), scope)
}

#[tokio::test]
async fn a_job_is_owed_if_and_only_if_the_change_commits() {
    let queue = live!("jobs_in_tx");
    in_a_unit_of_work(&queue, job(acme()), false).await;
    let keyed = || job(acme()).idempotency_key("once");
    in_a_unit_of_work(&queue, keyed(), false).await;
    assert!(claim_kinds(&queue, 10).await.is_empty(), "rolled back");

    // The key of a job that was rolled back is free.
    let kept = in_a_unit_of_work(&queue, keyed(), true).await;
    assert!(matches!(kept, Enqueued::Accepted(_)));
    assert_eq!(claim_kinds(&queue, 10).await, [acme()]);
    let again = in_a_unit_of_work(&queue, keyed(), true).await;
    assert_eq!(again, Enqueued::Duplicate(kept.id()));
}

/// The transaction of another database, or of another pool, is not the queue's.
#[tokio::test]
async fn a_unit_of_work_of_another_pool_is_not_joined() {
    let queue = live!("jobs_other_pool");
    let dsn = std::env::var("SEIVA_JOBS_TEST_DSN").expect("checked above");
    let elsewhere = PgPool::connect(&dsn).await.expect("connect");
    let done: Result<(), seiva_core::ports::BoxError> = SqlxUnitOfWork::new(elsewhere)
        .transaction(acme(), || async {
            queue.enqueue(job(acme())).await?;
            Err("refused".into())
        })
        .await;
    done.expect_err("refused");
    assert_eq!(claim_kinds(&queue, 10).await, [acme()]);
}

/// The closure has the transaction, so an enqueue in it could only wait for itself.
#[tokio::test]
async fn an_enqueue_while_the_transaction_is_in_use_is_an_error_and_not_a_hang() {
    let queue = live!("jobs_reentry");
    let uow = SqlxUnitOfWork::new(queue.pool().clone());
    let done = uow.transaction(acme(), || async {
        let inside = queue.clone();
        let refused = with_current_tx(move |_tx| {
            Box::pin(async move { Ok(inside.enqueue(job(acme())).await) })
        });
        let refused = refused.await?.expect_err("the transaction is in use");
        assert!(refused.to_string().contains("is lent"), "{refused}");
        // After the closure it works, and so do two at once.
        let (a, b) = tokio::join!(queue.enqueue(job(acme())), queue.enqueue(job(acme())));
        a.and(b)?;
        Ok::<_, seiva_core::ports::BoxError>(())
    });
    let done = tokio::time::timeout(Duration::from_secs(20), done).await;
    done.expect("it does not hang").expect("commit");
    assert_eq!(claim_kinds(&queue, 10).await.len(), 2);
}

/// A replica that starts while a unit of work has enqueued.
#[tokio::test]
async fn migrating_again_does_not_wait_for_an_open_enqueue() {
    // With this name, PostgreSQL cuts the names of the indexes.
    let queue = live!("Jobs_migrate_open_with_a_name_as_long_as_a_table_can_have");
    let done: Result<(), seiva_core::ports::BoxError> = SqlxUnitOfWork::new(queue.pool().clone())
        .transaction(acme(), || async {
            queue.enqueue(job(acme())).await?;
            tokio::time::timeout(Duration::from_secs(3), queue.migrate())
                .await
                .expect("migrate does not wait")?;
            Ok(())
        })
        .await;
    done.expect("commit");
}

/// The grants and the policy of `docs/topics/durable-jobs.md`.
#[tokio::test]
async fn a_confined_role_enqueues_for_its_tenant_and_reads_no_payload() {
    let table = "jobs_confined";
    let queue = live!(table);
    let role = "seiva_jobs_test";
    ensure_role(queue.pool(), role).await.expect("role");
    let run = |sql: String| {
        let pool = queue.pool().clone();
        async move { sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await }
    };
    for sql in [
        format!("GRANT INSERT, SELECT (id, scope, idempotency_key) ON {table} TO {role}"),
        format!("ALTER TABLE {table} ENABLE ROW LEVEL SECURITY"),
        format!(
            "CREATE POLICY {table}_tenant ON {table} TO {role} \
             USING (scope = 'tenant:' || current_setting('app.tenant_id', true)) \
             WITH CHECK (scope = 'tenant:' || current_setting('app.tenant_id', true))"
        ),
    ] {
        run(sql).await.expect("set up");
    }
    queue.enqueue(job(other())).await.expect("another tenant");

    let config = RlsConfig::new().role(role);
    let uow = RlsUnitOfWork::new(queue.pool().clone(), config).expect("a role");
    let keyed = || job(acme()).idempotency_key("once");
    let done: Result<(), seiva_core::ports::BoxError> = uow
        .transaction(acme(), || async {
            queue.enqueue(job(acme())).await?;
            let first = queue.enqueue(keyed()).await?;
            assert_eq!(
                queue.enqueue(keyed()).await?,
                Enqueued::Duplicate(first.id())
            );
            let seen = with_current_tx(|tx| {
                Box::pin(async move {
                    let count = sqlx::query_scalar("SELECT count(id) FROM jobs_confined");
                    let count: i64 = count.fetch_one(&mut **tx).await?;
                    Ok(count)
                })
            });
            assert_eq!(seen.await?, 2, "the other tenant's job is not seen");
            Ok(())
        })
        .await;
    done.expect("commit");

    let done: Result<(), seiva_core::ports::BoxError> = uow
        .transaction(acme(), || async {
            queue.enqueue(job(other())).await?;
            Ok(())
        })
        .await;
    done.expect_err("a job in another tenant's name");
    let done: Result<(), seiva_core::ports::BoxError> = uow
        .transaction(acme(), || async {
            with_current_tx(|tx| {
                Box::pin(async move {
                    let read = sqlx::query("SELECT payload FROM jobs_confined");
                    read.execute(&mut **tx).await?;
                    Ok(())
                })
            })
            .await
        })
        .await;
    done.expect_err("the payload is not granted");
    // The worker, which owns the table, claims them all.
    assert_eq!(claim_kinds(&queue, 10).await.len(), 3);
}

/// `atomic` in a transaction of `seiva::orm` is a savepoint.
#[cfg(feature = "orm")]
#[tokio::test]
async fn a_job_goes_with_the_savepoint_it_was_enqueued_in() {
    use seiva::orm::{atomic, Database, Error};
    let queue = live!("jobs_savepoint");
    let work = atomic(|| async {
        queue.enqueue(job(acme())).await.expect("kept");
        let undone: Result<(), Error> = atomic(|| async {
            queue.enqueue(job(other())).await.expect("undone");
            Err(Error::TransactionLost)
        })
        .await;
        undone.expect_err("rolled back");
        assert!(claim_kinds(&queue, 10).await.is_empty(), "not yet");
        Ok(())
    });
    let done = Database::new(queue.pool().clone()).scope(work).await;
    done.expect("commit");
    assert_eq!(claim_kinds(&queue, 10).await, [acme()]);
}

/// The queue `table`, with `PgJobsConfig::fair_by_scope`.
async fn fair(table: &str) -> Option<PgJobQueue> {
    let config = PgJobsConfig::new().with_table(table).expect("a name");
    let queue = PgJobQueue::new(queue(table).await?.pool().clone(), config.fair_by_scope());
    queue.migrate().await.expect("migrate");
    Some(queue)
}

fn minutes_ago(minutes: u64) -> SystemTime {
    SystemTime::now() - Duration::from_secs(60 * minutes)
}

#[tokio::test]
async fn a_backlog_of_one_tenant_does_not_make_another_wait() {
    let Some(queue) = fair("jobs_fair").await else {
        return;
    };
    let plain = PgJobsConfig::new().with_table("jobs_fair").unwrap();
    let plain = PgJobQueue::new(queue.pool().clone(), plain);
    for _ in 0..100 {
        let old = job(acme()).run_at(minutes_ago(60));
        queue.enqueue(old).await.expect("enqueue");
    }
    let late = job(other()).run_at(minutes_ago(1));
    queue.enqueue(late.clone()).await.expect("enqueue");
    // Work that is not due, or that this worker cannot do, takes no turn.
    let third = Scope::tenant("third").unwrap();
    let tomorrow = SystemTime::now() + Duration::from_secs(86_400);
    queue
        .enqueue(job(third.clone()).run_at(tomorrow))
        .await
        .expect("enqueue");
    queue
        .enqueue(NewJob::new("another", Vec::new(), third))
        .await
        .expect("enqueue");

    assert_eq!(claim_kinds(&plain, 2).await, [acme(), acme()]);
    let shared = claim_kinds(&queue, 2).await;
    assert!(shared.contains(&acme()) && shared.contains(&other()));
    // With one tenant left the batch is full.
    assert_eq!(claim_kinds(&queue, 10).await.len(), 10);

    // One place, and more tenants than that: the newer one still gets its turn.
    queue.enqueue(late).await.expect("enqueue");
    let mut turns = Vec::new();
    for _ in 0..40 {
        turns.extend(claim_kinds(&queue, 1).await);
    }
    assert!(turns.contains(&other()), "it waited for 40 older jobs");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fair_queue_hands_each_job_out_once_and_recovers_orphans() {
    let Some(queue) = fair("jobs_fair_race").await else {
        return;
    };
    for n in 0..80 {
        let scope = Scope::tenant(format!("t{}", n % 3)).unwrap();
        queue.enqueue(job(scope)).await.expect("enqueue");
    }
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let queue = queue.clone();
            tokio::spawn(async move {
                let mut mine = Vec::new();
                for _ in 0..10 {
                    let claimed = queue.claim(&["k"], 3, LONG_LEASE).await.expect("claim");
                    mine.extend(claimed.iter().map(|job| job.id().0));
                }
                mine
            })
        })
        .collect();
    let mut all = Vec::new();
    for worker in workers {
        all.extend(worker.await.expect("a worker"));
    }
    assert_eq!(all.len(), 80, "every job was claimed, and no batch ran dry");
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), 80, "no job was claimed twice");

    queue.enqueue(job(acme())).await.expect("enqueue");
    let orphan = queue.claim(&["k"], 1, SHORT_LEASE).await.expect("claim");
    assert!(claim_kinds(&queue, 5).await.is_empty());
    tokio::time::sleep(SHORT_LEASE * 2).await;
    let again = queue.claim(&["k"], 5, LONG_LEASE).await.expect("claim");
    assert_eq!((again.len(), again[0].id()), (1, orphan[0].id()));
}

/// Another worker, in the middle of its claim, holds the jobs that are first.
#[tokio::test]
async fn a_fair_claim_goes_past_the_jobs_that_others_hold() {
    let Some(queue) = fair("jobs_fair_held").await else {
        return;
    };
    for n in 0..100 {
        let due = job(acme()).run_at(minutes_ago(200 - n));
        queue.enqueue(due).await.expect("enqueue");
    }
    let mut held = queue.pool().begin().await.expect("begin");
    let first = "SELECT id FROM jobs_fair_held ORDER BY run_at LIMIT 10 FOR UPDATE";
    sqlx::query(first)
        .execute(&mut *held)
        .await
        .expect("hold them");
    assert_eq!(claim_kinds(&queue, 10).await.len(), 10);
    held.rollback().await.expect("rollback");
    // Scopes with one job each do not leave the batch short.
    for n in 0..27 {
        let one = job(Scope::tenant(format!("t{n}")).unwrap());
        queue.enqueue(one).await.expect("enqueue");
    }
    assert_eq!(claim_kinds(&queue, 100).await.len(), 100);
}
