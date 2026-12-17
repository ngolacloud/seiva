//! ADR 0036 × ADR 0015 — the verification throttle, proved.
//!
//! The ADR named this the next slice for a reason it stated plainly: "six digits
//! is a one-in-a-million guess and the throttle is what makes that matter … a
//! deployment that composed this as-is would be brute-forceable". So the property
//! under test is not "the limiter is called" but "a correct code is refused once
//! the budget is gone" — the only shape an attacker cares about.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use seiva_auth_mfa::testing::{
    EchoHasher, InMemoryBackupCodeStore, InMemoryMfaSecretStore, NotSealed,
};
use seiva_auth_mfa::{
    Bucket, CodeHasher, Mfa, MfaError, MfaFactor, MfaPolicy, MfaSecretStore, OnStoreError,
    Provisioning, Throttle, ThrottlePolicy, Totp, TotpSecret,
};
use seiva_ports::{Clock, PortResult, RateLimitDecision, RateLimitStore};
use seiva_testing::{FixedClock, InMemoryRateLimitStore};

// --- doubles ----------------------------------------------------------------

/// A limiter whose answers the test writes, and which records every key it was
/// asked about — so a test can prove *which* budget was spent, not merely that
/// something was.
#[derive(Clone, Default)]
struct ScriptedLimiter {
    seen: Arc<Mutex<Vec<String>>>,
    broken: bool,
    // Per key, because the point of two buckets is that they are two budgets: a
    // single shared counter would make the separation untestable and would have
    // let this suite pass while one spent window locked the other.
    allow: u32,
    spent: Arc<Mutex<std::collections::HashMap<String, u32>>>,
}

impl ScriptedLimiter {
    /// Permits the first `allow` checks per key, then limits.
    fn allowing(allow: u32) -> Self {
        Self {
            seen: Arc::new(Mutex::new(Vec::new())),
            broken: false,
            allow,
            spent: Arc::new(Mutex::new(std::collections::HashMap::new())),
        }
    }

    /// A limiter that cannot be reached.
    fn broken() -> Self {
        Self {
            seen: Arc::new(Mutex::new(Vec::new())),
            broken: true,
            allow: 0,
            spent: Arc::new(Mutex::new(std::collections::HashMap::new())),
        }
    }

    fn keys(&self) -> Vec<String> {
        self.seen.lock().expect("not poisoned").clone()
    }
}

#[async_trait]
impl RateLimitStore for ScriptedLimiter {
    async fn check(
        &self,
        key: &str,
        _limit: u32,
        window: Duration,
    ) -> PortResult<RateLimitDecision> {
        self.seen.lock().expect("not poisoned").push(key.to_owned());
        if self.broken {
            return Err("the limiter is unreachable".into());
        }
        let mut spent = self.spent.lock().expect("not poisoned");
        let used = spent.entry(key.to_owned()).or_insert(0);
        if *used < self.allow {
            *used += 1;
            Ok(RateLimitDecision::Permitted)
        } else {
            Ok(RateLimitDecision::Limited {
                retry_after: window,
            })
        }
    }
}

/// The secret store, counting its reads. The ordering property — budget first,
/// store second — is only observable from the store's side.
struct CountingSecrets {
    inner: InMemoryMfaSecretStore,
    reads: Arc<AtomicUsize>,
}

impl CountingSecrets {
    fn new(reads: Arc<AtomicUsize>) -> Self {
        Self {
            inner: InMemoryMfaSecretStore::new(),
            reads,
        }
    }
}

#[async_trait]
impl MfaSecretStore for CountingSecrets {
    async fn get(&self, subject: &str) -> PortResult<Option<MfaFactor>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.get(subject).await
    }
    async fn arm(&self, subject: &str, factor: MfaFactor) -> PortResult<()> {
        self.inner.arm(subject, factor).await
    }
    async fn advance_counter(&self, subject: &str, counter: u64) -> PortResult<bool> {
        self.inner.advance_counter(subject, counter).await
    }
    async fn disarm(&self, subject: &str) -> PortResult<bool> {
        self.inner.disarm(subject).await
    }
}

// --- helpers ----------------------------------------------------------------

