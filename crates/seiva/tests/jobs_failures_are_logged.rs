//! Whoever operates the queue reads in the log why a job failed: `retry` keeps no error.

#![cfg(all(feature = "jobs", feature = "testing"))]

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use seiva::jobs::testing::InMemoryJobQueue;
use seiva::jobs::{
    job_pass, Backoff, HandlerError, JobHandler, JobHandlers, JobPolicy, JobQueue, LeasedJob,
    NewJob,
};
use seiva_core::ports::Scope;
use seiva_core::testing::FixedClock;

struct Fails(bool);

#[async_trait]
impl JobHandler for Fails {
    async fn handle(&self, _: &LeasedJob) -> Result<(), HandlerError> {
        Err(if self.0 {
            HandlerError::retryable("the relay is down")
        } else {
            HandlerError::permanent("no such address")
        })
    }
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log").write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_retry_and_a_death_say_why() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_000));
    let handlers = JobHandlers::new()
        .with("mail", Arc::new(Fails(true)))
        .with("post", Arc::new(Fails(false)));
    for kind in ["mail", "post"] {
        let secret = b"token=s3cret".to_vec();
        let job = NewJob::new(kind, secret, Scope::Global);
        queue.enqueue(job).await.expect("enqueue");
    }
    let policy = JobPolicy::new(10, Duration::from_secs(60), Backoff::default());
    let report = job_pass(&queue, &handlers, &policy).await.expect("a pass");
    assert_eq!((report.retried, report.dead), (1, 1));

    let log = String::from_utf8(log.0.lock().expect("log").clone()).expect("text");
    let line = |level: &str| log.lines().find(|line| line.contains(level)).expect(level);
    assert!(line("WARN").contains("the relay is down") && line("WARN").contains("mail"));
    assert!(line("ERROR").contains("no such address") && line("ERROR").contains("post"));
    assert!(!log.contains("s3cret"), "the payload is the product's");
}
