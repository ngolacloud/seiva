//! The real resolver, with no network and no DNS server.
//!
//! `localhost` is in `/etc/hosts` on every machine this runs on, and
//! `hickory-resolver` is built here with `system-config`, so the answer comes
//! from the file. That makes this test deterministic on a laptop, in a
//! container and on a CI runner with egress blocked — and it is the only test in
//! the crate that proves the resolver is wired up at all. Everything above it is
//! policy, and policy with a table behind it proves nothing about `mx_lookup`.
//!
//! It also happens to be the owner's decision, end to end and for real: a domain
//! whose exchanger resolves to a blocked address is undeliverable. The address
//! `localhost` resolves to is exactly the one the guard refuses.

#![cfg(all(feature = "mail-dns", feature = "testing"))]

use std::time::Duration;

use seiva::egress::EgressPolicy;
use seiva::jobs::testing::InMemoryJobQueue;
use seiva::jobs::JobQueue;
use seiva::mail::dns::DnsPreCheck;
use seiva::mail::precheck::{check_recipients, DomainVerdict, MxPreCheck};
use seiva::mail::{enqueue_mail_checked, Address, Mail, MailError, MAIL_JOB_KIND};
use seiva_core::ports::Scope;
use seiva_core::testing::FixedClock;

fn check() -> DnsPreCheck {
    DnsPreCheck::from_system_config(EgressPolicy::https_only())
        .expect("the system resolver configuration must be readable")
}

#[tokio::test]
async fn localhost_resolves_to_an_address_the_guard_refuses() {
    // No MX, an address record of 127.0.0.1 — so the implicit-MX fallback runs
    // against the real resolver and the real guard, and the verdict is a
    // refusal rather than `Unknown`.
    assert_eq!(
        check().check_domain("localhost").await,
        DomainVerdict::Undeliverable,
        "the implicit exchanger of localhost is loopback, and loopback is blocked"
    );
}

#[tokio::test]
async fn the_check_reports_the_policy_it_was_built_with() {
    // Cheap, but it is the only thing that would catch a constructor that
    // accepted a policy and then used a default one — which is a guard with
    // nothing in it, and no other test here could tell.
    let narrow = EgressPolicy::https_only().deny_host("example.com");
    let check = DnsPreCheck::from_system_config(narrow).expect("readable");
    assert!(check.policy().check_url("https://example.com/").is_err());
}

#[tokio::test]
async fn a_message_to_localhost_never_becomes_a_job() {
    // The whole chain a deployment composes, with nothing simulated between the
    // message and the resolver: a real `Mail`, the real port, the real queue, the
    // real system resolver, and the real guard. This is the test that would fail
    // if `DnsPreCheck` satisfied `MxPreCheck` in name only.
    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_000));
    let message = Mail::builder(
        Address::new("no-reply@acme.test").expect("a valid sender"),
        Scope::tenant("acme").expect("a valid tenant id"),
        "your receipt",
    )
    .text("thank you")
    .to(Address::new("someone@localhost").expect("a valid recipient"))
    .build()
    .expect("a valid message");

    let error = enqueue_mail_checked(&queue, &check(), &message, None)
        .await
        .expect_err("localhost resolves to loopback, and loopback is blocked");

    // The domain is named: a domain's existence is public DNS, which is why
    // naming it is safe where naming the mailbox would be an enumeration oracle.
    let MailError::UndeliverableDomain { domain } = error_inner(&error) else {
        panic!("expected a refusal naming the domain, got {error}");
    };
    assert_eq!(domain, "localhost");

    let claimed = queue
        .claim(&[MAIL_JOB_KIND], 10, Duration::from_secs(30))
        .await
        .expect("claim");
    assert!(
        claimed.is_empty(),
        "the refused message must not reach the queue at all"
    );
}

fn error_inner(error: &seiva::mail::EnqueueError) -> &MailError {
    match error {
        seiva::mail::EnqueueError::Refused(inner) => inner,
        other => panic!("expected a refusal, got {other}"),
    }
}

#[tokio::test]
async fn a_recipient_at_a_domain_that_does_not_exist_is_refused() {
    // The other branch: `NoSuchName`, not a blocked address.
    //
    // RFC 2606 reserves `.invalid` and RFC 6761 §6.4 says a resolver should
    // answer `NXDOMAIN` for it without asking anyone — `hickory-proto` carries
    // that table (`rr::domain::usage::INVALID`), which is measured here rather
    // than assumed: the test finishes in a hundredth of a second with no
    // network, and gives the same verdict on a machine with egress blocked.
    let message = Mail::builder(
        Address::new("no-reply@acme.test").expect("a valid sender"),
        Scope::tenant("acme").expect("a valid tenant id"),
        "your receipt",
    )
    .text("thank you")
    .to(Address::new("someone@no-such-domain.invalid").expect("a valid recipient"))
    .build()
    .expect("a valid message");

    assert_eq!(
        check().check_domain("no-such-domain.invalid").await,
        DomainVerdict::Undeliverable,
        "a reserved .invalid name is NXDOMAIN, and NXDOMAIN is the one answer that is a no"
    );

    let error = check_recipients(&check(), &message)
        .await
        .expect_err("a domain that does not exist cannot accept mail");
    assert!(
        matches!(error, MailError::UndeliverableDomain { ref domain } if domain == "no-such-domain.invalid"),
        "got {error}"
    );
}
