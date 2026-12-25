//! ADR 0041's other half: the send does not happen in the request.
//!
//! "An SMTP handshake across the network can take seconds and can fail
//! transiently. Doing it inside the request ties a login or a signup to a relay's
//! health." The only way to show that is to enqueue, prove the mailer was never
//! touched, and then watch a **real worker loop** deliver it.

#![cfg(all(feature = "mail", feature = "testing", feature = "worker"))]

use std::sync::Arc;
use std::time::Duration;

use seiva::jobs::testing::InMemoryJobQueue;
use seiva::jobs::{
    into_port_result, job_pass, Backoff, Enqueued, JobHandlers, JobPolicy, JobQueue, JobStatus,
    PassReport,
};
use seiva::mail::testing::{ConsoleMailer, MemoryMailer};
use seiva::mail::{
    enqueue_mail, Address, Attachment, Mail, MailJobHandler, MailWire, Mailer, MAIL_JOB_KIND,
};
use seiva::worker::{run_worker, WorkerConfig};
use seiva_core::ports::Scope;
use seiva_core::testing::FixedClock;

fn scope() -> Scope {
    Scope::tenant("acme").expect("acme is a valid tenant id")
}

fn message() -> Mail {
    Mail::builder(
        Address::named("Seiva", "no-reply@example.test").expect("a valid sender"),
        scope(),
        "Verify your address",
    )
    .to(Address::named("Ana Mendes", "ana@example.test").expect("a valid recipient"))
    .cc(Address::new("audit@example.test").expect("a valid copy"))
    .bcc(Address::new("archive@example.test").expect("a valid blind copy"))
    .text("Open the link to verify your address.")
    .html("<p>Open the link to verify your address.</p>")
    .header("X-Correlation-Id", "req-7")
    .attach(
        Attachment::new("invoice.pdf", "application/pdf", b"%PDF-1.7".to_vec())
            .expect("a valid attachment"),
    )
    .build()
    .expect("a valid message")
}

fn queue() -> Arc<InMemoryJobQueue<FixedClock>> {
    Arc::new(InMemoryJobQueue::new(FixedClock::at_unix_secs(1_000)))
}

fn policy() -> JobPolicy {
    JobPolicy::new(5, Duration::from_secs(60), Backoff::default())
}

#[tokio::test]
async fn enqueueing_a_message_does_not_touch_the_mailer() {
    let queue = queue();
    let mailer = MemoryMailer::new();

    let enqueued = enqueue_mail(&*queue, &message(), None)
        .await
        .expect("the queue accepts the message");

    assert!(matches!(enqueued, Enqueued::Accepted(_)));
    assert_eq!(
        mailer.count(),
        0,
        "the request path must not open a socket: the whole point of ADR 0041 is that a \
         signup does not wait on a relay"
    );
    assert_eq!(queue.len(), 1, "but the message IS persisted, not dropped");
}

#[tokio::test]
async fn a_worker_pass_delivers_what_was_enqueued() {
    let queue = queue();
    let mailer = MemoryMailer::new();
    let handlers = JobHandlers::new().with(
        MAIL_JOB_KIND,
        Arc::new(MailJobHandler::new(mailer.clone())) as Arc<dyn seiva::jobs::JobHandler>,
    );

    let original = message();
    enqueue_mail(&*queue, &original, None)
        .await
        .expect("enqueue");

    let report = job_pass(&*queue, &handlers, &policy())
        .await
        .expect("the pass runs");

    assert_eq!(report.claimed, 1);
    assert_eq!(report.acked, 1);
    assert_eq!(report.dead, 0);

    let sent = mailer.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0], original,
        "the message that comes off the queue must be the message that went on it, \
         every field of it"
    );
}

#[tokio::test]
async fn the_handler_claims_only_mail() {
    // The registry is the claim filter (ADR 0034). A product that registers the
    // mail handler must not find itself claiming someone else's transcoding job.
    let queue = queue();
    let mailer = MemoryMailer::new();
    queue
        .enqueue(seiva::jobs::NewJob::new("transcode", vec![1], scope()))
        .await
        .expect("enqueue a foreign kind");
    enqueue_mail(&*queue, &message(), None)
        .await
        .expect("enqueue the mail");

    let handlers = JobHandlers::new().with(
        MAIL_JOB_KIND,
        Arc::new(MailJobHandler::new(mailer.clone())) as Arc<dyn seiva::jobs::JobHandler>,
    );
    let report = job_pass(&*queue, &handlers, &policy())
        .await
        .expect("the pass runs");

    assert_eq!(
        report.claimed, 1,
        "only the mail job is this worker's, even with a batch of five"
    );
    assert_eq!(mailer.count(), 1);
}

