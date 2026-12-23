//! ADR 0036's mandatory policy, made to mean something.
//!
//! `MfaPolicy::mandatory` was readable and unread: an operator who set it
//! believed the organisation was protected, and the only thing that had changed
//! was a boolean in a struct. These tests measure the gate that reads it — and,
//! more importantly, the one way such a gate goes wrong badly enough to be worse
//! than none: locking every existing user out of the flow that would let them
//! comply.

#![cfg(all(feature = "mfa", feature = "testing"))]

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use seiva::mfa::testing::{
    EchoHasher, InMemoryBackupCodeStore, InMemoryMfaSecretStore, NotSealed,
};
use seiva::mfa::{
    is_enrolment_action, Admission, Mfa, MfaPolicy, Provisioning, Totp, TotpSecret, DISARM_ACTION,
    ENROLMENT_ACTIONS,
};
use seiva_core::ports::Clock;
use seiva_core::testing::FixedClock;

type Factor = Mfa<InMemoryMfaSecretStore, InMemoryBackupCodeStore, NotSealed, FixedClock>;

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn factor(clock: FixedClock, policy: MfaPolicy) -> Factor {
    Mfa::unthrottled(
        InMemoryMfaSecretStore::new(),
        InMemoryBackupCodeStore::new(),
        NotSealed,
        clock,
        policy,
    )
}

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

async fn enrol(mfa: &Factor, subject: &str, clock: &FixedClock) {
    let pending = mfa
        .begin_enrolment(subject, &provisioning())
        .await
        .expect("begin");
    let secret = secret_from_uri(pending.uri());
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");
    mfa.confirm_enrolment(&pending, &code, &EchoHasher)
        .await
        .expect("confirm");
}

// --- the trap -----------------------------------------------------------------

#[tokio::test]
async fn a_mandatory_policy_still_lets_an_unenrolled_user_enrol() {
    // The day the flag goes on, every existing user has no factor. A gate that
    // refused them everything would refuse them the enrolment flow too, and the
    // organisation would have locked itself out with a boolean. This is the test
    // that makes the whole slice worth having.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone(), MfaPolicy::new().mandatory(true));

    for action in ENROLMENT_ACTIONS {
        assert_eq!(
            mfa.admit("ana", action).await.expect("a decision"),
            Admission::Satisfied,
            "a mandatory policy must leave {action} reachable, or nobody can \
             ever comply with it"
        );
    }

    // And the flow actually works end to end while the policy is mandatory.
    enrol(&mfa, "ana", &clock).await;
    assert_eq!(
        mfa.admit("ana", "invoice.read").await.expect("a decision"),
        Admission::Satisfied,
        "having complied, she is in"
    );
}

#[tokio::test]
async fn a_mandatory_policy_refuses_everything_else_to_an_unenrolled_user() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock, MfaPolicy::new().mandatory(true));

    for action in ["invoice.read", "organisation.delete", DISARM_ACTION, ""] {
        assert_eq!(
            mfa.admit("ana", action).await.expect("a decision"),
            Admission::EnrolmentRequired,
            "{action:?} is not an enrolment action"
        );
    }
}

#[tokio::test]
async fn an_optional_policy_admits_everyone() {
    // The default. A framework that quietly required a second factor would break
    // every product that composed it before deciding to.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock, MfaPolicy::new());
    assert!(!MfaPolicy::new().is_mandatory(), "optional by default");

    assert_eq!(
        mfa.admit("ana", "invoice.read").await.expect("a decision"),
        Admission::Satisfied
    );
}

// --- the allowlist is a list, not a prefix ---------------------------------------

#[test]
fn the_allowlist_matches_exactly_and_never_by_prefix() {
    // A prefix rule turns an allowlist into a wildcard that grows by accident:
    // `mfa.enrol.begin.export_secret` would walk straight through it.
    assert!(is_enrolment_action("mfa.enrol.begin"));
    for near_miss in [
        "mfa.enrol.begin.export",
        "mfa.enrol",
        "mfa.enrol.begin ",
        " mfa.enrol.begin",
        "MFA.ENROL.BEGIN",
        "mfa.enrol.confirmation",
        "auth.sign_out.all",
    ] {
        assert!(
            !is_enrolment_action(near_miss),
            "{near_miss:?} is not an enrolment action"
        );
    }
}

#[test]
fn the_allowlist_includes_the_way_out() {
    // A user who can neither comply nor leave has a session that is a trap: the
    // product shows them a wall and no door.
    assert!(
        is_enrolment_action("auth.sign_out"),
        "signing out has to stay reachable"
    );
    assert_eq!(
        ENROLMENT_ACTIONS.len(),
        3,
        "the allowlist is deliberately tiny; adding to it widens what an \
         unenrolled caller may do and belongs in the ADR, not in a patch"
    );
}

// --- the decision follows the store, not a cache ----------------------------------

#[tokio::test]
async fn a_disarmed_user_is_refused_again_on_the_next_request() {
    // The operator path and this gate have to agree: a factor taken off at 10:00
    // must not keep admitting its owner until something expires.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone(), MfaPolicy::new().mandatory(true));
    enrol(&mfa, "ana", &clock).await;
    assert_eq!(
        mfa.admit("ana", "invoice.read").await.expect("a decision"),
        Admission::Satisfied
    );

    mfa.disarm("ana").await.expect("disarmed");

    assert_eq!(
        mfa.admit("ana", "invoice.read").await.expect("a decision"),
        Admission::EnrolmentRequired,
        "the gate reads the store, so a disarm lands on the next request"
    );
    assert_eq!(
        mfa.admit("ana", "mfa.enrol.begin")
            .await
            .expect("a decision"),
        Admission::Satisfied,
        "and she can enrol again rather than being stranded"
    );
}

#[tokio::test]
async fn one_subjects_enrolment_does_not_admit_another() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone(), MfaPolicy::new().mandatory(true));
    enrol(&mfa, "ana", &clock).await;

    assert_eq!(
        mfa.admit("bruno", "invoice.read")
            .await
            .expect("a decision"),
        Admission::EnrolmentRequired,
        "the decision is about this subject, not about whether anybody enrolled"
    );
}

// --- what the caller is told --------------------------------------------------------

#[test]
fn the_client_is_told_to_enrol_and_not_that_something_was_invalid() {
    // A client that reads this as a login failure shows the user an error a
    // login can never fix, and the user retypes their password for ever.
    assert_eq!(Admission::Satisfied.public_reason(), None);
    assert_eq!(
        Admission::EnrolmentRequired.public_reason(),
        Some("mfa_enrolment_required")
    );
    assert!(Admission::Satisfied.is_satisfied());
    assert!(!Admission::EnrolmentRequired.is_satisfied());
}
