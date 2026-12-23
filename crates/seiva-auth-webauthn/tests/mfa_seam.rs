//! The seam to ADR 0036: a passkey satisfying a step-up, and a passkey directory
//! answering the mandatory-policy question.
//!
//! The ceremonies are proved elsewhere (`ceremonies.rs`, against a simulated
//! authenticator). What is proved here is the joint: the one text form the two
//! crates must agree on, and the two ways a directory must *not* answer — a
//! malformed subject and a store that is down both have to fail closed, because
//! "not enrolled" under a mandatory policy means "go and enrol something weaker".

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use uuid::Uuid;

use seiva_auth_mfa::testing::{InMemoryBackupCodeStore, InMemoryMfaSecretStore, NotSealed};
use seiva_auth_mfa::{EnrolledFactor, FactorKind, Mfa, MfaError, MfaPolicy};
use seiva_auth_webauthn::memory::{InMemoryChallengeStore, InMemoryCredentialStore};
use seiva_auth_webauthn::step_up::{step_up_subject, verified};
use seiva_auth_webauthn::{
    Authenticated, CredentialStore, Passkeys, RelyingParty, StoredCredential,
};
use seiva_core::ports::{BoxError, Clock};

const RP_ID: &str = "app.example.test";
const ORIGIN: &str = "https://app.example.test";

struct Frozen(SystemTime);

impl Clock for Frozen {
    fn now(&self) -> SystemTime {
        self.0
    }
}

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn mfa(
    policy: MfaPolicy,
) -> Mfa<InMemoryMfaSecretStore, InMemoryBackupCodeStore, NotSealed, Frozen> {
    Mfa::unthrottled(
        InMemoryMfaSecretStore::new(),
        InMemoryBackupCodeStore::new(),
        NotSealed,
        Frozen(at(1_700_000_000)),
        policy,
    )
}

fn rp() -> RelyingParty {
    RelyingParty {
        id: RP_ID.into(),
        origin: ORIGIN.parse().expect("a URL"),
        name: "Example".into(),
    }
}

fn empty_directory() -> Passkeys<InMemoryCredentialStore, InMemoryChallengeStore> {
    Passkeys::new(
        &rp(),
        InMemoryCredentialStore::new(),
        InMemoryChallengeStore::new(),
    )
    .expect("the origin is the relying party's own")
}

/// A credential store that is down, and counts how often it was reached.
struct DownStore(Arc<AtomicUsize>);

#[async_trait]
impl CredentialStore for DownStore {
    async fn of_subject(&self, _subject: Uuid) -> Result<Vec<StoredCredential>, BoxError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("the credential store is unreachable".into())
    }

    async fn insert(&self, _credential: &StoredCredential) -> Result<(), BoxError> {
        unreachable!("the seam only reads")
    }

    async fn update(&self, _credential: &StoredCredential) -> Result<(), BoxError> {
        unreachable!("the seam only reads")
    }

    async fn remove(&self, _subject: Uuid, _id: &str) -> Result<bool, BoxError> {
        unreachable!("the seam only reads")
    }
}

// --- the one text form ---------------------------------------------------------

#[test]
fn the_subject_is_written_lower_case_and_hyphenated() {
    let id = Uuid::parse_str("A1B2C3D4-0000-4000-8000-00000000FFFF").expect("a UUID");
    assert_eq!(
        step_up_subject(id),
        "a1b2c3d4-0000-4000-8000-00000000ffff",
        "both crates must spell the subject the same way, and this is the way"
    );
}

#[tokio::test]
async fn a_finished_assertion_satisfies_a_challenge_minted_for_that_subject() {
    let id = Uuid::new_v4();
    let factor = mfa(MfaPolicy::new());
    let challenge = factor.challenge(&step_up_subject(id), "billing.export");

    let authenticated = Authenticated {
        subject: id,
        credential_id: "Zm9v".into(),
        user_verified: true,
    };
    let proof = challenge
        .satisfied_by(&verified(&authenticated), at(1_700_000_000))
        .expect("the passkey satisfies this subject's challenge");

    assert!(proof.authorises(&step_up_subject(id), "billing.export", at(1_700_000_000)));
    assert_eq!(
        proof.factor(),
        FactorKind::Passkey,
        "and the proof says where it came from"
    );
}

#[tokio::test]
async fn an_assertion_for_another_subject_does_not_satisfy_the_challenge() {
    // The ceremony is valid; the signer is somebody else. ADR 0036 refuses it,
    // and this test is here so the two crates are proved to agree on *which*
    // subject that is — the text form is the only thing holding them together.
    let ana = Uuid::new_v4();
    let mallory = Uuid::new_v4();
    let factor = mfa(MfaPolicy::new());
    let challenge = factor.challenge(&step_up_subject(ana), "billing.export");

    let theirs = Authenticated {
        subject: mallory,
        credential_id: "Zm9v".into(),
        user_verified: true,
    };
    let refused = challenge
        .satisfied_by(&verified(&theirs), at(1_700_000_000))
        .expect_err("another subject's passkey must not satisfy this challenge");
    assert!(
        matches!(refused, MfaError::FactorSubjectMismatch),
        "got {refused:?}"
    );
}

