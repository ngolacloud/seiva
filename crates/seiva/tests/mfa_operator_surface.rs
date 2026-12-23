//! The operator's side of ADR 0036, proved.
//!
//! Disarming a factor *is* the attack when somebody else asks for it, so what
//! these tests measure is not "an operator can disarm" but what it takes before
//! one can, and what is left behind afterwards.

#![cfg(all(feature = "mfa", feature = "testing"))]

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use seiva::mfa::testing::{
    EchoHasher, InMemoryBackupCodeStore, InMemoryMfaSecretStore, NotSealed,
};
use seiva::mfa::{
    enrolment_page_size, BackupCode, EnrolmentDirectory, Mfa, MfaError, MfaPolicy, MfaSecretStore,
    Provisioning, Totp, TotpSecret, DEFAULT_ENROLMENT_PAGE, DISARM_ACTION, MAX_ENROLMENT_PAGE,
};
use seiva_core::ports::Clock;
use seiva_core::testing::FixedClock;

type Factor = Mfa<InMemoryMfaSecretStore, InMemoryBackupCodeStore, NotSealed, FixedClock>;

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn factor(clock: FixedClock) -> Factor {
    Mfa::unthrottled(
        InMemoryMfaSecretStore::new(),
        InMemoryBackupCodeStore::new(),
        NotSealed,
        clock,
        MfaPolicy::new(),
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

/// A real step-up proof for `actor`: the actor is enrolled and has just
/// presented a code. There is no other way to get one, which is the point — an
/// operator who has not stepped up cannot take anybody's factor off, and an
/// operator with no second factor of their own cannot step up at all.
async fn proof_for(
    mfa: &Factor,
    actor: &str,
    action: &str,
    clock: &FixedClock,
) -> seiva::mfa::StepUpProof {
    let secret = enrol(mfa, actor, clock).await.0;
    // Past the step `confirm_enrolment` consumed: the replay counter refuses the
    // enrolling code for ever.
    clock.advance(Duration::from_secs(60));
    let challenge = mfa.challenge(actor, action);
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");
    mfa.verify_step_up(&challenge, &code)
        .await
        .expect("the step-up")
}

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
    (secret, armed.backup_codes)
}

// --- what the operator is told ------------------------------------------------

#[tokio::test]
async fn the_status_answers_the_support_desks_question_and_nothing_else() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone());
    let (_, codes) = enrol(&mfa, "ana", &clock).await;
    mfa.redeem_backup_code("ana", &codes[0], &EchoHasher)
        .await
        .expect("one code spent");

    let status = mfa.factor_status("ana").await.expect("status");
    assert!(status.is_enrolled());
    assert_eq!(status.armed_at(), Some(at(1_700_000_000)));
    assert_eq!(status.backup_codes_issued(), codes.len());
    assert_eq!(
        status.backup_codes_left(),
        codes.len() - 1,
        "a spent code is issued but not left: the operator needs the number that \
         is still usable, which is the one that decides whether this account is \
         one bad day from a support ticket"
    );
}

#[tokio::test]
async fn the_status_never_carries_the_sealed_secret() {
    // `NotSealed` stores the secret's own base32 — the worst case on purpose, so
    // the needle is findable if it is there at all. A substring search works here
    // because the blob is a `String`; it would be blind against a `Vec<u8>`,
    // which renders as decimals.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone());
    enrol(&mfa, "ana", &clock).await;

    let sealed = mfa
        .secrets()
        .get("ana")
        .await
        .expect("stored")
        .expect("armed")
        .secret
        .as_str()
        .to_owned();
    assert!(!sealed.is_empty(), "the fixture must have a needle to find");

    let rendered = format!("{:?}", mfa.factor_status("ana").await.expect("status"));
    assert!(
        !rendered.contains(&sealed),
        "the status rendered the sealed blob: {rendered}"
    );
    // The *trimmed* blob too, in case a prefix like `sv1:` were stripped on the
    // way in: a check that only looks for the whole string passes while a
    // substring of the secret travels.
    let body = sealed.rsplit(':').next().expect("a last segment");
    assert!(
        !rendered.contains(body),
        "the status rendered part of the sealed blob: {rendered}"
    );
}

#[tokio::test]
async fn an_unenrolled_subject_gets_an_answer_and_not_a_refusal() {
    // "This account is not enrolled" is what the support desk called about. A
    // refusal here reads as a failure of the admin tool, and the operator starts
    // looking for a bug instead of reading the answer.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock);

    let status = mfa.factor_status("nobody").await.expect("an answer");
    assert!(!status.is_enrolled());
    assert_eq!(status.armed_at(), None);
    assert_eq!(status.backup_codes_left(), 0);
    assert_eq!(status.backup_codes_issued(), 0);
    assert_eq!(status.subject(), "nobody");
}

// --- what it takes to take a factor off ----------------------------------------

