//! The guess budget ADR 0036 requires and ADR 0015 supplies.
//!
//! Six digits is a one-in-a-million guess. Everything here exists to prove that
//! the million actually costs an attacker something, and that making it cost
//! does not lock the owner out of their own account.

#![cfg(all(feature = "mfa", feature = "testing"))]

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use seiva::mfa::testing::{
    EchoHasher, InMemoryBackupCodeStore, InMemoryMfaSecretStore, LimiterScript, NotSealed,
    ScriptedRateLimitStore,
};
use seiva::mfa::throttle::{GuessBudget, Purpose, Throttle, ThrottlePolicy};
use seiva::mfa::{
    BackupCode, Mfa, MfaError, MfaPolicy, MfaSecretStore, Provisioning, Totp, TotpSecret,
};
use seiva_core::ports::{Clock, RateLimitStore};
use seiva_core::testing::{FixedClock, InMemoryRateLimitStore};

type Factor = Mfa<InMemoryMfaSecretStore, InMemoryBackupCodeStore, NotSealed, FixedClock>;

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn bare(clock: FixedClock) -> Factor {
    Mfa::unthrottled(
        InMemoryMfaSecretStore::new(),
        InMemoryBackupCodeStore::new(),
        NotSealed,
        clock,
        MfaPolicy::new(),
    )
}

fn throttled(clock: FixedClock, throttle: Throttle) -> Factor {
    bare(clock).with_throttle(throttle)
}

/// A policy where every purpose allows `attempts` per five minutes — short
/// enough to exhaust in a test, long enough that nothing rolls over mid-test.
fn tight(attempts: u32) -> ThrottlePolicy {
    let budget = GuessBudget::new(attempts, Duration::from_secs(300));
    ThrottlePolicy::default()
        .with_budget(Purpose::Enrolment, budget)
        .with_budget(Purpose::Verify, budget)
        .with_budget(Purpose::StepUp, budget)
        .with_budget(Purpose::BackupCode, budget)
}

fn provisioning() -> Provisioning {
    Provisioning::new("Delonix Seiva", "ana@acme.example").expect("non-empty")
}

fn secret_from_uri(uri: &str) -> TotpSecret {
    let encoded = uri
        .split("secret=")
        .nth(1)
        .expect("the URI carries a secret")
        .split('&')
        .next()
        .expect("the parameter ends");
    let bytes = data_encoding::BASE32_NOPAD
        .decode(encoded.as_bytes())
        .expect("base32");
    TotpSecret::new(bytes).expect("a secret")
}

/// Enrols `subject`, returning the secret a phone would hold and the recovery
/// codes. Enrolment itself spends the [`Purpose::Enrolment`] budget, so a test
/// that counts calls sees one.
///
/// Advances the clock one step before returning: `confirm_enrolment` records the
/// counter it accepted, so the very next `verify` with that same step's code is a
/// replay and is refused on its own merits, before any budget is consulted.
async fn enrol(mfa: &Factor, subject: &str, clock: &FixedClock) -> (TotpSecret, Vec<BackupCode>) {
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
    clock.advance(Duration::from_secs(30));
    (secret, armed.backup_codes)
}

/// Moves past the current time-step, so the next code is not a replay of the
/// last one this factor accepted.
fn next_step(clock: &FixedClock) {
    clock.advance(Duration::from_secs(30));
}

fn code_for(secret: &TotpSecret, clock: &FixedClock) -> String {
    Totp::standard()
        .code_at(secret, clock.now())
        .expect("a code")
}

// ---------------------------------------------------------------------------
// What the crate did before this slice, stated as a test so nobody composes it
// by accident.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_factor_with_no_throttle_accepts_every_guess() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = bare(clock.clone());
    enrol(&mfa, "ana", &clock).await;

    // Two hundred wrong codes, no limit reached. At one request per millisecond
    // a six-digit space falls in under twenty minutes, which is what ADR 0036
    // meant by "a deployment that composed this as-is would be brute-forceable".
    for attempt in 0..200 {
        let error = mfa
            .verify("ana", "000000")
            .await
            .expect_err("a wrong code is refused");
        assert!(
            matches!(error, MfaError::IncorrectCode),
            "attempt {attempt} reported {error}"
        );
    }
    assert!(mfa.throttle().is_none(), "nothing is attached by default");
}

