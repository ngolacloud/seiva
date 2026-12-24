//! ADR 0034's dead letter, read and replayed.
//!
//! The gap this closes, in the ADR's own words: "Nothing lists, inspects or
//! replays a dead job, so the dead-letter state is evidence a human cannot yet
//! read."
//!
//! Three properties carry the weight, and each has a probe that kills it: the
//! listing does not carry payloads, every operation is scoped, and a replay puts
//! the *same* job back rather than making a second one.

#![cfg(all(feature = "jobs", feature = "testing"))]

use std::sync::Arc;
use std::time::Duration;

use seiva::jobs::testing::{InMemoryJobQueue, RecordingHandler};
use seiva::jobs::{
    job_pass, Backoff, DeadJob, DeadLetterQueue, JobHandlers, JobPolicy, JobQueue, JobStatus,
    NewJob, DEFAULT_DEAD_PAGE, MAX_DEAD_PAGE,
};
use seiva_core::ports::{Id, Scope};
use seiva_core::testing::FixedClock;

/// What a real payload looks like: the body of a transactional mail, which is to
/// say a one-time code.
const SECRET_PAYLOAD: &[u8] = br#"{"code":"314159","to":"ana@example.test"}"#;

const KIND: &str = "seiva.mail.send";

fn acme() -> Scope {
    Scope::tenant("acme").expect("a valid tenant id")
}

fn globex() -> Scope {
    Scope::tenant("globex").expect("a valid tenant id")
}

fn policy() -> JobPolicy {
    // One attempt, so the first failure dead-letters and the test is about the
    // dead letter rather than about backoff.
    JobPolicy::new(10, Duration::from_secs(30), Backoff::default())
}

/// Enqueues one job under `scope` and drives it until it is dead.
async fn one_dead_job(queue: &InMemoryJobQueue<FixedClock>, scope: Scope) -> Id {
    let enqueued = queue
        .enqueue(NewJob::new(KIND, SECRET_PAYLOAD.to_vec(), scope).max_attempts(1))
        .await
        .expect("enqueued");
    let handlers = JobHandlers::new().with(KIND, RecordingHandler::poisoned("relay rejected it"));
    let report = job_pass(queue, &handlers, &policy()).await.expect("a pass");
    assert_eq!(report.dead, 1, "the budget was one attempt");
    assert_eq!(queue.status(enqueued.id()), Some(JobStatus::Dead));
    enqueued.id()
}

// ---------------------------------------------------------------------------
// Reading.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_dead_job_is_listed_with_its_error_and_attempt_history() {
    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_700_000_000));
    let id = one_dead_job(&queue, acme()).await;

    let dead = queue.list_dead(&acme(), 0).await.expect("listed");
    assert_eq!(dead.len(), 1);
    let job: &DeadJob = &dead[0];
    assert_eq!(job.id, id);
    assert_eq!(job.kind, KIND);
    assert_eq!(job.scope, acme());
    assert_eq!(job.attempts, 1);
    assert_eq!(job.max_attempts, 1);
    assert_eq!(
        job.last_error.as_deref(),
        Some("permanent: relay rejected it"),
        "the error verbatim: it is the evidence"
    );
}

#[tokio::test]
async fn the_listing_carries_the_payloads_size_and_never_its_bytes() {
    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_700_000_000));
    one_dead_job(&queue, acme()).await;

    let dead = queue.list_dead(&acme(), 0).await.expect("listed");
    assert_eq!(
        dead[0].payload_len,
        SECRET_PAYLOAD.len(),
        "the size is useful"
    );

    // A text search catches a `String` field, and nothing else: a `Vec<u8>`
    // renders in `Debug` as decimal numbers, so this assertion alone would be
    // satisfied by a listing that carries every byte. The test below is the one
    // that proves the property.
    let rendered = format!("{dead:?}");
    assert!(
        !rendered.contains("314159"),
        "a one-time code must not be in the listing: {rendered}"
    );
    assert!(
        !rendered.contains("ana@example.test"),
        "nor a recipient: {rendered}"
    );
}