#[tokio::test]
async fn a_disarm_needs_a_fresh_proof_for_this_action_and_this_actor() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone());
    enrol(&mfa, "ana", &clock).await;

    // The wrong action: a proof minted to change an avatar is not a proof to
    // take somebody's second factor off.
    let wrong_action = proof_for(&mfa, "ops", "avatar.change", &clock).await;
    assert!(
        matches!(
            mfa.disarm_as("ops", &wrong_action, "ana", "lost phone")
                .await,
            Err(MfaError::StepUpRequired)
        ),
        "any fresh proof must not do for any privileged action"
    );

    // The right action, minted for somebody else: this is the one that matters.
    // An operator holding the *victim's* proof must not be able to disarm them
    // with it.
    let victims_proof = proof_for(&mfa, "ana2", DISARM_ACTION, &clock).await;
    assert!(
        matches!(
            mfa.disarm_as("ops", &victims_proof, "ana", "lost phone")
                .await,
            Err(MfaError::StepUpRequired)
        ),
        "the proof has to name the actor, or it is a bearer token for whoever \
         holds it"
    );

    // Lapsed.
    let stale = proof_for(&mfa, "ops2", DISARM_ACTION, &clock).await;
    clock.advance(MfaPolicy::new().step_up_lifetime() + Duration::from_secs(1));
    assert!(
        matches!(
            mfa.disarm_as("ops2", &stale, "ana", "lost phone").await,
            Err(MfaError::StepUpRequired)
        ),
        "a proof outside its window is not fresh, which is the whole point of a \
         step-up"
    );

    // Nothing above changed anything.
    assert!(
        mfa.factor_status("ana")
            .await
            .expect("status")
            .is_enrolled(),
        "a refused disarm must leave the factor armed"
    );
}

#[tokio::test]
async fn the_owner_may_disarm_their_own_factor() {
    // `actor == subject` is the self-service case: the same person proving the
    // same thing. Refusing it would push every "I got a new phone" through the
    // support desk, which is the path this module exists to narrow.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone());
    // `proof_for` enrols her: there is no proof without a factor to step up with.
    let own = proof_for(&mfa, "ana", DISARM_ACTION, &clock).await;

    let record = mfa
        .disarm_as("ana", &own, "ana", "new phone")
        .await
        .expect("self-service");
    assert_eq!(record.actor(), "ana");
    assert_eq!(record.subject(), "ana");
    assert!(record.was_enrolled());
    assert!(
        !mfa.factor_status("ana")
            .await
            .expect("status")
            .is_enrolled(),
        "the factor is off"
    );
}

#[tokio::test]
async fn a_disarm_with_no_reason_is_refused() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone());
    enrol(&mfa, "ana", &clock).await;
    let proof = proof_for(&mfa, "ops", DISARM_ACTION, &clock).await;

    for blank in ["", "   ", "\t\n"] {
        assert!(
            matches!(
                mfa.disarm_as("ops", &proof, "ana", blank).await,
                Err(MfaError::NoReason)
            ),
            "whitespace is not a reason: {blank:?}"
        );
    }
    assert!(
        mfa.factor_status("ana")
            .await
            .expect("status")
            .is_enrolled(),
        "a refused disarm must leave the factor armed"
    );
}

#[tokio::test]
async fn the_record_says_what_happened_including_that_nothing_did() {
    // The case an operator must not be allowed to misread: they believe they
    // have fixed an account, and the account they touched was never enrolled.
    // Reported, not silently "done".
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone());
    let proof = proof_for(&mfa, "ops", DISARM_ACTION, &clock).await;
    let when = clock.now();

    let record = mfa
        .disarm_as("ops", &proof, "nobody", "ticket 4711")
        .await
        .expect("recorded");
    assert!(
        !record.was_enrolled(),
        "there was no factor to take off, and the record has to say so"
    );
    assert_eq!(record.codes_cleared(), 0);
    assert_eq!(record.reason(), "ticket 4711");
    assert_eq!(
        record.at(),
        when,
        "the record is stamped from the injected clock, not from the host's"
    );
}

#[tokio::test]
async fn the_recovery_codes_go_with_the_factor_and_are_counted() {
    // A disarm that left usable codes behind leaves a second door open on an
    // account whose owner was told the factor is off — and the count is in the
    // record, so an audit can see how much was taken away.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone());
    let (_, codes) = enrol(&mfa, "ana", &clock).await;
    mfa.redeem_backup_code("ana", &codes[0], &EchoHasher)
        .await
        .expect("one spent");
    let proof = proof_for(&mfa, "ops", DISARM_ACTION, &clock).await;

    let record = mfa
        .disarm_as("ops", &proof, "ana", "lost phone and codes")
        .await
        .expect("recorded");

    assert_eq!(
        record.codes_cleared(),
        codes.len() - 1,
        "the spent one was already spent; the rest were live doors"
    );
    let after = mfa.factor_status("ana").await.expect("status");
    assert_eq!(after.backup_codes_left(), 0);
    assert_eq!(after.backup_codes_issued(), 0);
    assert!(
        mfa.redeem_backup_code("ana", &codes[1], &EchoHasher)
            .await
            .is_err(),
        "a code that survived a disarm would be the second door"
    );
}