// ---------------------------------------------------------------------------
// The budget.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_budget_runs_out_and_then_even_a_correct_code_is_refused() {
    let clock = FixedClock::at(at(1_700_000_000));
    let store = Arc::new(InMemoryRateLimitStore::new());
    let mfa = throttled(
        clock.clone(),
        Throttle::new(store, "acme").with_policy(tight(3)),
    );
    let (secret, _) = enrol(&mfa, "ana", &clock).await;

    for attempt in 0..3 {
        let error = mfa.verify("ana", "000000").await.expect_err("wrong");
        assert!(
            matches!(error, MfaError::IncorrectCode),
            "attempt {attempt} reported {error}"
        );
    }

    // The fourth attempt carries the code the owner's phone is showing. It is
    // still refused: the budget counts attempts, and the attacker who spent it
    // was not the owner. This is the trade the module documents.
    let correct = code_for(&secret, &clock);
    match mfa.verify("ana", &correct).await.expect_err("spent") {
        MfaError::Throttled { retry_after } => {
            assert!(retry_after <= Duration::from_secs(300), "{retry_after:?}");
            assert!(retry_after > Duration::ZERO, "a zero wait is not a wait");
        }
        other => panic!("expected Throttled, got {other}"),
    }
}

#[tokio::test]
async fn the_throttle_is_spent_before_the_secret_is_read() {
    let clock = FixedClock::at(at(1_700_000_000));
    let store = Arc::new(ScriptedRateLimitStore::limiting(Duration::from_secs(42)));
    let mfa = throttled(clock, Throttle::new(store, "acme"));

    // Nobody is enrolled. A throttle consulted after the secret lookup would
    // answer `NotEnrolled` here and hand an attacker an account-enumeration
    // oracle that survives the rate limit.
    let error = mfa.verify("nobody-at-all", "000000").await.expect_err("no");
    assert!(matches!(error, MfaError::Throttled { .. }), "{error}");
    assert_eq!(error.public_reason(), "too_many_attempts");
}

#[tokio::test]
async fn an_enrolled_and_an_unenrolled_subject_are_told_the_same_thing() {
    let clock = FixedClock::at(at(1_700_000_000));
    let store = Arc::new(ScriptedRateLimitStore::permitting());
    let mfa = throttled(
        clock.clone(),
        Throttle::new(Arc::clone(&store) as Arc<dyn RateLimitStore>, "acme"),
    );
    // `ana` is really enrolled and `ghost` really is not, so the comparison is
    // between two different states of the secret store and not between two
    // strangers.
    enrol(&mfa, "ana", &clock).await;
    assert!(mfa.secrets().get("ana").await.expect("store").is_some());
    assert!(mfa.secrets().get("ghost").await.expect("store").is_none());

    store.set_script(LimiterScript::Limit(Duration::from_secs(42)));
    let enrolled = mfa.verify("ana", "000000").await.expect_err("limited");
    let unknown = mfa.verify("ghost", "000000").await.expect_err("limited");
    assert_eq!(enrolled.public_reason(), unknown.public_reason());
    assert_eq!(enrolled.to_string(), unknown.to_string());
}

// ---------------------------------------------------------------------------
// Lockout: the failure mode a throttle introduces.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn draining_the_sign_in_budget_leaves_the_recovery_codes_usable() {
    let clock = FixedClock::at(at(1_700_000_000));
    let store = Arc::new(InMemoryRateLimitStore::new());
    let mfa = throttled(
        clock.clone(),
        Throttle::new(store, "acme").with_policy(tight(1)),
    );
    let (_, codes) = enrol(&mfa, "ana", &clock).await;

    mfa.verify("ana", "000000").await.expect_err("wrong");
    assert!(
        matches!(
            mfa.verify("ana", "000000").await.expect_err("spent"),
            MfaError::Throttled { .. }
        ),
        "the sign-in budget is spent"
    );

    // One shared counter would have locked the owner out of the only door left.
    mfa.redeem_backup_code("ana", &codes[0], &EchoHasher)
        .await
        .expect("recovery still works");
}

