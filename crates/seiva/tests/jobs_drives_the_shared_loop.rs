//! ADR 0034's central claim, exercised rather than asserted.
//!
//! "The loop exists; the queue is new … `seiva::jobs` provides the *pass* it
//! drives … It must not re-derive the loop." The only way to show that is to hand
//! `job_pass` to the real `seiva::worker::run_worker` and watch a queue drain.

#![cfg(all(feature = "jobs", feature = "testing", feature = "worker"))]

use std::sync::Arc;
use std::time::Duration;

use seiva::jobs::testing::{InMemoryJobQueue, RecordingHandler};
use seiva::jobs::{
    into_port_result, job_pass, JobHandlers, JobPolicy, JobQueue, NewJob, PassReport,
};
use seiva::worker::{run_worker, WorkerConfig};
use seiva_core::ports::Scope;
use seiva_core::testing::FixedClock;

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_real_worker_loop_drains_the_queue_through_job_pass() {
    let tenant = Scope::tenant("acme").expect("a non-empty tenant");
    let queue = Arc::new(InMemoryJobQueue::new(FixedClock::at_unix_secs(1_000)));
    for n in 0..5_u8 {
        queue
            .enqueue(NewJob::new("mail", vec![n], tenant.clone()))
            .await
            .expect("enqueue");
    }

    let handler = RecordingHandler::succeeding();
    let handlers = JobHandlers::new().with("mail", handler.clone());
    let policy = JobPolicy::new(2, Duration::from_secs(60), seiva::jobs::Backoff::default());

    // The loop stops once the queue is empty — the shutdown future a product
    // would wire to SIGTERM (ADR 0012). Nothing here is a loop: the interval, the
    // drain-fast path and the graceful exit all belong to `run_worker`.
    let drained = Arc::clone(&queue);
    let shutdown = async move {
        loop {
            if drained.counts().get("done").copied() == Some(5) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };

    let pass_queue = Arc::clone(&queue);
    let report = run_worker(
        WorkerConfig::new("jobs", Duration::from_millis(50)).drain_fast_at(2),
        shutdown,
        || {
            let queue = Arc::clone(&pass_queue);
            let handlers = handlers.clone();
            async move {
                into_port_result(job_pass(&*queue, &handlers, &policy).await)
                    .map(PassReport::processed)
            }
        },
    )
    .await;

    assert_eq!(
        report.processed, 5,
        "the five jobs were handled by the shared loop, two per pass, with no loop in this crate"
    );
    assert_eq!(report.errors, 0);
    assert!(
        report.passes >= 3,
        "a batch of two drains five jobs in at least three passes, which is the loop's \
         drain-fast path doing the work: {report:?}"
    );
    assert_eq!(handler.runs(), 5);
    assert_eq!(queue.counts().get("done").copied(), Some(5));
}
