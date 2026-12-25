//! The per-tenant send budget ADR 0041 called "the slice that installs the cap".
//!
//! A relay's reputation is shared and slow to rebuild. One looping caller can
//! burn it in an afternoon and every other tenant on the same relay pays. These
//! tests are about where the unit is charged, whose budget it comes out of, and
//! what happens when the limiter is not there.

#![cfg(all(feature = "mail", feature = "testing"))]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use seiva::jobs::testing::InMemoryJobQueue;
use seiva::jobs::{job_pass, Backoff, JobHandlers, JobPolicy};
use seiva::mail::budget::budget_key;
use seiva::mail::testing::MemoryMailer;
use seiva::mail::{
    Address, BudgetOnError, Mail, MailJobHandler, Outbox, SendBudget, SendCap, SendError,
    MAIL_JOB_KIND,
};
use seiva_core::ports::{PortResult, RateLimitDecision, RateLimitStore, Scope};
use seiva_core::testing::{FixedClock, InMemoryRateLimitStore};

/// A limiter double that records what it was asked and answers from a script.
///
/// Local to this test on purpose. `seiva::mfa` exposes an equivalent behind
/// its `testing` feature for products composing *that* crate; the right long-term
/// home for one double is `seiva-core`, next to `InMemoryRateLimitStore`, and
/// that move is worth doing when a third crate wants it rather than now.
#[derive(Clone, Default)]
struct Recorder {
    calls: Arc<Mutex<Vec<(String, u32, Duration)>>>,
    fail: Arc<Mutex<bool>>,
    limit: Arc<Mutex<Option<Duration>>>,
}

impl Recorder {
    fn keys(&self) -> Vec<String> {
        self.calls
            .lock()
            .expect("recorder poisoned")
            .iter()
            .map(|(key, _, _)| key.clone())
            .collect()
    }

    fn calls(&self) -> Vec<(String, u32, Duration)> {
        self.calls.lock().expect("recorder poisoned").clone()
    }

    fn break_limiter(&self) {
        *self.fail.lock().expect("recorder poisoned") = true;
    }

    fn always_limited(&self, retry_after: Duration) {
        *self.limit.lock().expect("recorder poisoned") = Some(retry_after);
    }
}

#[async_trait]
impl RateLimitStore for Recorder {
    async fn check(
        &self,
        key: &str,
        limit: u32,
        window: Duration,
    ) -> PortResult<RateLimitDecision> {
        self.calls
            .lock()
            .expect("recorder poisoned")
            .push((key.to_owned(), limit, window));
        if *self.fail.lock().expect("recorder poisoned") {
            return Err("redis: connection refused".into());
        }
        if let Some(retry_after) = *self.limit.lock().expect("recorder poisoned") {
            return Ok(RateLimitDecision::Limited { retry_after });
        }
        Ok(RateLimitDecision::Permitted)
    }
}

fn acme() -> Scope {
    Scope::tenant("acme").expect("a valid tenant")
}

fn message_for(scope: Scope, subject: &str) -> Mail {
    Mail::builder(
        Address::new("no-reply@example.test").expect("a valid sender"),
        scope,
        subject,
    )
    .to(Address::new("ana@example.test").expect("a valid recipient"))
    .text("Body.")
    .build()
    .expect("a valid message")
}

fn tight(messages: u32) -> SendBudget {
    SendBudget::new(messages, Duration::from_secs(3600))
}

// ---------------------------------------------------------------------------
// What the crate did before this slice, pinned so nobody composes it by accident.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_outbox_with_no_cap_has_no_ceiling() {
    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_700_000_000));
    let outbox = Outbox::new(queue);
    assert!(outbox.cap().is_none(), "nothing is attached by default");

    for n in 0..1_000 {
        outbox
            .send(&message_for(acme(), &format!("m{n}")), None)
            .await
            .expect("accepted");
    }
    assert_eq!(
        outbox.queue().len(),
        1_000,
        "a loop reaches the relay unhindered"
    );
}

// ---------------------------------------------------------------------------
// The budget.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_budget_runs_out_and_the_refused_message_never_reaches_the_queue() {
    let queue = InMemoryJobQueue::new(FixedClock::at_unix_secs(1_700_000_000));
    let outbox = Outbox::new(queue)
        .with_cap(SendCap::new(Arc::new(InMemoryRateLimitStore::new())).with_budget(tight(3)));

    for n in 0..3 {
        outbox
            .send(&message_for(acme(), &format!("m{n}")), None)
            .await
            .expect("within budget");
    }

    match outbox
        .send(&message_for(acme(), "one too many"), None)
        .await
        .expect_err("spent")
    {
        SendError::OverBudget { retry_after } => {
            assert!(retry_after <= Duration::from_secs(3600), "{retry_after:?}");
            assert!(retry_after > Duration::ZERO, "a zero wait is not a wait");
        }
        other => panic!("expected OverBudget, got {other}"),
    }

    // Charged before the job is written, so a refused message leaves no trace in
    // the queue for a worker to find.
    assert_eq!(
        outbox.queue().len(),
        3,
        "the refused message was never enqueued"
    );
}