fn provisioning() -> Provisioning {
    Provisioning::new("Delonix Seiva", "ana@acme.example").expect("non-empty")
}

fn secret_from_uri(uri: &str) -> TotpSecret {
    let encoded = uri
        .split("secret=")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .expect("a secret parameter");
    TotpSecret::from_base32(encoded).expect("the URI's own base32")
}

type Factor<S, R = seiva_auth_mfa::NoLimiter> =
    Mfa<S, InMemoryBackupCodeStore, NotSealed, FixedClock, R>;

fn throttled<S: MfaSecretStore, R: RateLimitStore>(
    secrets: S,
    clock: FixedClock,
    throttle: Throttle<R>,
) -> Factor<S, R> {
    Mfa::throttled(
        secrets,
        InMemoryBackupCodeStore::new(),
        NotSealed,
        clock,
        MfaPolicy::new(),
        throttle,
    )
}

async fn enrol<S: MfaSecretStore, R: RateLimitStore>(
    mfa: &Factor<S, R>,
    subject: &str,
    clock: &FixedClock,
) -> (TotpSecret, Vec<seiva_auth_mfa::BackupCode>) {
    let pending = mfa
        .begin_enrolment(subject, &provisioning())
        .await
        .expect("begin");
    let secret = secret_from_uri(pending.uri());
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");
    let armed = mfa
        .confirm_enrolment(&pending, &code, &EchoHasher)
        .await
        .expect("confirm");
    (secret, armed.backup_codes)
}

// --- the property the ADR asked for -----------------------------------------

#[tokio::test]
async fn a_correct_code_is_refused_once_the_budget_is_gone() {
    // The whole slice in one test: an attacker's millionth guess never arrives,
    // because the five-hundredth was already refused — and the refusal holds even
    // for the code that *is* right, which is what makes it a budget and not a
    // filter on wrongness.
    let clock = FixedClock::at_unix_secs(1_000_000);
    let limiter = ScriptedLimiter::allowing(3);
    let mfa = throttled(
        InMemoryMfaSecretStore::new(),
        clock.clone(),
        Throttle::new(Arc::new(limiter.clone()), ThrottlePolicy::new()),
    );
    let (secret, _) = enrol(&mfa, "ana", &clock).await;
    // Past the step `confirm_enrolment` consumed: the replay counter refuses the
    // enrolling code for ever, so a test that did not move would be asserting the
    // throttle while the code was merely stale.
    clock.advance(Duration::from_secs(60));
    let right = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");

    for _ in 0..3 {
        assert!(
            matches!(
                mfa.verify("ana", "000000").await,
                Err(MfaError::IncorrectCode)
            ),
            "a wrong code inside the budget is merely wrong"
        );
    }

    let verdict = mfa.verify("ana", &right).await;
    assert!(
        matches!(verdict, Err(MfaError::TooManyAttempts { .. })),
        "the right code must be refused once the budget is spent, or the budget \
         only filters wrongness and a guessing run simply continues: {verdict:?}"
    );
}

#[tokio::test]
async fn the_budget_is_spent_before_the_secret_store_is_read() {
    // Ordering is the security property, and it is invisible from the facade:
    // only the store can say it was not asked. A throttle placed after the read
    // lets an attacker hammer the database for free, and — worse — makes the
    // refusal order itself report whether a subject is enrolled.
    let clock = FixedClock::at_unix_secs(1_000_000);
    let reads = Arc::new(AtomicUsize::new(0));
    let mfa = throttled(
        CountingSecrets::new(Arc::clone(&reads)),
        clock.clone(),
        Throttle::new(
            Arc::new(ScriptedLimiter::allowing(1)),
            ThrottlePolicy::new(),
        ),
    );
    enrol(&mfa, "ana", &clock).await;
    let before = reads.load(Ordering::SeqCst);

    let _ = mfa.verify("ana", "000000").await; // inside the budget: reads
    let during = reads.load(Ordering::SeqCst);
    let _ = mfa.verify("ana", "000000").await; // over the budget: must not read
    let after = reads.load(Ordering::SeqCst);

    assert!(during > before, "an allowed attempt reads the store");
    assert_eq!(
        after, during,
        "a refused attempt must not reach the store at all"
    );
}