#[tokio::test]
async fn presence_without_verification_is_carried_across_and_refused() {
    // This crate requires user verification, so `false` cannot arrive today. It is
    // passed through rather than hard-coded to `true`, so the day that changes
    // upstream the step-up refuses instead of silently accepting a mere touch.
    let id = Uuid::new_v4();
    let factor = mfa(MfaPolicy::new());
    let challenge = factor.challenge(&step_up_subject(id), "billing.export");

    let touched = Authenticated {
        subject: id,
        credential_id: "Zm9v".into(),
        user_verified: false,
    };
    assert!(!verified(&touched).is_user_verified());
    let refused = challenge
        .satisfied_by(&verified(&touched), at(1_700_000_000))
        .expect_err("presence is not verification");
    assert!(
        matches!(refused, MfaError::UserNotVerified),
        "got {refused:?}"
    );
}

// --- the directory --------------------------------------------------------------

#[tokio::test]
async fn the_directory_speaks_for_passkeys() {
    assert_eq!(empty_directory().kind(), FactorKind::Passkey);
}

#[tokio::test]
async fn a_subject_with_no_passkey_is_not_enrolled() {
    let answered = empty_directory()
        .is_enrolled(&step_up_subject(Uuid::new_v4()))
        .await
        .expect("an empty store is not a broken store");
    assert!(!answered);
}

#[tokio::test]
async fn a_subject_that_is_not_a_uuid_is_an_error_and_not_a_no() {
    // `Mfa::admit_across` turns this into `MfaError::Store`, so the request fails
    // closed. Answering `false` would push a protected user through enrolment on
    // the strength of a typo in the caller.
    let failed = empty_directory()
        .is_enrolled("ana@acme.example")
        .await
        .expect_err("a subject that cannot be a passkey owner is a caller bug");
    assert!(
        failed.to_string().contains("is not a UUID"),
        "the message must name the problem: {failed}"
    );
}

#[tokio::test]
async fn a_uuid_in_another_form_is_refused_rather_than_answered() {
    // `Uuid::parse_str` accepts the simple, braced and URN forms. A directory that
    // found a credential under `A1B2…` for a challenge minted as `a1b2…` would be
    // agreeing with a step-up that is about to refuse on the text — so the two
    // disagree *here*, loudly, instead of at the step-up months later.
    let id = Uuid::new_v4();
    for other in [
        id.simple().to_string(),
        id.braced().to_string(),
        id.urn().to_string(),
        step_up_subject(id).to_uppercase(),
    ] {
        let failed = empty_directory()
            .is_enrolled(&other)
            .await
            .expect_err("a UUID in another form must be refused, not answered");
        assert!(
            failed.to_string().contains("in another form"),
            "{other} must be refused for the form it is in, not something else: \
             {failed}"
        );
    }
}

#[tokio::test]
async fn a_credential_store_that_is_down_surfaces_as_an_error() {
    let reached = Arc::new(AtomicUsize::new(0));
    let directory = Passkeys::new(
        &rp(),
        DownStore(reached.clone()),
        InMemoryChallengeStore::new(),
    )
    .expect("the origin is the relying party's own");

    let failed = directory
        .is_enrolled(&step_up_subject(Uuid::new_v4()))
        .await
        .expect_err("a store that failed must surface, not decide");
    assert!(
        failed.to_string().contains("unreachable"),
        "the store's own words must reach the caller: {failed}"
    );
    assert_eq!(
        reached.load(Ordering::SeqCst),
        1,
        "it was asked, and it failed"
    );
}

#[tokio::test]
async fn a_malformed_subject_never_reaches_the_store() {
    // Fail closed *before* the query: a mandatory-policy check on a bad subject
    // should not cost a round trip to the credential store on every request, and
    // the error the caller reads should name the subject, not the store.
    let reached = Arc::new(AtomicUsize::new(0));
    let directory = Passkeys::new(
        &rp(),
        DownStore(reached.clone()),
        InMemoryChallengeStore::new(),
    )
    .expect("the origin is the relying party's own");

    let failed = directory
        .is_enrolled("not-a-uuid")
        .await
        .expect_err("refused");
    assert!(
        failed.to_string().contains("is not a UUID"),
        "the subject is judged before the store is asked: {failed}"
    );
    assert_eq!(
        reached.load(Ordering::SeqCst),
        0,
        "the store must not be reached at all for a subject that cannot own a \
         passkey"
    );
}