#[tokio::test]
async fn one_tenants_loop_does_not_stop_another_tenants_mail() {
    // One shared limiter, as a cluster has: the separation comes from the key.
    let store: Arc<dyn RateLimitStore> = Arc::new(InMemoryRateLimitStore::new());
    let acme_box = Outbox::new(InMemoryJobQueue::new(FixedClock::at_unix_secs(
        1_700_000_000,
    )))
    .with_cap(SendCap::new(Arc::clone(&store)).with_budget(tight(1)));
    let globex_box = Outbox::new(InMemoryJobQueue::new(FixedClock::at_unix_secs(
        1_700_000_000,
    )))
    .with_cap(SendCap::new(Arc::clone(&store)).with_budget(tight(1)));

    acme_box
        .send(&message_for(acme(), "first"), None)
        .await
        .expect("within budget");
    acme_box
        .send(&message_for(acme(), "second"), None)
        .await
        .expect_err("spent");

    let globex = Scope::tenant("globex").expect("a valid tenant");
    globex_box
        .send(&message_for(globex, "untouched"), None)
        .await
        .expect("another tenant, another counter");
}

#[tokio::test]
async fn the_global_scope_is_counted_apart_from_every_tenant() {
    let store: Arc<dyn RateLimitStore> = Arc::new(InMemoryRateLimitStore::new());
    let outbox = Outbox::new(InMemoryJobQueue::new(FixedClock::at_unix_secs(
        1_700_000_000,
    )))
    .with_cap(SendCap::new(store).with_budget(tight(1)));

    outbox
        .send(&message_for(Scope::Global, "platform notice"), None)
        .await
        .expect("within budget");
    outbox
        .send(&message_for(Scope::Global, "another"), None)
        .await
        .expect_err("spent");

    outbox
        .send(&message_for(acme(), "a tenant's own"), None)
        .await
        .expect("the global budget is not the tenant's");
}

#[tokio::test]
async fn the_tenant_is_read_off_the_message_and_not_supplied_by_the_caller() {
    let recorder = Recorder::default();
    let outbox = Outbox::new(InMemoryJobQueue::new(FixedClock::at_unix_secs(
        1_700_000_000,
    )))
    .with_cap(SendCap::new(
        Arc::new(recorder.clone()) as Arc<dyn RateLimitStore>
    ));

    // One outbox, three scopes, three keys. There is no argument a caller could
    // use to charge somebody else's budget or to dodge its own.
    outbox
        .send(&message_for(acme(), "a"), None)
        .await
        .expect("sent");
    outbox
        .send(
            &message_for(Scope::tenant("globex").expect("valid"), "b"),
            None,
        )
        .await
        .expect("sent");
    outbox
        .send(&message_for(Scope::Global, "c"), None)
        .await
        .expect("sent");

    assert_eq!(
        recorder.keys(),
        vec![
            "mail:send:acme".to_string(),
            "mail:send:globex".to_string(),
            "mail:send:global".to_string(),
        ]
    );

    let default_budget = SendBudget::default();
    for (_, limit, window) in recorder.calls() {
        assert_eq!(limit, default_budget.messages());
        assert_eq!(window, default_budget.window());
    }
}

#[test]
fn the_key_for_the_global_scope_cannot_be_impersonated_by_a_tenant() {
    assert_eq!(budget_key(&Scope::Global), "mail:send:global");
    assert_eq!(budget_key(&acme()), "mail:send:acme");
    // A tenant id cannot be empty, so there is no tenant whose key collides with
    // the global one by being blank.
    assert!(Scope::tenant("").is_none());
    assert!(Scope::tenant("   ").is_none());
}

// ---------------------------------------------------------------------------
// Where the unit is charged. The whole point of charging at admission.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_retry_does_not_re_spend_the_budget() {
    let clock = FixedClock::at_unix_secs(1_700_000_000);
    let recorder = Recorder::default();
    let outbox =
        Outbox::new(InMemoryJobQueue::new(clock.clone()))
            .with_cap(SendCap::new(
                Arc::new(recorder.clone()) as Arc<dyn RateLimitStore>
            ));

    outbox
        .send(&message_for(acme(), "receipt"), None)
        .await
        .expect("accepted");
    assert_eq!(recorder.keys().len(), 1, "one message, one unit");

    // The relay has a bad ten minutes. The worker claims the job, fails
    // transiently, and the job goes back for another attempt — twice.
    let mailer = MemoryMailer::failing(true, "relay timeout");
    let handlers = JobHandlers::new().with(
        MAIL_JOB_KIND,
        Arc::new(MailJobHandler::new(mailer.clone())) as Arc<_>,
    );
    let policy = JobPolicy::new(10, Duration::from_secs(30), Backoff::default());
    for _ in 0..2 {
        let report = job_pass(outbox.queue(), &handlers, &policy)
            .await
            .expect("a pass");
        assert_eq!(report.retried, 1, "the transient failure was retried");
        clock.advance(Duration::from_secs(600));
    }

    // Charging at delivery would have spent three units for one message, so a
    // relay having a bad afternoon would lock the tenant out of its own mail.
    assert_eq!(
        recorder.keys().len(),
        1,
        "the budget is charged at admission, so retries are free"
    );

    // And once the relay recovers the message still goes out.
    mailer.recover();
    let report = job_pass(outbox.queue(), &handlers, &policy)
        .await
        .expect("a pass");
    assert_eq!(report.acked, 1);
    assert_eq!(mailer.count(), 1);
    assert_eq!(recorder.keys().len(), 1, "delivery still charges nothing");
}