#[tokio::test]
async fn an_unenrolled_subject_is_throttled_too() {
    // Otherwise the throttle is an enumeration oracle wearing a security feature:
    // "mallory" answers instantly for ever while "ana" starts refusing, and the
    // difference is the answer to "does this account exist here?".
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = throttled(
        InMemoryMfaSecretStore::new(),
        clock,
        Throttle::new(
            Arc::new(ScriptedLimiter::allowing(1)),
            ThrottlePolicy::new(),
        ),
    );

    assert!(
        matches!(
            mfa.verify("nobody", "000000").await,
            Err(MfaError::NotEnrolled)
        ),
        "the first attempt is inside the budget"
    );
    let second = mfa.verify("nobody", "000000").await;
    assert!(
        matches!(second, Err(MfaError::TooManyAttempts { .. })),
        "an unenrolled subject must run out of budget like anyone else: {second:?}"
    );
}

#[tokio::test]
async fn the_two_budgets_are_separate_and_keyed_apart() {
    // A recovery code does not expire, so it is worth more patience than a
    // thirty-second code — and a user locked out of TOTP must still be able to
    // reach for a recovery code. One shared bucket would deny them both.
    let clock = FixedClock::at_unix_secs(1_000_000);
    let limiter = ScriptedLimiter::allowing(1);
    let mfa = throttled(
        InMemoryMfaSecretStore::new(),
        clock.clone(),
        Throttle::new(Arc::new(limiter.clone()), ThrottlePolicy::new()),
    );
    let (_, codes) = enrol(&mfa, "ana", &clock).await;

    let _ = mfa.verify("ana", "000000").await;
    let spent = mfa.verify("ana", "000000").await;
    assert!(matches!(spent, Err(MfaError::TooManyAttempts { .. })));

    // The TOTP budget is gone; the recovery budget is untouched, and a real code
    // still works.
    let redeemed = mfa.redeem_backup_code("ana", &codes[0], &EchoHasher).await;
    assert!(
        redeemed.is_ok(),
        "a spent TOTP budget must not block recovery: {redeemed:?}"
    );

    let keys = limiter.keys();
    assert!(
        keys.iter().any(|k| k == "mfa:v1:totp:ana")
            && keys.iter().any(|k| k == "mfa:v1:recovery:ana"),
        "the two buckets must reach the store under different keys, got {keys:?}"
    );
}

#[tokio::test]
async fn a_step_up_spends_the_totp_budget_exactly_once() {
    // `verify_step_up` delegates to `verify`; counting the attempt in both places
    // would halve every operator's configured budget without saying so.
    let clock = FixedClock::at_unix_secs(1_000_000);
    let limiter = ScriptedLimiter::allowing(5);
    let mfa = throttled(
        InMemoryMfaSecretStore::new(),
        clock.clone(),
        Throttle::new(Arc::new(limiter.clone()), ThrottlePolicy::new()),
    );
    let (secret, _) = enrol(&mfa, "ana", &clock).await;
    clock.advance(Duration::from_secs(60));
    let challenge = mfa.challenge("ana", "delete-account");
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");

    mfa.verify_step_up(&challenge, &code)
        .await
        .expect("the step-up");

    assert_eq!(
        limiter.keys(),
        vec!["mfa:v1:totp:ana".to_owned()],
        "one attempt, one key"
    );
}

#[tokio::test]
async fn a_successful_verification_spends_an_attempt_too() {
    // Said out loud rather than discovered in production: ADR 0015's port is
    // increment-and-expire with no refund verb, so the budget counts *attempts*.
    // A test that pretended otherwise would be documenting a port that does not
    // exist.
    let clock = FixedClock::at_unix_secs(1_000_000);
    let limiter = ScriptedLimiter::allowing(5);
    let mfa = throttled(
        InMemoryMfaSecretStore::new(),
        clock.clone(),
        Throttle::new(Arc::new(limiter.clone()), ThrottlePolicy::new()),
    );
    let (secret, _) = enrol(&mfa, "ana", &clock).await;
    clock.advance(Duration::from_secs(60));
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");

    mfa.verify("ana", &code).await.expect("the right code");

    assert_eq!(limiter.keys().len(), 1, "a success spends one attempt");
}