#[tokio::test]
async fn a_listing_of_two_jobs_does_not_grow_with_their_payloads() {
    // What a carried payload cannot hide is its weight. Two dead jobs that
    // differ only in payload size — chosen so `payload_len` itself renders to
    // the same number of digits — must render to the same number of bytes. A
    // field holding the payload breaks that whatever its `Debug` format, which
    // a substring search does not.
    let handlers = JobHandlers::new().with(KIND, RecordingHandler::poisoned("relay rejected it"));
    let mut rendered = Vec::new();
    for size in [1000_usize, 9999] {
        let queue_for_size = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_700_000_000));
        queue_for_size
            .enqueue(NewJob::new(KIND, vec![b'x'; size], acme()).max_attempts(1))
            .await
            .expect("enqueued");
        job_pass(&queue_for_size, &handlers, &policy())
            .await
            .expect("a pass");
        let dead = queue_for_size.list_dead(&acme(), 0).await.expect("listed");
        assert_eq!(dead.len(), 1);
        assert_eq!(dead[0].payload_len, size);
        rendered.push(format!("{dead:?}"));
    }
    assert_eq!(
        rendered[0].len(),
        rendered[1].len(),
        "the listing grew with the payload, so it is carrying it:\n{}\n{}",
        &rendered[0][..rendered[0].len().min(200)],
        &rendered[1][..rendered[1].len().min(200)],
    );
}

#[tokio::test]
async fn one_payload_is_reachable_by_a_separate_call() {
    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_700_000_000));
    let id = one_dead_job(&queue, acme()).await;

    // The difference between "show me the queue" and "show me this payload" is
    // the difference the port exists to make visible — a product authorises and
    // audits this call on its own terms.
    let payload = queue
        .dead_payload(&acme(), id)
        .await
        .expect("read")
        .expect("a dead job with that id");
    assert_eq!(payload, SECRET_PAYLOAD);
}

#[tokio::test]
async fn only_dead_jobs_are_listed() {
    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_700_000_000));
    // A pending one, never claimed.
    queue
        .enqueue(NewJob::new("seiva.unhandled", b"pending".to_vec(), acme()))
        .await
        .expect("enqueued");
    // A successful one.
    let ok = queue
        .enqueue(NewJob::new("seiva.ok", b"fine".to_vec(), acme()))
        .await
        .expect("enqueued");
    let handlers = JobHandlers::new().with("seiva.ok", RecordingHandler::succeeding());
    job_pass(&queue, &handlers, &policy())
        .await
        .expect("a pass");
    assert_eq!(queue.status(ok.id()), Some(JobStatus::Done));

    let dead_id = one_dead_job(&queue, acme()).await;

    let dead = queue.list_dead(&acme(), 0).await.expect("listed");
    assert_eq!(dead.len(), 1, "{dead:?}");
    assert_eq!(dead[0].id, dead_id);
}

#[tokio::test]
async fn the_newest_failure_comes_first() {
    let clock = FixedClock::at_unix_secs(1_700_000_000);
    let queue = InMemoryJobQueue::new(clock.clone());
    let first = one_dead_job(&queue, acme()).await;
    clock.advance(Duration::from_secs(60));
    let second = one_dead_job(&queue, acme()).await;

    let dead = queue.list_dead(&acme(), 0).await.expect("listed");
    // During an incident the rows an operator wants are the ones that just
    // arrived.
    assert_eq!(
        dead.iter().map(|d| d.id).collect::<Vec<_>>(),
        vec![second, first]
    );
}