// ---------------------------------------------------------------------------
// The limiter being down.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_limiter_that_cannot_be_reached_sends_the_message_anyway() {
    let recorder = Recorder::default();
    let outbox = Outbox::new(InMemoryJobQueue::new(FixedClock::at_unix_secs(
        1_700_000_000,
    )))
    .with_cap(SendCap::new(
        Arc::new(recorder.clone()) as Arc<dyn RateLimitStore>
    ));
    recorder.break_limiter();

    // The port's documented default, and the opposite of `seiva::mfa`'s: a
    // password-reset mail that is not sent because Redis blinked locks a real
    // person out of a real account, and rate limiting is abuse-dampening rather
    // than a durable business guarantee.
    outbox
        .send(&message_for(acme(), "reset your password"), None)
        .await
        .expect("fails open");
    assert_eq!(outbox.queue().len(), 1);
}

#[tokio::test]
async fn a_deployment_can_choose_to_hold_mail_instead() {
    let recorder = Recorder::default();
    let outbox = Outbox::new(InMemoryJobQueue::new(FixedClock::at_unix_secs(
        1_700_000_000,
    )))
    .with_cap(
        SendCap::new(Arc::new(recorder.clone()) as Arc<dyn RateLimitStore>)
            .on_store_error(BudgetOnError::Refuse),
    );
    recorder.break_limiter();

    let error = outbox
        .send(&message_for(acme(), "a campaign-shaped loop"), None)
        .await
        .expect_err("holds");
    assert!(matches!(error, SendError::OverBudget { .. }), "{error}");
    assert_eq!(outbox.queue().len(), 0);
}

#[tokio::test]
async fn a_limiter_that_says_no_is_obeyed_whatever_the_error_policy_is() {
    let recorder = Recorder::default();
    recorder.always_limited(Duration::from_secs(42));
    let outbox = Outbox::new(InMemoryJobQueue::new(FixedClock::at_unix_secs(
        1_700_000_000,
    )))
    .with_cap(
        SendCap::new(Arc::new(recorder.clone()) as Arc<dyn RateLimitStore>)
            .on_store_error(BudgetOnError::Send),
    );

    // `Send` is what to do when the limiter cannot be *reached*; a limiter that
    // answers "over budget" is reachable and is believed.
    match outbox
        .send(&message_for(acme(), "over"), None)
        .await
        .expect_err("limited")
    {
        SendError::OverBudget { retry_after } => {
            assert_eq!(retry_after, Duration::from_secs(42));
        }
        other => panic!("expected OverBudget, got {other}"),
    }
    assert_eq!(outbox.queue().len(), 0);
}

// ---------------------------------------------------------------------------
// The surface.
// ---------------------------------------------------------------------------

#[test]
#[should_panic(expected = "a send budget of zero sends nothing")]
fn a_budget_of_zero_is_refused_loudly() {
    let _ = SendBudget::new(0, Duration::from_secs(60));
}

#[test]
fn the_default_budget_is_transactional_and_not_a_campaign_allowance() {
    let budget = SendBudget::default();
    assert_eq!(budget.window(), Duration::from_secs(3600));

    // A product sending a receipt or a reset per signed-in action does not reach
    // it; a loop does within seconds.
    let per_second = f64::from(budget.messages()) / budget.window().as_secs_f64();
    assert!(per_second < 1.0, "{per_second} a second is a campaign rate");
    assert!(budget.messages() >= 100, "too tight for a working product");
}

#[test]
fn a_client_is_told_to_slow_down_rather_than_that_something_broke() {
    let over = SendError::OverBudget {
        retry_after: Duration::from_secs(30),
    };
    assert_eq!(over.public_reason(), "send_budget_exhausted");
    // A caller that cannot tell "slow down" from "something broke" retries
    // immediately and makes it worse.
    assert_ne!(over.public_reason(), "temporarily_unavailable");
}

#[test]
fn attaching_a_cap_costs_the_outbox_none_of_its_auto_traits() {
    fn assert_unwind_safe<T: std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}

    // `SendCap` holds an `Arc<dyn RateLimitStore>`, which is neither; auto traits
    // propagate through fields, so without the explicit impls an `Outbox` lost
    // both the moment a cap was attached — which the workspace's semver gate
    // reports as a breaking change nobody agreed to pay for installing a cap.
    assert_unwind_safe::<SendCap>();
    assert_unwind_safe::<SendBudget>();
    assert_unwind_safe::<BudgetOnError>();
    assert_unwind_safe::<Outbox<()>>();
}
