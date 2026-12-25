//! The DNS/MX pre-check against the **real** queue (ADR 0041).
//!
//! The unit tests in `precheck.rs` prove the policy. These prove the thing the
//! Decision actually asks for — "a bad recipient domain fails fast instead of
//! churning retries" — by watching the queue: a refused message leaves it
//! empty, and a message that passes becomes exactly the job `enqueue_mail`
//! would have made.
//!
//! Without the control test the rest is vacuous: a pre-check that refused
//! everything would also leave the queue empty.

#![cfg(all(feature = "mail", feature = "testing"))]

use std::time::Duration;

use seiva::jobs::testing::InMemoryJobQueue;
use seiva::jobs::JobQueue;
use seiva::mail::precheck::{check_recipients, recipient_domains};
use seiva::mail::testing::StaticPreCheck;
use seiva::mail::{
    enqueue_mail, enqueue_mail_checked, Address, DomainVerdict, EnqueueError, Mail, MailError,
    MAIL_JOB_KIND,
};
use seiva_core::ports::Scope;
use seiva_core::testing::FixedClock;

fn scope() -> Scope {
    Scope::tenant("acme").expect("acme is a valid tenant id")
}

fn queue() -> InMemoryJobQueue<FixedClock> {
    InMemoryJobQueue::new(FixedClock::at_unix_secs(1_000))
}

fn to(recipients: &[&str]) -> Mail {
    let mut builder = Mail::builder(
        Address::new("no-reply@acme.test").expect("a valid sender"),
        scope(),
        "your receipt",
    )
    .text("thank you");
    for recipient in recipients {
        builder = builder.to(Address::new(*recipient).expect("a valid recipient"));
    }
    builder.build().expect("a valid message")
}

async fn claimed(queue: &InMemoryJobQueue<FixedClock>) -> Vec<Vec<u8>> {
    queue
        .claim(&[MAIL_JOB_KIND], 10, Duration::from_secs(30))
        .await
        .expect("claim")
        .into_iter()
        .map(|job| job.payload().to_vec())
        .collect()
}

#[tokio::test]
async fn a_dead_domain_never_becomes_a_job() {
    let queue = queue();
    let check = StaticPreCheck::new().with("gone.test", DomainVerdict::Undeliverable);

    let error = enqueue_mail_checked(&queue, &check, &to(&["ana@gone.test"]), None)
        .await
        .expect_err("the domain cannot accept mail");

    assert!(
        matches!(
            &error,
            EnqueueError::Refused(MailError::UndeliverableDomain { domain }) if domain == "gone.test"
        ),
        "got {error:?}"
    );
    assert!(
        claimed(&queue).await.is_empty(),
        "the queue holds nothing: the message was refused before it was enqueued"
    );
}

#[tokio::test]
async fn a_live_domain_becomes_the_same_job_the_unchecked_path_makes() {
    // The control. Without it, "the queue is empty" above would prove only that
    // the pre-check refuses everything.
    let checked = queue();
    let plain = queue();
    let check = StaticPreCheck::new();
    let message = to(&["ana@example.com"]);

    enqueue_mail_checked(&checked, &check, &message, Some("receipt-7"))
        .await
        .expect("a deliverable domain is enqueued");
    enqueue_mail(&plain, &message, Some("receipt-7"))
        .await
        .expect("the unchecked path enqueues the same message");

    let from_checked = claimed(&checked).await;
    let from_plain = claimed(&plain).await;

    assert_eq!(from_checked.len(), 1, "the checked path enqueued one job");
    assert_eq!(
        from_checked, from_plain,
        "the pre-check changes whether a message is enqueued, never what is enqueued"
    );
}

#[tokio::test]
async fn a_resolver_that_cannot_answer_does_not_hold_the_mail_back() {
    // The owner's decision, pinned: a transient DNS failure lets the message
    // through, because the durable queue is the thing built to survive one. A
    // pre-check that refused here would turn a DNS blip into rejected signups.
    let queue = queue();
    let check = StaticPreCheck::new().with("example.com", DomainVerdict::Unknown);

    enqueue_mail_checked(&queue, &check, &to(&["ana@example.com"]), None)
        .await
        .expect("an unanswered lookup refuses nothing");

    assert_eq!(
        claimed(&queue).await.len(),
        1,
        "the message reached the queue"
    );
}

#[tokio::test]
async fn one_bad_domain_refuses_the_whole_message() {
    // The owner's decision, pinned: not "drop the bad recipients and send to
    // the rest". A caller told nothing went wrong would believe all three were
    // told.
    let queue = queue();
    let check = StaticPreCheck::new().with("gone.test", DomainVerdict::Undeliverable);
    let message = to(&["ana@example.com", "bruno@gone.test", "carla@example.com"]);

    let error = enqueue_mail_checked(&queue, &check, &message, None)
        .await
        .expect_err("one dead domain refuses the message");
    assert!(
        matches!(
            &error,
            EnqueueError::Refused(MailError::UndeliverableDomain { domain }) if domain == "gone.test"
        ),
        "got {error:?}"
    );
    assert!(
        claimed(&queue).await.is_empty(),
        "nobody was told, not even the two reachable recipients"
    );
}

#[tokio::test]
async fn four_addresses_at_one_domain_cost_one_query() {
    let check = StaticPreCheck::new();
    let message = to(&[
        "ana@example.com",
        "bruno@EXAMPLE.COM",
        "carla@Example.Com",
        "dora@example.com",
    ]);

    assert_eq!(recipient_domains(&message), vec!["example.com"]);
    check_recipients(&check, &message)
        .await
        .expect("every domain is live");

    assert_eq!(
        check.asked(),
        vec!["example.com"],
        "four addresses at one domain cost the resolver one query"
    );
}

#[tokio::test]
async fn the_pre_check_is_optional_and_enqueue_mail_is_unchanged() {
    // A product that does not want the check keeps the call it already had, and
    // a dead domain still becomes a job — the behaviour this slice leaves alone
    // on purpose, because the check is optional in the Decision's own words.
    let queue = queue();

    enqueue_mail(&queue, &to(&["ana@gone.test"]), None)
        .await
        .expect("the unchecked path asks no resolver");

    assert_eq!(
        claimed(&queue).await.len(),
        1,
        "without the pre-check a dead domain is still enqueued"
    );
}

#[tokio::test]
async fn the_idempotency_key_survives_the_pre_check() {
    // The checked path takes the key and must hand it on: a retried signup that
    // enqueued twice under one key is one mail, and a pre-check that dropped the
    // key on the way would send two without changing a single assertion about
    // the payload.
    let queue = queue();
    let check = StaticPreCheck::new();
    let message = to(&["ana@example.com"]);

    let first = enqueue_mail_checked(&queue, &check, &message, Some("signup-42"))
        .await
        .expect("first enqueue");
    let second = enqueue_mail_checked(&queue, &check, &message, Some("signup-42"))
        .await
        .expect("second enqueue under the same key");

    assert_eq!(
        first.id(),
        second.id(),
        "the same key is the same job, so the key reached the queue"
    );
    assert_eq!(
        claimed(&queue).await.len(),
        1,
        "one job, not two: the retried request did not double the mail"
    );
}