// ---------------------------------------------------------------------------
// Scope.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn one_tenant_never_sees_another_tenants_dead_jobs() {
    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_700_000_000));
    let theirs = one_dead_job(&queue, globex()).await;

    assert!(
        queue
            .list_dead(&acme(), 0)
            .await
            .expect("listed")
            .is_empty(),
        "acme has no dead jobs of its own"
    );
    assert_eq!(
        queue.list_dead(&globex(), 0).await.expect("listed").len(),
        1
    );

    // And a tenant asking about an id it does not own is told exactly what it
    // would be told about an id nobody owns: no oracle for which ids exist.
    let absent = Id([9; 16]);
    assert_eq!(
        queue.dead_payload(&acme(), theirs).await.expect("read"),
        queue.dead_payload(&acme(), absent).await.expect("read"),
    );
    assert_eq!(
        queue.replay(&acme(), theirs).await.expect("replay"),
        queue.replay(&acme(), absent).await.expect("replay"),
    );
    assert_eq!(
        queue.purge(&acme(), theirs).await.expect("purge"),
        queue.purge(&acme(), absent).await.expect("purge"),
    );

    // And none of those refused calls touched it.
    assert_eq!(queue.status(theirs), Some(JobStatus::Dead));
    assert_eq!(
        queue.list_dead(&globex(), 0).await.expect("listed").len(),
        1
    );
}

#[tokio::test]
async fn the_global_scope_is_not_a_master_key() {
    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_700_000_000));
    one_dead_job(&queue, acme()).await;

    // `Scope::Global` is a scope, not an administrator: a platform-level listing
    // sees platform-level jobs, and a tenant's dead letter needs the tenant's
    // scope. A product that wants a cross-tenant view builds it deliberately,
    // tenant by tenant, which is a decision somebody makes rather than a default
    // nobody noticed.
    assert!(queue
        .list_dead(&Scope::Global, 0)
        .await
        .expect("listed")
        .is_empty());
}

// ---------------------------------------------------------------------------
// Replay.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_replayed_job_runs_again_under_the_same_id() {
    let clock = FixedClock::at_unix_secs(1_700_000_000);
    let queue = InMemoryJobQueue::new(clock.clone());
    let id = one_dead_job(&queue, acme()).await;

    assert!(queue.replay(&acme(), id).await.expect("replay"));
    assert_eq!(queue.status(id), Some(JobStatus::Pending));
    assert_eq!(queue.attempt(id), Some(0), "the budget is reset");
    assert!(
        queue
            .list_dead(&acme(), 0)
            .await
            .expect("listed")
            .is_empty(),
        "it has left the dead letter"
    );

    // The relay was fixed, so this time it works — and it is the SAME job, not a
    // second one somebody has to reconcile.
    let handlers = JobHandlers::new().with(KIND, RecordingHandler::succeeding());
    let report = job_pass(&queue, &handlers, &policy())
        .await
        .expect("a pass");
    assert_eq!(report.acked, 1);
    assert_eq!(queue.status(id), Some(JobStatus::Done));
    assert_eq!(queue.counts()["done"], 1);
    assert_eq!(queue.len(), 1, "one job throughout");
}

#[tokio::test]
async fn replaying_twice_does_not_produce_two_runs() {
    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_700_000_000));
    let id = one_dead_job(&queue, acme()).await;

    assert!(queue.replay(&acme(), id).await.expect("replay"));
    assert!(
        !queue.replay(&acme(), id).await.expect("replay"),
        "the second call changed nothing: it is no longer dead"
    );

    let handlers = JobHandlers::new().with(KIND, RecordingHandler::succeeding());
    let report = job_pass(&queue, &handlers, &policy())
        .await
        .expect("a pass");
    assert_eq!(report.claimed, 1, "one job was claimable, not two");
}

#[tokio::test]
async fn a_finished_job_cannot_be_replayed() {
    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_700_000_000));
    let ok = queue
        .enqueue(NewJob::new("seiva.ok", b"fine".to_vec(), acme()))
        .await
        .expect("enqueued");
    let handlers = JobHandlers::new().with("seiva.ok", RecordingHandler::succeeding());
    job_pass(&queue, &handlers, &policy())
        .await
        .expect("a pass");
    assert_eq!(queue.status(ok.id()), Some(JobStatus::Done));

    // Replay is for the dead letter. Re-running finished work is a different
    // request, with different consequences, and this is not it.
    assert!(!queue.replay(&acme(), ok.id()).await.expect("replay"));
    assert_eq!(queue.status(ok.id()), Some(JobStatus::Done));
}