#[tokio::test]
async fn draining_one_subjects_budget_does_not_touch_another() {
    let clock = FixedClock::at(at(1_700_000_000));
    let store = Arc::new(InMemoryRateLimitStore::new());
    let mfa = throttled(
        clock.clone(),
        Throttle::new(store, "acme").with_policy(tight(1)),
    );
    let (ana_secret, _) = enrol(&mfa, "ana", &clock).await;
    let (bob_secret, _) = enrol(&mfa, "bob", &clock).await;

    mfa.verify("ana", "000000").await.expect_err("wrong");
    assert!(matches!(
        mfa.verify("ana", &code_for(&ana_secret, &clock))
            .await
            .expect_err("spent"),
        MfaError::Throttled { .. }
    ));

    mfa.verify("bob", &code_for(&bob_secret, &clock))
        .await
        .expect("bob is untouched");
}

#[tokio::test]
async fn the_namespace_is_the_tenant_boundary() {
    let clock = FixedClock::at(at(1_700_000_000));
    // One shared limiter, as a cluster has: the separation has to come from the
    // key, not from the store.
    let store: Arc<dyn RateLimitStore> = Arc::new(InMemoryRateLimitStore::new());
    let acme = throttled(
        clock.clone(),
        Throttle::new(Arc::clone(&store), "acme").with_policy(tight(1)),
    );
    let globex = throttled(
        clock.clone(),
        Throttle::new(Arc::clone(&store), "globex").with_policy(tight(1)),
    );
    let (_, _) = enrol(&acme, "ana", &clock).await;
    let (secret, _) = enrol(&globex, "ana", &clock).await;

    acme.verify("ana", "000000").await.expect_err("wrong");
    assert!(matches!(
        acme.verify("ana", "000000").await.expect_err("spent"),
        MfaError::Throttled { .. }
    ));

    // The same subject name under another tenant is another person.
    globex
        .verify("ana", &code_for(&secret, &clock))
        .await
        .expect("a different tenant, a different counter");
}

// ---------------------------------------------------------------------------
// Failing closed.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_limiter_that_cannot_be_reached_refuses_the_attempt() {
    let clock = FixedClock::at(at(1_700_000_000));
    let store = Arc::new(ScriptedRateLimitStore::permitting());
    let mfa = throttled(
        clock.clone(),
        Throttle::new(Arc::clone(&store) as Arc<dyn RateLimitStore>, "acme"),
    );
    let (secret, _) = enrol(&mfa, "ana", &clock).await;
    mfa.verify("ana", &code_for(&secret, &clock))
        .await
        .expect("a healthy limiter permits");
    next_step(&clock);

    // Same factor, same subject, a code the owner's phone is showing — and a
    // limiter that has gone down.
    store.set_script(LimiterScript::Fail("redis: connection refused".into()));
    let error = mfa
        .verify("ana", &code_for(&secret, &clock))
        .await
        .expect_err("fails closed");
    assert!(
        matches!(error, MfaError::Store(_)),
        "an unthrottled verification is worse than a refused one, got {error}"
    );
    assert_eq!(error.public_reason(), "temporarily_unavailable");

    // Enrolment is refused on the same grounds: arming a factor nobody could
    // throttle is arming a brute-forceable one.
    let error = mfa
        .begin_enrolment("bob", &provisioning())
        .await
        .expect("begin stores nothing and consults no limiter");
    let code = Totp::standard()
        .code_at(&secret_from_uri(error.uri()), clock.now())
        .expect("a code");
    let refused = mfa
        .confirm_enrolment(&error, &code, &EchoHasher)
        .await
        .expect_err("confirm is throttled, so it fails closed too");
    assert!(matches!(refused, MfaError::Store(_)), "{refused}");
}

