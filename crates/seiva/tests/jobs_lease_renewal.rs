//! A lease bounds how long a dead worker keeps a job, not how long a live one may take.
//!
//! Time is tokio's paused clock, and the queue reads the same one, so a test about hours
//! takes milliseconds.

#![cfg(all(feature = "jobs", feature = "testing"))]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use seiva::jobs::testing::InMemoryJobQueue;
use seiva::jobs::{
    job_pass, Backoff, HandlerError, JobHandler, JobHandlers, JobPolicy, JobQueue, LeasedJob,
    NewJob, PassReport,
};
use seiva_core::ports::{Clock, Scope};
use tokio::time::Instant;

const LEASE: Duration = Duration::from_secs(60);

struct TokioClock(Instant);

impl Clock for TokioClock {
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + self.0.elapsed()
    }
}

/// Works for `0`, counting how many runs started and how many ended.
struct Slow(Duration, AtomicUsize, AtomicUsize);

#[async_trait]
impl JobHandler for Slow {
    async fn handle(&self, _: &LeasedJob) -> Result<(), HandlerError> {
        self.1.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.0).await;
        self.2.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

async fn queue(jobs: u8) -> InMemoryJobQueue<TokioClock> {
    let queue = InMemoryJobQueue::new(TokioClock(Instant::now()));
    let scope = Scope::tenant("acme").expect("a tenant");
    for n in 0..jobs {
        let job = NewJob::new("transcode", vec![n], scope.clone());
        queue.enqueue(job).await.expect("enqueue");
    }
    queue
}

fn slow(work: Duration) -> (Arc<Slow>, JobHandlers) {
    let handler = Arc::new(Slow(work, AtomicUsize::new(0), AtomicUsize::new(0)));
    let handlers = JobHandlers::new().with("transcode", handler.clone());
    (handler, handlers)
}

fn policy(batch: usize) -> JobPolicy {
    JobPolicy::new(batch, LEASE, Backoff::default())
}

#[tokio::test(start_paused = true)]
async fn a_batch_far_longer_than_its_lease_is_never_handed_to_another_worker() {
    let queue = queue(2).await;
    let (handler, handlers) = slow(LEASE * 10);
    let policy = policy(2);
    let thief = async {
        // Looks every second for as long as the two jobs take.
        for _ in 0..(LEASE * 20).as_secs() {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let stolen = queue.claim(&["transcode"], 2, LEASE).await.expect("claim");
            assert!(stolen.is_empty(), "a job in progress was handed out");
        }
    };
    let (report, ()) = tokio::join!(job_pass(&queue, &handlers, &policy), thief);
    let report = report.expect("pass");
    assert_eq!((report.acked, report.lost), (2, 0));
    assert_eq!(handler.2.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn a_worker_whose_jobs_were_taken_stops_working_on_them() {
    let queue = queue(2).await;
    let (handler, handlers) = slow(LEASE * 10);
    let policy = policy(2);
    let taker = async {
        // The leases run out, as if this worker had stalled, and another takes both.
        tokio::time::sleep(Duration::from_secs(1)).await;
        queue.expire_leases();
        let taken = queue.claim(&["transcode"], 2, LEASE * 100).await;
        assert_eq!(taken.expect("claim").len(), 2);
    };
    let started = Instant::now();
    let (report, ()) = tokio::join!(job_pass(&queue, &handlers, &policy), taker);
    let expected = PassReport {
        claimed: 2,
        lost: 2,
        ..PassReport::default()
    };
    assert_eq!(report.expect("pass"), expected);
    assert!(started.elapsed() < LEASE, "it stopped at the first renewal");
    let (runs, ends) = (&handler.1, &handler.2);
    let ran = (runs.load(Ordering::SeqCst), ends.load(Ordering::SeqCst));
    assert_eq!(
        ran,
        (1, 0),
        "the first was dropped, the second never started"
    );
}

#[tokio::test(start_paused = true)]
async fn a_finished_job_has_no_lease_to_renew() {
    let queue = queue(1).await;
    let jobs = queue.claim(&["transcode"], 1, LEASE).await.expect("claim");
    assert!(queue.renew(&jobs[0], LEASE).await.expect("renew"));
    assert!(queue.ack(&jobs[0]).await.expect("ack"));
    assert!(!queue.renew(&jobs[0], LEASE).await.expect("renew"));
}