#[tokio::test]
async fn a_transient_relay_failure_is_retried_and_a_refusal_is_dead_lettered() {
    for (transient, expect_retried, expect_dead) in [(true, 1, 0), (false, 0, 1)] {
        let queue = queue();
        let mailer = MemoryMailer::failing(transient, "the relay said so");
        let handlers = JobHandlers::new().with(
            MAIL_JOB_KIND,
            Arc::new(MailJobHandler::new(mailer)) as Arc<dyn seiva::jobs::JobHandler>,
        );
        enqueue_mail(&*queue, &message(), None)
            .await
            .expect("enqueue");

        let report = job_pass(&*queue, &handlers, &policy())
            .await
            .expect("the pass runs");

        assert_eq!(
            (report.retried, report.dead),
            (expect_retried, expect_dead),
            "a transient={transient} transport failure decides retry from dead-letter: \
             asking a relay four more times to accept a recipient it refuses only burns \
             the budget and the reputation"
        );
    }
}

#[tokio::test]
async fn a_relay_that_recovers_delivers_the_same_job_on_its_next_attempt() {
    // One queue, one job, one clock. Two queues would prove nothing: the second
    // job would be a different job that happened to succeed.
    let clock = FixedClock::at_unix_secs(1_000);
    let queue = Arc::new(InMemoryJobQueue::new(clock.clone()));
    let mailer = MemoryMailer::failing(true, "connection reset");
    let handlers = JobHandlers::new().with(
        MAIL_JOB_KIND,
        Arc::new(MailJobHandler::new(mailer.clone())) as Arc<dyn seiva::jobs::JobHandler>,
    );
    let id = enqueue_mail(&*queue, &message(), None)
        .await
        .expect("enqueue")
        .id();

    let first = job_pass(&*queue, &handlers, &policy())
        .await
        .expect("the first pass");
    assert_eq!(first.retried, 1);
    assert_eq!(mailer.count(), 0);
    assert_eq!(queue.status(id), Some(JobStatus::Pending));
    assert_eq!(queue.attempt(id), Some(1), "the attempt was spent");

    // Nothing is due yet: the backoff is the queue's, and a worker that ignored
    // it would hammer the relay it just failed against.
    let too_soon = job_pass(&*queue, &handlers, &policy())
        .await
        .expect("a pass before the backoff elapses");
    assert_eq!(
        too_soon.claimed, 0,
        "the job is not due, so the pass claims nothing"
    );

    clock.advance(Duration::from_secs(60));
    mailer.recover();
    let second = job_pass(&*queue, &handlers, &policy())
        .await
        .expect("the second pass");

    assert_eq!(second.acked, 1);
    assert_eq!(mailer.count(), 1, "the SAME message is delivered, once");
    assert_eq!(queue.status(id), Some(JobStatus::Done));
    assert_eq!(
        mailer.sent()[0].subject(),
        "Verify your address",
        "and it is the message that was enqueued, not a fresh one"
    );
}

#[tokio::test]
async fn the_same_idempotency_key_enqueues_one_message() {
    let queue = queue();
    let first = enqueue_mail(&*queue, &message(), Some("signup-7"))
        .await
        .expect("enqueue");
    let second = enqueue_mail(&*queue, &message(), Some("signup-7"))
        .await
        .expect("enqueue again");

    assert!(matches!(first, Enqueued::Accepted(_)));
    assert!(
        matches!(second, Enqueued::Duplicate(_)),
        "a retried signup must not send two verification mails, got {second:?}"
    );
    assert_eq!(first.id(), second.id());
    assert_eq!(queue.len(), 1);
}

#[tokio::test]
async fn a_payload_edited_to_carry_a_header_is_refused_at_the_worker() {
    // The payload sat in a database. It is not trusted because it came off our
    // own queue: `TryFrom<MailWire>` re-runs the whole validation.
    let queue = queue();
    let mailer = MemoryMailer::new();
    let handlers = JobHandlers::new().with(
        MAIL_JOB_KIND,
        Arc::new(MailJobHandler::new(mailer.clone())) as Arc<dyn seiva::jobs::JobHandler>,
    );

    let mut wire = MailWire::from(&message());
    wire.headers
        .push(("Bcc".to_owned(), "attacker@example.test".to_owned()));
    let payload = serde_json::to_vec(&wire).expect("a forged payload still serialises");
    let forged = queue
        .enqueue(seiva::jobs::NewJob::new(MAIL_JOB_KIND, payload, scope()))
        .await
        .expect("enqueue the forged job")
        .id();

    let report = job_pass(&*queue, &handlers, &policy())
        .await
        .expect("the pass runs");

    assert_eq!(
        report.dead, 1,
        "a forged payload is permanently refused, not retried five times first"
    );
    assert_eq!(
        mailer.count(),
        0,
        "and above all it is never handed to a transport"
    );
    assert_eq!(
        queue.status(forged),
        Some(JobStatus::Dead),
        "the status is read off the forged job itself, not off whichever job came first"
    );
}