// ---------------------------------------------------------------------------
// What the throttle actually asks the limiter.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn every_code_accepting_entry_point_spends_its_own_budget() {
    let clock = FixedClock::at(at(1_700_000_000));
    let store = Arc::new(ScriptedRateLimitStore::permitting());
    let mfa = throttled(
        clock.clone(),
        Throttle::new(Arc::clone(&store) as Arc<dyn RateLimitStore>, "acme"),
    );
    let (secret, codes) = enrol(&mfa, "ana", &clock).await;

    mfa.verify("ana", &code_for(&secret, &clock))
        .await
        .expect("verify");
    next_step(&clock);
    let challenge = mfa.challenge("ana", "delete-account");
    mfa.verify_step_up(&challenge, &code_for(&secret, &clock))
        .await
        .expect("step up");
    mfa.redeem_backup_code("ana", &codes[0], &EchoHasher)
        .await
        .expect("redeem");

    let defaults = ThrottlePolicy::default();
    assert_eq!(
        store.calls(),
        vec![
            (
                "mfa:acme:enrolment:ana".to_string(),
                defaults.budget(Purpose::Enrolment).attempts(),
                defaults.budget(Purpose::Enrolment).window()
            ),
            (
                "mfa:acme:verify:ana".to_string(),
                defaults.budget(Purpose::Verify).attempts(),
                defaults.budget(Purpose::Verify).window()
            ),
            (
                "mfa:acme:step-up:ana".to_string(),
                defaults.budget(Purpose::StepUp).attempts(),
                defaults.budget(Purpose::StepUp).window()
            ),
            (
                "mfa:acme:backup-code:ana".to_string(),
                defaults.budget(Purpose::BackupCode).attempts(),
                defaults.budget(Purpose::BackupCode).window()
            ),
        ],
        "four entry points, four separate counters, one call each"
    );
}

#[tokio::test]
async fn a_step_up_does_not_spend_the_sign_in_budget() {
    let clock = FixedClock::at(at(1_700_000_000));
    let store = Arc::new(InMemoryRateLimitStore::new());
    let mfa = throttled(
        clock.clone(),
        Throttle::new(store, "acme").with_policy(tight(1)),
    );
    let (secret, _) = enrol(&mfa, "ana", &clock).await;

    // The sign-in budget is spent outright.
    mfa.verify("ana", &code_for(&secret, &clock))
        .await
        .expect("the one attempt");
    assert!(matches!(
        mfa.verify("ana", "000000").await.expect_err("spent"),
        MfaError::Throttled { .. }
    ));

    // A step-up still works: delegating to `verify` would have charged both.
    next_step(&clock);
    let challenge = mfa.challenge("ana", "rotate-keys");
    let proof = mfa
        .verify_step_up(&challenge, &code_for(&secret, &clock))
        .await
        .expect("step-up has its own budget");
    assert_eq!(proof.action(), "rotate-keys");
}

#[tokio::test]
async fn an_expired_challenge_costs_no_budget() {
    let clock = FixedClock::at(at(1_700_000_000));
    let store = Arc::new(ScriptedRateLimitStore::permitting());
    let mfa = throttled(
        clock.clone(),
        Throttle::new(Arc::clone(&store) as Arc<dyn RateLimitStore>, "acme"),
    );
    let (secret, _) = enrol(&mfa, "ana", &clock).await;
    let challenge = mfa.challenge("ana", "delete-account");
    clock.advance(MfaPolicy::new().step_up_lifetime() + Duration::from_secs(1));

    let error = mfa
        .verify_step_up(&challenge, &code_for(&secret, &clock))
        .await
        .expect_err("expired");
    assert!(matches!(error, MfaError::ChallengeExpired), "{error}");
    assert_eq!(
        store.keys(),
        vec!["mfa:acme:enrolment:ana".to_string()],
        "replaying a captured stale challenge must not drain a live budget"
    );
}

// ---------------------------------------------------------------------------
// The surface.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn single_tenant_says_so_in_the_key() {
    let store = Arc::new(ScriptedRateLimitStore::permitting());
    let throttle = Throttle::single_tenant(Arc::clone(&store) as Arc<dyn RateLimitStore>);
    assert_eq!(throttle.namespace(), "global");

    throttle
        .spend(Purpose::Verify, "ana")
        .await
        .expect("permitted");
    assert_eq!(store.keys(), vec!["mfa:global:verify:ana".to_string()]);
}

