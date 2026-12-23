//! Where ADR 0037's passkey meets ADR 0036's step-up and mandatory policy.
//!
//! The two crates could not meet before this slice, and not by oversight:
//! `seiva-auth-webauthn` is outside the workspace (Rust 1.89, MPL-2.0), so the
//! dependency can only run passkeys → this crate. These tests drive the side
//! that lives here, with a stand-in for the far side, and they are mostly about
//! the ways a seam like this is dangerous rather than the way it works: a proof
//! minted for the wrong subject, a factor that reports presence instead of
//! verification, and a directory that is *down* being read as a directory that
//! said no.

#![cfg(all(feature = "mfa", feature = "testing"))]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use seiva::mfa::testing::{
    EchoHasher, InMemoryBackupCodeStore, InMemoryMfaSecretStore, NotSealed,
};
use seiva::mfa::{
    Admission, EnrolledFactor, FactorKind, Mfa, MfaError, MfaPolicy, Provisioning, Totp,
    TotpSecret, VerifiedElsewhere, ENROLMENT_ACTIONS,
};
use seiva_core::ports::{Clock, PortResult};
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

async fn enrol(mfa: &Factor, subject: &str, clock: &FixedClock) {
    let provisioning = Provisioning::new("Delonix Seiva", "ana@acme.example").expect("non-empty");
    let pending = mfa
        .begin_enrolment(subject, &provisioning)
        .await
        .expect("begin");
    let encoded = pending
        .uri()
        .split("secret=")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .expect("a secret parameter");
    let secret = TotpSecret::from_base32(encoded).expect("the URI's own base32");
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");
    mfa.confirm_enrolment(&pending, &code, &EchoHasher)
        .await
        .expect("confirm");
}

/// A stand-in for a passkey directory: says who is enrolled, counts the asking,
/// and can be told to fail the way a store that is down fails.
struct Directory {
    enrolled: Vec<String>,
    asked: AtomicUsize,
    down: bool,
}

impl Directory {
    fn holding(subjects: &[&str]) -> Self {
        Self {
            enrolled: subjects.iter().map(|s| (*s).to_owned()).collect(),
            asked: AtomicUsize::new(0),
            down: false,
        }
    }

    fn down() -> Self {
        Self {
            enrolled: Vec::new(),
            asked: AtomicUsize::new(0),
            down: true,
        }
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl EnrolledFactor for Directory {
    fn kind(&self) -> FactorKind {
        FactorKind::Passkey
    }

    async fn is_enrolled(&self, subject: &str) -> PortResult<bool> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.down {
            return Err("the passkey store is unreachable".into());
        }
        Ok(self.enrolled.iter().any(|s| s == subject))
    }
}

// --- the seam itself ----------------------------------------------------------

#[tokio::test]
async fn a_passkey_satisfies_a_step_up_and_the_proof_remembers_which_factor() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone(), MfaPolicy::new());

    let challenge = mfa.challenge("ana", "billing.export");
    let verified = VerifiedElsewhere::passkey("ana", true);
    let proof = challenge
        .satisfied_by(&verified, clock.now())
        .expect("a verified passkey for this subject satisfies the challenge");

    assert!(
        proof.authorises("ana", "billing.export", clock.now()),
        "the proof a passkey mints must authorise exactly what the challenge named"
    );
    assert_eq!(
        proof.factor(),
        FactorKind::Passkey,
        "a proof that cannot say it came from a passkey makes the audit line \
         identical to a phished code's"
    );
    assert!(
        proof.factor().is_phishing_resistant(),
        "the whole reason to prefer a passkey"
    );
}

#[tokio::test]
async fn a_code_mints_a_proof_that_says_totp_and_is_not_phishing_resistant() {
    // The two paths must be distinguishable at the proof, not only at the call
    // site: a route that wants a hardware key for a destructive action reads this.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone(), MfaPolicy::new());

    let provisioning = Provisioning::new("Delonix Seiva", "ana@acme.example").expect("non-empty");
    let pending = mfa
        .begin_enrolment("ana", &provisioning)
        .await
        .expect("begin");
    let encoded = pending
        .uri()
        .split("secret=")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .expect("a secret parameter");
    let secret = TotpSecret::from_base32(encoded).expect("the URI's own base32");
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");
    mfa.confirm_enrolment(&pending, &code, &EchoHasher)
        .await
        .expect("confirm");

    // A new step: the enrolling code is spent, and a replay inside the same step
    // is refused — which is ADR 0036 working, not the test being awkward.
    clock.advance(Duration::from_secs(30));

    let challenge = mfa.challenge("ana", "billing.export");
    let fresh = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");
    let proof = mfa
        .verify_step_up(&challenge, &fresh)
        .await
        .expect("a fresh code satisfies the step-up");

    assert_eq!(
        proof.factor(),
        FactorKind::Totp,
        "the code path must label its own proof"
    );
    assert!(
        !proof.factor().is_phishing_resistant(),
        "a code the user retypes is exactly what a convincing copy of the page \
         harvests"
    );
}