#[tokio::test]
async fn a_payload_that_is_not_a_message_at_all_is_dead_lettered_not_retried() {
    let queue = queue();
    let mailer = MemoryMailer::new();
    let handlers = JobHandlers::new().with(
        MAIL_JOB_KIND,
        Arc::new(MailJobHandler::new(mailer.clone())) as Arc<dyn seiva::jobs::JobHandler>,
    );
    queue
        .enqueue(seiva::jobs::NewJob::new(
            MAIL_JOB_KIND,
            b"not json".to_vec(),
            scope(),
        ))
        .await
        .expect("enqueue");

    let report = job_pass(&*queue, &handlers, &policy())
        .await
        .expect("the pass runs");

    assert_eq!(report.dead, 1);
    assert_eq!(report.retried, 0);
    assert_eq!(mailer.count(), 0);
}

#[tokio::test]
async fn the_wire_form_round_trips_every_field() {
    let original = message();
    let wire = MailWire::from(&original);
    let json = serde_json::to_vec(&wire).expect("serialise");
    let back: MailWire = serde_json::from_slice(&json).expect("deserialise");
    let rebuilt = Mail::try_from(back).expect("a message we wrote is a message we accept");

    assert_eq!(rebuilt, original);
    assert_eq!(rebuilt.attachments()[0].bytes(), b"%PDF-1.7");
    assert_eq!(rebuilt.html(), original.html());
    assert_eq!(rebuilt.scope(), original.scope());
}

#[tokio::test]
async fn the_console_mailer_renders_the_envelope_a_developer_needs() {
    let mailer = ConsoleMailer::new();
    mailer.send(&message()).await.expect("the console accepts");

    let transcript = mailer.transcript();
    for expected in [
        "From: Seiva <no-reply@example.test>",
        "To: Ana Mendes <ana@example.test>",
        "Cc: audit@example.test",
        "Bcc: archive@example.test",
        "Subject: Verify your address",
        "X-Correlation-Id: req-7",
        "Open the link to verify your address.",
        "--- invoice.pdf (application/pdf, 8 bytes)",
    ] {
        assert!(
            transcript.contains(expected),
            "a developer reads the link in the terminal; {expected:?} is missing from\n{transcript}"
        );
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_real_worker_loop_delivers_the_mail() {
    // ADR 0041 says sending runs off the request "on the durable job queue
    // (ADR 0034)". A doc example marked `ignore` proves nothing: this hands the
    // handler to the real `run_worker`, which owns the interval, the drain-fast
    // path and the graceful exit.
    let queue = queue();
    let mailer = MemoryMailer::new();
    for n in 0..5_u8 {
        let mail = Mail::builder(
            Address::new("no-reply@example.test").expect("sender"),
            scope(),
            format!("Message {n}"),
        )
        .to(Address::new(format!("ana{n}@example.test")).expect("recipient"))
        .text("body")
        .build()
        .expect("a valid message");
        enqueue_mail(&*queue, &mail, None).await.expect("enqueue");
    }

    let handlers = JobHandlers::new().with(
        MAIL_JOB_KIND,
        Arc::new(MailJobHandler::new(mailer.clone())) as Arc<dyn seiva::jobs::JobHandler>,
    );
    let policy = JobPolicy::new(2, Duration::from_secs(60), Backoff::default());

    let delivered = mailer.clone();
    let shutdown = async move {
        loop {
            if delivered.count() == 5 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };

    let pass_queue = Arc::clone(&queue);
    let report = run_worker(
        WorkerConfig::new("mail", Duration::from_millis(50)).drain_fast_at(2),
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

    assert_eq!(report.processed, 5);
    assert_eq!(report.errors, 0);
    assert_eq!(mailer.count(), 5);
    let subjects: Vec<String> = mailer
        .sent()
        .iter()
        .map(|m| m.subject().to_owned())
        .collect();
    assert_eq!(subjects.len(), 5);
    assert!(subjects.contains(&"Message 0".to_owned()));
    assert!(subjects.contains(&"Message 4".to_owned()));
}