#[tokio::test]
async fn a_subject_carrying_a_colon_cannot_collide_with_another_key() {
    let store = Arc::new(ScriptedRateLimitStore::permitting());
    let throttle = Throttle::new(Arc::clone(&store) as Arc<dyn RateLimitStore>, "acme");
    throttle
        .spend(Purpose::Verify, "tenant:ana")
        .await
        .expect("permitted");
    throttle
        .spend(Purpose::BackupCode, "ana")
        .await
        .expect("permitted");

    let keys = store.keys();
    assert_eq!(keys[0], "mfa:acme:verify:tenant:ana");
    assert_eq!(keys[1], "mfa:acme:backup-code:ana");
    assert_ne!(
        keys[0], keys[1],
        "the subject is last, so it cannot collide"
    );
}

#[test]
fn attaching_a_throttle_costs_the_factor_none_of_its_auto_traits() {
    fn assert_unwind_safe<T: std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}

    // `Throttle` holds an `Arc<dyn RateLimitStore>`, which is neither; auto
    // traits propagate through fields, so without the explicit impls on
    // `Throttle` a factor lost both the moment a limiter was attached. The
    // workspace's semver gate reports that as a breaking change, and it is one a
    // caller never agreed to pay for wiring up a throttle. Pinned here so a
    // future field does not take them away again in silence.
    assert_unwind_safe::<Throttle>();
    assert_unwind_safe::<ThrottlePolicy>();
    assert_unwind_safe::<GuessBudget>();
    assert_unwind_safe::<Mfa<(), (), (), ()>>();
}

#[test]
#[should_panic(expected = "a guess budget of zero refuses everyone")]
fn a_budget_of_zero_is_refused_loudly() {
    let _ = GuessBudget::new(0, Duration::from_secs(60));
}

#[test]
fn the_default_budgets_are_sized_for_a_human() {
    let defaults = ThrottlePolicy::default();
    let verify = defaults.budget(Purpose::Verify);
    assert_eq!(verify.attempts(), 10);
    assert_eq!(verify.window(), Duration::from_secs(300));

    // Ten per five minutes against a six-digit space: a full sweep needs roughly
    // a year of uninterrupted pounding.
    let per_day = u64::from(verify.attempts()) * 86_400 / verify.window().as_secs();
    assert!(
        1_000_000 / per_day > 300,
        "a sweep takes {} days",
        1_000_000 / per_day
    );

    // Recovery is the last door: fewer attempts, longer window.
    let backup = defaults.budget(Purpose::BackupCode);
    assert!(backup.attempts() < verify.attempts());
    assert!(backup.window() > verify.window());
}

// --- the composition states its own choice -----------------------------------

#[tokio::test]
async fn the_one_line_composition_arms_the_same_throttle_as_the_builder() {
    // `Mfa::throttled` has to *be* the builder, not merely resemble it: a second
    // way to attach a limiter that attached it slightly differently would be a
    // worse outcome than having only one.
    let clock = FixedClock::at(at(1_700_000_000));
    let policy = tight(2);

    let built_in_one_line = Mfa::throttled(
        InMemoryMfaSecretStore::new(),
        InMemoryBackupCodeStore::new(),
        NotSealed,
        clock.clone(),
        MfaPolicy::new(),
        Throttle::new(Arc::new(InMemoryRateLimitStore::new()), "acme").with_policy(policy),
    );
    let built_in_stages = throttled(
        clock.clone(),
        Throttle::new(Arc::new(InMemoryRateLimitStore::new()), "acme").with_policy(policy),
    );

    for mfa in [&built_in_one_line, &built_in_stages] {
        assert!(mfa.throttle().is_some(), "both arm a limiter");
        assert_eq!(mfa.throttle().expect("armed").namespace(), "acme");
        enrol(mfa, "ana", &clock).await;
        for _ in 0..2 {
            assert!(matches!(
                mfa.verify("ana", "000000").await.expect_err("wrong"),
                MfaError::IncorrectCode
            ));
        }
        assert!(
            matches!(
                mfa.verify("ana", "000000").await.expect_err("spent"),
                MfaError::Throttled { .. }
            ),
            "both run out after the same two attempts"
        );
    }
}