// --- what the caller is told -------------------------------------------------

#[tokio::test]
async fn the_client_is_told_to_stop_and_not_that_the_code_was_wrong() {
    // A client that cannot tell "wrong" from "stop" retries until it is banned,
    // and the user is left believing their authenticator is broken. The reason is
    // its own string, and it is not an enumeration oracle because the budget is
    // spent before the enrolment is read.
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = throttled(
        InMemoryMfaSecretStore::new(),
        clock,
        Throttle::new(
            Arc::new(ScriptedLimiter::allowing(0)),
            ThrottlePolicy::new(),
        ),
    );

    let Err(error) = mfa.verify("ana", "000000").await else {
        panic!("the budget was zero");
    };
    assert_eq!(error.public_reason(), "too_many_attempts");
    assert_ne!(
        error.public_reason(),
        MfaError::IncorrectCode.public_reason(),
        "a throttle the client reads as 'wrong code' is a throttle nobody obeys"
    );
}

#[tokio::test]
async fn the_retry_after_is_the_limiters_answer_and_not_a_guess() {
    // The window travels from the store's decision to the caller untouched, so a
    // transport can render a truthful `Retry-After`. A number this crate invented
    // would drift from the window the cluster is actually keeping.
    let clock = FixedClock::at_unix_secs(1_000_000);
    let policy = ThrottlePolicy::new().attempts(1, Duration::from_secs(77));
    let mfa = throttled(
        InMemoryMfaSecretStore::new(),
        clock,
        Throttle::new(Arc::new(ScriptedLimiter::allowing(0)), policy),
    );

    match mfa.verify("ana", "000000").await {
        Err(MfaError::TooManyAttempts { retry_after }) => {
            assert_eq!(retry_after, Duration::from_secs(77));
        }
        other => panic!("expected a throttle refusal, got {other:?}"),
    }
}

// --- when the limiter itself is down -----------------------------------------

#[tokio::test]
async fn an_unreachable_limiter_fails_closed_by_default() {
    // ADR 0015's port fails *open* by default, and says so, because rate limiting
    // is abuse-dampening. This call site inverts it: an unthrottled window in
    // front of a six-digit code is worse than an outage, and the port's own text
    // names auth/OTP as the exception.
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = throttled(
        InMemoryMfaSecretStore::new(),
        clock.clone(),
        Throttle::new(Arc::new(ScriptedLimiter::broken()), ThrottlePolicy::new()),
    );

    let verdict = mfa.verify("ana", "000000").await;
    assert!(
        matches!(verdict, Err(MfaError::Store(_))),
        "a limiter that cannot answer must not be read as a permit: {verdict:?}"
    );
    assert_eq!(
        verdict.unwrap_err().public_reason(),
        "temporarily_unavailable",
        "the client is told the service is down, not that the code was wrong"
    );
}

#[tokio::test]
async fn failing_open_is_a_choice_somebody_has_to_write() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let policy = ThrottlePolicy::new().on_store_error(OnStoreError::FailOpen);
    let mfa = throttled(
        InMemoryMfaSecretStore::new(),
        clock.clone(),
        Throttle::new(Arc::new(ScriptedLimiter::broken()), policy),
    );
    let (secret, _) = enrol(&mfa, "ana", &clock).await;
    clock.advance(Duration::from_secs(60));
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");

    assert!(
        mfa.verify("ana", &code).await.is_ok(),
        "fail-open means the attempt proceeds — the point is that the deployment \
         had to say so in code"
    );
}

// --- composition --------------------------------------------------------------

#[tokio::test]
async fn it_composes_with_the_shipped_limiter_and_not_only_with_a_double() {
    // A wiring proved only against a test double proves the double. This runs the
    // real `InMemoryRateLimitStore` that every other ADR 0015 consumer uses, so
    // the key, the limit and the window are the ones a deployment passes.
    let clock = FixedClock::at_unix_secs(1_000_000);
    let policy = ThrottlePolicy::new().attempts(2, Duration::from_secs(300));
    let mfa = throttled(
        InMemoryMfaSecretStore::new(),
        clock.clone(),
        Throttle::new(Arc::new(InMemoryRateLimitStore::new()), policy),
    );
    let (secret, _) = enrol(&mfa, "ana", &clock).await;
    clock.advance(Duration::from_secs(60));
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");

    let _ = mfa.verify("ana", "000000").await;
    let _ = mfa.verify("ana", "000000").await;
    let third = mfa.verify("ana", &code).await;

    assert!(
        matches!(third, Err(MfaError::TooManyAttempts { .. })),
        "two attempts is two: {third:?}"
    );
}