#[tokio::test]
async fn a_replay_keeps_the_error_that_explains_why_it_died() {
    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_700_000_000));
    let id = one_dead_job(&queue, acme()).await;
    queue.replay(&acme(), id).await.expect("replay");

    // Erasing it mid-incident erases the only record of what the operator was
    // looking at when they pressed the button.
    assert_eq!(
        queue.last_error(id).as_deref(),
        Some("permanent: relay rejected it")
    );
}

// ---------------------------------------------------------------------------
// Purge.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_purged_job_is_gone_and_cannot_be_replayed() {
    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_700_000_000));
    let id = one_dead_job(&queue, acme()).await;

    assert!(queue.purge(&acme(), id).await.expect("purge"));
    assert!(
        !queue.purge(&acme(), id).await.expect("purge"),
        "the second call deleted nothing"
    );
    assert_eq!(queue.status(id), None);
    assert!(!queue.replay(&acme(), id).await.expect("replay"));
    assert!(queue
        .list_dead(&acme(), 0)
        .await
        .expect("listed")
        .is_empty());
}

// ---------------------------------------------------------------------------
// The page.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_page_is_capped_however_much_is_asked_for() {
    let clock = FixedClock::at_unix_secs(1_700_000_000);
    let queue = InMemoryJobQueue::new(clock.clone());
    for _ in 0..3 {
        one_dead_job(&queue, acme()).await;
        clock.advance(Duration::from_secs(1));
    }

    assert_eq!(queue.list_dead(&acme(), 2).await.expect("listed").len(), 2);
    // A screen asking for a million rows gets the cap, not a scan of a table
    // that has been growing since the incident started.
    assert_eq!(
        queue
            .list_dead(&acme(), u32::MAX)
            .await
            .expect("listed")
            .len(),
        3,
        "three exist; the cap is the ceiling, not the floor"
    );
}

#[test]
fn the_page_arithmetic_is_the_same_for_a_backend_and_a_test() {
    use seiva::jobs::dead_page_size;

    assert_eq!(
        dead_page_size(0),
        DEFAULT_DEAD_PAGE,
        "zero means the default"
    );
    assert_eq!(dead_page_size(1), 1);
    assert_eq!(dead_page_size(MAX_DEAD_PAGE), MAX_DEAD_PAGE);
    assert_eq!(dead_page_size(MAX_DEAD_PAGE + 1), MAX_DEAD_PAGE);
    assert_eq!(dead_page_size(u32::MAX), MAX_DEAD_PAGE);
}

/// Generic over the port, like an admin surface written once and handed
/// whatever the composition root built.
async fn count_dead<Q: DeadLetterQueue>(admin: Q, scope: &Scope) -> usize {
    admin.list_dead(scope, 0).await.expect("listed").len()
}

#[tokio::test]
async fn an_arc_is_itself_a_dead_letter_queue() {
    // A product holds `Arc<Backend>` and passes it by value to code generic over
    // the port. Without the blanket impl that code has to take `&*arc` at every
    // call site, or be written against `dyn` it did not ask for.
    let queue = Arc::new(InMemoryJobQueue::new(FixedClock::at_unix_secs(
        1_700_000_000,
    )));
    let id = one_dead_job(&queue, acme()).await;
    assert_eq!(count_dead(Arc::clone(&queue), &acme()).await, 1);

    // And `dyn` still works, for the surface that is dispatched at runtime.
    let admin: Arc<dyn DeadLetterQueue> = queue;
    assert!(admin.replay(&acme(), id).await.expect("replay"));
}