// --- the ways it is dangerous ---------------------------------------------------

#[tokio::test]
async fn a_passkey_for_another_subject_does_not_satisfy_this_challenge() {
    // The sharp one. A passkey assertion is valid — correctly signed, correct
    // origin, counter advanced — and belongs to somebody else. If the seam read
    // only "a passkey was verified", Mallory's own key would satisfy Ana's
    // challenge, and the step-up would authorise an action on Ana's account.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone(), MfaPolicy::new());

    let challenge = mfa.challenge("ana", "billing.export");
    let mallorys = VerifiedElsewhere::passkey("mallory", true);

    let refused = challenge
        .satisfied_by(&mallorys, clock.now())
        .expect_err("another subject's passkey must not satisfy this challenge");
    assert!(
        matches!(refused, MfaError::FactorSubjectMismatch),
        "got {refused:?}"
    );
    assert_eq!(
        refused.public_reason(),
        "challenge_invalid",
        "the client is told to start over, and not whether the subject it named \
         exists or what it has armed"
    );
}

#[tokio::test]
async fn presence_without_user_verification_is_refused() {
    // ADR 0037 requires user verification on both ceremonies, so this should
    // never arrive. It is refused anyway: the day that requirement is relaxed
    // upstream, a touch on a key left in a laptop must not step up a payment.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone(), MfaPolicy::new());

    let challenge = mfa.challenge("ana", "billing.export");
    let present_only = VerifiedElsewhere::passkey("ana", false);

    let refused = challenge
        .satisfied_by(&present_only, clock.now())
        .expect_err("presence is not verification");
    assert!(
        matches!(refused, MfaError::UserNotVerified),
        "got {refused:?}"
    );
}

#[tokio::test]
async fn an_expired_challenge_is_not_satisfied_by_a_passkey_either() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone(), MfaPolicy::new());

    let challenge = mfa.challenge("ana", "billing.export");
    let verified = VerifiedElsewhere::passkey("ana", true);
    clock.advance(MfaPolicy::new().step_up_lifetime() + Duration::from_secs(1));

    let refused = challenge
        .satisfied_by(&verified, clock.now())
        .expect_err("a lapsed challenge is lapsed whatever satisfies it");
    assert!(
        matches!(refused, MfaError::ChallengeExpired),
        "got {refused:?}"
    );
}

#[tokio::test]
async fn expiry_is_read_before_the_subject() {
    // Same order as `verify_step_up`: the cheap check that tells the caller only
    // what the challenge it already holds says, before anything about who the far
    // side verified. A stale challenge must not become a way to ask whether a
    // given subject's assertion would have matched.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone(), MfaPolicy::new());

    let challenge = mfa.challenge("ana", "billing.export");
    let mallorys = VerifiedElsewhere::passkey("mallory", true);
    clock.advance(MfaPolicy::new().step_up_lifetime() + Duration::from_secs(1));

    let refused = challenge
        .satisfied_by(&mallorys, clock.now())
        .expect_err("expired");
    assert!(
        matches!(refused, MfaError::ChallengeExpired),
        "expiry comes first, so the answer says nothing about the subject; got \
         {refused:?}"
    );
}

#[tokio::test]
async fn a_passkey_proof_does_not_authorise_a_different_action() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone(), MfaPolicy::new());

    let proof = mfa
        .challenge("ana", "avatar.change")
        .satisfied_by(&VerifiedElsewhere::passkey("ana", true), clock.now())
        .expect("satisfied");

    assert!(proof.authorises("ana", "avatar.change", clock.now()));
    assert!(
        !proof.authorises("ana", "organisation.delete", clock.now()),
        "a passkey stepped up for one action must not reach another, exactly as \
         a code may not"
    );
    assert!(
        !proof.authorises("mallory", "avatar.change", clock.now()),
        "nor another subject"
    );
}

#[test]
fn the_factor_words_are_stable_and_the_passkey_is_the_resistant_one() {
    assert_eq!(FactorKind::Totp.as_str(), "totp");
    assert_eq!(FactorKind::Passkey.as_str(), "passkey");
    assert!(!FactorKind::Totp.is_phishing_resistant());
    assert!(FactorKind::Passkey.is_phishing_resistant());
    assert_ne!(
        VerifiedElsewhere::passkey("ana", true).kind(),
        FactorKind::Totp,
        "the external path offers no TOTP constructor: a `totp(..)` here would \
         mint the proof `verify_step_up` charges a code for"
    );
}

// --- the mandatory policy, across factors -----------------------------------------