#[tokio::test]
async fn the_record_renders_every_field() {
    // A record that hides half of itself in a log line is not a record. Nothing
    // in it is a secret, so `Debug` shows all of it on purpose — the opposite of
    // `SealedSecret`, two types away in the same crate.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone());
    enrol(&mfa, "ana", &clock).await;
    let proof = proof_for(&mfa, "ops", DISARM_ACTION, &clock).await;
    let record = mfa
        .disarm_as("ops", &proof, "ana", "ticket 4711")
        .await
        .expect("recorded");

    let rendered = format!("{record:?}");
    for needle in ["ops", "ana", "ticket 4711", "was_enrolled", "codes_cleared"] {
        assert!(
            rendered.contains(needle),
            "{needle} missing from {rendered}"
        );
    }
}

// --- the directory ---------------------------------------------------------------

#[tokio::test]
async fn the_directory_is_a_cursor_and_not_an_offset() {
    // An offset into a page shows the same person twice the moment anybody
    // enrols above them. The cursor is the last subject of the previous page, so
    // the page after it is the page after *them*.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone());
    for subject in ["bruno", "ana", "dina", "carlos"] {
        enrol(&mfa, subject, &clock).await;
    }

    let first = mfa.secrets().enrolled(None, 2).await.expect("page");
    assert_eq!(first, vec!["ana".to_owned(), "bruno".to_owned()]);
    let second = mfa
        .secrets()
        .enrolled(Some("bruno"), 2)
        .await
        .expect("page");
    assert_eq!(second, vec!["carlos".to_owned(), "dina".to_owned()]);
    assert!(
        mfa.secrets()
            .enrolled(Some("dina"), 2)
            .await
            .expect("page")
            .is_empty(),
        "past the end is an empty page, not an error: a directory that shrank \
         underneath a caller has done nothing wrong"
    );
}

#[tokio::test]
async fn an_unenrolled_subject_is_not_in_the_directory() {
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone());
    let proof = proof_for(&mfa, "ana", DISARM_ACTION, &clock).await;
    mfa.disarm_as("ana", &proof, "ana", "new phone")
        .await
        .expect("disarmed");

    assert!(
        mfa.secrets()
            .enrolled(None, 0)
            .await
            .expect("page")
            .is_empty(),
        "the directory lists who HAS the factor, and she no longer does"
    );
}

#[test]
fn there_is_no_unbounded_page() {
    // A caller asking for nothing gets a page, not the directory. A caller
    // asking for a million gets the cap. Both are the same defence: one
    // authenticated request must not be a dump.
    assert_eq!(enrolment_page_size(0), DEFAULT_ENROLMENT_PAGE);
    assert_eq!(enrolment_page_size(1_000_000), MAX_ENROLMENT_PAGE);
    assert_eq!(enrolment_page_size(7), 7);
}

#[tokio::test]
async fn the_cap_is_applied_by_the_store_and_not_only_by_the_helper() {
    // A clamp nothing calls is a comment, and a fixture smaller than the cap
    // cannot tell a clamped store from an unclamped one: with five subjects
    // enrolled, `usize::MAX` and `MAX_ENROLMENT_PAGE` return the same five. So
    // the directory here is bigger than the cap.
    let clock = FixedClock::at(at(1_700_000_000));
    let mfa = factor(clock.clone());
    let enrolled = MAX_ENROLMENT_PAGE + 5;
    for n in 0..enrolled {
        enrol(&mfa, &format!("subject-{n:04}"), &clock).await;
    }

    assert_eq!(
        mfa.secrets()
            .enrolled(None, usize::MAX)
            .await
            .expect("page")
            .len(),
        MAX_ENROLMENT_PAGE,
        "a caller asking for everything gets the cap, not the directory"
    );
    assert_eq!(
        mfa.secrets().enrolled(None, 0).await.expect("page").len(),
        DEFAULT_ENROLMENT_PAGE,
        "and a caller asking for nothing gets the default, not the directory"
    );

    // The cap is a page boundary and not a ceiling on the directory: the rest is
    // reachable, one page at a time.
    let first = mfa
        .secrets()
        .enrolled(None, MAX_ENROLMENT_PAGE)
        .await
        .expect("page");
    let rest = mfa
        .secrets()
        .enrolled(first.last().map(String::as_str), MAX_ENROLMENT_PAGE)
        .await
        .expect("page");
    assert_eq!(rest.len(), enrolled - MAX_ENROLMENT_PAGE);
}

/// The directory is a port of its own: a type may hold secrets and not be able
/// to enumerate them.
#[test]
fn the_directory_is_a_separate_port() {
    fn needs_directory<T: EnrolmentDirectory>() {}
    fn needs_store<T: MfaSecretStore>() {}
    needs_directory::<InMemoryMfaSecretStore>();
    needs_store::<InMemoryMfaSecretStore>();
    // Shared through an `Arc`, as a composition root holds it.
    needs_directory::<Arc<InMemoryMfaSecretStore>>();
}