#[tokio::test]
async fn the_unthrottled_composition_is_named_and_counts_nothing() {
    // The escape hatch stays open — something in front may already be counting —
    // and `throttle()` answers `None` so a composition root can assert its own
    // wiring instead of trusting that it remembered.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = Mfa::unthrottled(
        InMemoryMfaSecretStore::new(),
        InMemoryBackupCodeStore::new(),
        NotSealed,
        clock.clone(),
        MfaPolicy::new(),
    );
    enrol(&mfa, "ana", &clock).await;

    assert!(mfa.throttle().is_none());
    for _ in 0..40 {
        assert!(matches!(
            mfa.verify("ana", "000000").await.expect_err("wrong"),
            MfaError::IncorrectCode
        ));
    }
}

#[tokio::test]
#[allow(deprecated)]
async fn the_retired_constructor_still_builds_an_unthrottled_factor() {
    // Used on purpose: the deprecation promises one more minor version of the old
    // spelling, and a promise nothing exercises is a promise that breaks quietly.
    // It must also keep meaning what it meant — silently *arming* a throttle here
    // would change behaviour under a message that only mentions a rename.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = Mfa::new(
        InMemoryMfaSecretStore::new(),
        InMemoryBackupCodeStore::new(),
        NotSealed,
        clock.clone(),
        MfaPolicy::new(),
    );
    enrol(&mfa, "ana", &clock).await;

    assert!(
        mfa.throttle().is_none(),
        "the old spelling is the unthrottled one, which is why it is deprecated"
    );
    assert!(matches!(
        mfa.verify("ana", "000000").await.expect_err("wrong"),
        MfaError::IncorrectCode
    ));
}

#[tokio::test]
async fn the_wait_a_caller_is_told_is_the_limiters_own_answer() {
    // Everything else here pins *that* a spent budget refuses. This pins the
    // number that travels with the refusal, because a transport renders it into
    // a `Retry-After` header and a client sleeps on it. A window this crate
    // invented from its own policy would look right in every test above — the
    // range assertion in `the_budget_runs_out_and_then_even_a_correct_code_is_refused`
    // accepts any wait up to the policy window — and would still be a lie in a
    // cluster, where the limiter keeps the only window that exists: ours is a
    // local guess at a counter several nodes share.
    let clock = FixedClock::at(at(1_700_000_000));
    let store = Arc::new(ScriptedRateLimitStore::limiting(Duration::from_secs(77)));
    let mfa = throttled(
        clock.clone(),
        Throttle::new(Arc::clone(&store) as Arc<dyn RateLimitStore>, "acme"),
    );

    // 77 s is not a number this crate could have reached by accident: the default
    // `Verify` window is 300 s and the `BackupCode` one 3600 s.
    match mfa.verify("ana", "000000").await.expect_err("limited") {
        MfaError::Throttled { retry_after } => assert_eq!(
            retry_after,
            Duration::from_secs(77),
            "the limiter said 77 s; anything else is this crate guessing"
        ),
        other => panic!("expected Throttled, got {other}"),
    }

    // And it is read from the answer each time, not captured once. A second,
    // different answer has to arrive just as whole — which also rules out a
    // constant that happens to be 77.
    store.set_script(LimiterScript::Limit(Duration::from_secs(9)));
    match mfa.verify("ana", "000000").await.expect_err("limited") {
        MfaError::Throttled { retry_after } => assert_eq!(
            retry_after,
            Duration::from_secs(9),
            "the second answer must travel too"
        ),
        other => panic!("expected Throttled, got {other}"),
    }

    // The same answer reaches the step-up path, which has its own budget and so
    // its own call into the limiter.
    let challenge = mfa.challenge("ana", "billing.payout");
    match mfa
        .verify_step_up(&challenge, "000000")
        .await
        .expect_err("limited")
    {
        MfaError::Throttled { retry_after } => assert_eq!(
            retry_after,
            Duration::from_secs(9),
            "a second purpose must not fall back to its policy window"
        ),
        other => panic!("expected Throttled, got {other}"),
    }
}