#[tokio::test]
async fn the_unthrottled_factor_counts_nothing_and_says_so() {
    // The escape hatch has to keep working — a gateway that already counts the
    // attempts should not pay twice — and it has to be *legible*: `throttle()`
    // returns `None`, so a composition root can assert its own wiring and an
    // admin surface can report "unthrottled" instead of implying a budget.
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa: Factor<InMemoryMfaSecretStore> = Mfa::unthrottled(
        InMemoryMfaSecretStore::new(),
        InMemoryBackupCodeStore::new(),
        NotSealed,
        clock.clone(),
        MfaPolicy::new(),
    );
    enrol(&mfa, "ana", &clock).await;

    assert!(mfa.throttle().is_none());
    for _ in 0..50 {
        assert!(matches!(
            mfa.verify("ana", "000000").await,
            Err(MfaError::IncorrectCode)
        ));
    }
}

#[test]
#[allow(deprecated)]
fn the_retired_constructor_still_assembles_an_unthrottled_factor() {
    // Used on purpose: the deprecation promises one more minor version of the old
    // spelling, and a promise nothing exercises is a promise that breaks quietly.
    let mfa: Factor<InMemoryMfaSecretStore> = Mfa::new(
        InMemoryMfaSecretStore::new(),
        InMemoryBackupCodeStore::new(),
        NotSealed,
        FixedClock::at_unix_secs(1_000_000),
        MfaPolicy::new(),
    );
    assert!(
        mfa.throttle().is_none(),
        "the old spelling is the unthrottled one, which is why it is deprecated"
    );
}

// --- the key -------------------------------------------------------------------

#[test]
fn the_key_puts_the_variable_part_last() {
    // The subject is the only part a caller controls, and it is the tail: no
    // subject can be spelled so its budget lands in another bucket. Versioned,
    // because this key space is shared with every other ADR 0015 caller in the
    // deployment and a later change of shape must not inherit half-spent windows.
    assert_eq!(
        seiva_auth_mfa::throttle_key(Bucket::Totp, "ana"),
        "mfa:v1:totp:ana"
    );
    assert_eq!(
        seiva_auth_mfa::throttle_key(Bucket::Recovery, "ana"),
        "mfa:v1:recovery:ana"
    );
    assert_ne!(
        seiva_auth_mfa::throttle_key(Bucket::Totp, "a:recovery:b"),
        seiva_auth_mfa::throttle_key(Bucket::Recovery, "a:totp:b"),
        "a subject must not be able to spell its way into another bucket"
    );
}

#[test]
fn the_policy_reports_the_budget_it_was_given() {
    let policy = ThrottlePolicy::new()
        .attempts(9, Duration::from_secs(60))
        .recovery_attempts(2, Duration::from_secs(7200))
        .on_store_error(OnStoreError::FailOpen);
    assert_eq!(policy.totp_budget(), (9, Duration::from_secs(60)));
    assert_eq!(policy.recovery_budget(), (2, Duration::from_secs(7200)));
    assert_eq!(policy.store_error_behaviour(), OnStoreError::FailOpen);

    let default = ThrottlePolicy::new();
    assert_eq!(
        default.store_error_behaviour(),
        OnStoreError::FailClosed,
        "the default in front of a six-digit code is closed, not open"
    );
    assert!(
        default.recovery_budget().1 > default.totp_budget().1,
        "a code that never expires deserves a longer window than one that lives \
         thirty seconds"
    );
}

/// `EchoHasher` is the fast double; it is a `CodeHasher` and nothing else.
#[test]
fn the_hasher_used_here_is_the_test_double() {
    assert!(EchoHasher.verify("abc", &EchoHasher.hash("abc").expect("hash")));
}