#[tokio::test]
async fn a_subject_whose_only_factor_is_a_passkey_is_admitted() {
    // Without this, the day an organisation turns the flag on, every passkey user
    // is sent to enrol a weaker factor they do not need.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock, MfaPolicy::new().mandatory(true));
    let passkeys = Directory::holding(&["ana"]);

    assert_eq!(
        mfa.admit("ana", "billing.export")
            .await
            .expect("a decision"),
        Admission::EnrolmentRequired,
        "this crate's own store knows nothing about Ana, which is the gap"
    );
    assert_eq!(
        mfa.admit_across("ana", "billing.export", &[&passkeys])
            .await
            .expect("a decision"),
        Admission::Satisfied,
        "counting the passkey closes it"
    );
    assert_eq!(
        passkeys.asked(),
        1,
        "asked once, after this crate's own store"
    );
}

#[tokio::test]
async fn a_subject_with_no_factor_at_all_still_has_to_enrol() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock, MfaPolicy::new().mandatory(true));
    let passkeys = Directory::holding(&["bruno"]);

    assert_eq!(
        mfa.admit_across("ana", "billing.export", &[&passkeys])
            .await
            .expect("a decision"),
        Admission::EnrolmentRequired
    );
    assert_eq!(passkeys.asked(), 1);
}

#[tokio::test]
async fn a_directory_that_is_down_is_not_a_directory_that_said_no() {
    // The outage rule. Reading a failure as "not enrolled" would mean the hour a
    // passkey store is unreachable is the hour the whole organisation is told to
    // enrol a TOTP factor — an outage turning itself into a fleet-wide downgrade.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock, MfaPolicy::new().mandatory(true));
    let passkeys = Directory::down();

    let failed = mfa
        .admit_across("ana", "billing.export", &[&passkeys])
        .await
        .expect_err("a store that failed must surface, not decide");
    assert!(matches!(failed, MfaError::Store(_)), "got {failed:?}");
    assert_eq!(failed.public_reason(), "temporarily_unavailable");
}

#[tokio::test]
async fn this_crates_own_factor_ends_the_walk_before_any_directory_is_asked() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone(), MfaPolicy::new().mandatory(true));
    enrol(&mfa, "ana", &clock).await;
    let passkeys = Directory::holding(&["ana"]);

    assert_eq!(
        mfa.admit_across("ana", "billing.export", &[&passkeys])
            .await
            .expect("a decision"),
        Admission::Satisfied
    );
    assert_eq!(
        passkeys.asked(),
        0,
        "the store that is already open answers first; a product that puts a \
         remote directory in the list should not pay for it on every request"
    );
}

#[tokio::test]
async fn the_first_armed_factor_ends_the_walk() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock, MfaPolicy::new().mandatory(true));
    let first = Directory::holding(&["ana"]);
    let second = Directory::holding(&["ana"]);

    assert_eq!(
        mfa.admit_across("ana", "billing.export", &[&first, &second])
            .await
            .expect("a decision"),
        Admission::Satisfied
    );
    assert_eq!(first.asked(), 1);
    assert_eq!(
        second.asked(),
        0,
        "the order given is the order asked, and the walk stops at the first yes"
    );
}

#[tokio::test]
async fn an_enrolment_action_asks_no_directory_at_all() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock, MfaPolicy::new().mandatory(true));
    let passkeys = Directory::down();

    for action in ENROLMENT_ACTIONS {
        assert_eq!(
            mfa.admit_across("ana", action, &[&passkeys])
                .await
                .expect("a decision"),
            Admission::Satisfied,
            "{action} must stay reachable"
        );
    }
    assert_eq!(
        passkeys.asked(),
        0,
        "a down directory must not be able to break the enrolment flow, which is \
         the one flow a locked-out user has"
    );
}

#[tokio::test]
async fn an_optional_policy_asks_no_directory_either() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock, MfaPolicy::new());
    let passkeys = Directory::down();

    assert_eq!(
        mfa.admit_across("ana", "billing.export", &[&passkeys])
            .await
            .expect("a decision"),
        Admission::Satisfied
    );
    assert_eq!(passkeys.asked(), 0, "nothing to decide, so nothing to ask");
}

#[tokio::test]
async fn an_arc_wrapped_directory_answers_for_the_one_inside() {
    // A product holds its directories behind `Arc`; without the blanket impl it
    // would have to deref them by hand at every call site, which is the kind of
    // friction that ends in someone passing an empty slice.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock, MfaPolicy::new().mandatory(true));
    let shared: Arc<Directory> = Arc::new(Directory::holding(&["ana"]));

    assert_eq!(shared.kind(), FactorKind::Passkey);
    assert_eq!(
        mfa.admit_across("ana", "billing.export", &[&shared])
            .await
            .expect("a decision"),
        Admission::Satisfied
    );
    assert_eq!(shared.asked(), 1);
}
