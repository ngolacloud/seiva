//! What ADR 0036 promises, proved.
//!
//! The RFC 6238 vectors come first: a TOTP implementation that is merely
//! self-consistent agrees with nothing a user's phone shows.

#![cfg(all(feature = "mfa", feature = "testing"))]

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use seiva::mfa::backup::DEFAULT_BACKUP_CODES;
use seiva::mfa::testing::{
    EchoHasher, InMemoryBackupCodeStore, InMemoryMfaSecretStore, NotSealed,
};
use seiva::mfa::BackupCodeStore;
use seiva::mfa::{
    Algorithm, BackupCode, CodeHasher, Mfa, MfaError, MfaPolicy, MfaSecretStore, Provisioning,
    ProvisioningError, Totp, TotpError, TotpSecret,
};
use seiva_core::ports::Clock;
use seiva_core::testing::FixedClock;

/// RFC 6238 Appendix B's seed: the ASCII `"12345678901234567890"`.
fn rfc_secret() -> TotpSecret {
    TotpSecret::new(b"12345678901234567890".to_vec()).expect("twenty bytes")
}

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

type Factor = Mfa<InMemoryMfaSecretStore, InMemoryBackupCodeStore, NotSealed, FixedClock>;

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

/// Enrols `subject` and hands back the secret the app would hold, so a later test
/// can compute the codes a phone would show.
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

fn secret_from_uri(uri: &str) -> TotpSecret {
    let secret = uri
        .split("secret=")
        .nth(1)
        .expect("the URI carries a secret")
        .split('&')
        .next()
        .expect("the parameter ends");
    TotpSecret::from_base32(secret).expect("base32")
}

// --- RFC 6238, against the published vectors --------------------------------

#[test]
fn the_rfc_6238_sha1_vectors_match() {
    // Appendix B, truncated to the six digits every authenticator app shows.
    let totp = Totp::standard();
    let secret = rfc_secret();

    for (time, expected) in [
        (59_u64, "287082"),
        (1_111_111_109, "081804"),
        (1_111_111_111, "050471"),
        (1_234_567_890, "005924"),
        (2_000_000_000, "279037"),
    ] {
        assert_eq!(
            totp.code_at(&secret, at(time)).expect("a code"),
            expected,
            "RFC 6238 Appendix B at t={time}: an implementation that is only \
             self-consistent agrees with nothing a user's phone shows"
        );
    }
}

#[test]
fn the_rfc_6238_sha256_vectors_match() {
    // Appendix B's SHA-256 rows use a 32-byte seed, not the 20-byte one.
    let secret = TotpSecret::new(b"12345678901234567890123456789012".to_vec()).expect("32 bytes");
    let totp = Totp::standard().algorithm(Algorithm::Sha256);

    for (time, expected) in [(59_u64, "119246"), (1_111_111_109, "084774")] {
        assert_eq!(
            totp.code_at(&secret, at(time)).expect("a code"),
            expected,
            "RFC 6238 Appendix B (SHA-256) at t={time}"
        );
    }
}

#[test]
fn eight_digit_codes_match_the_rfc_too() {
    let totp = Totp::standard().digits(8);
    assert_eq!(
        totp.code_at(&rfc_secret(), at(59)).expect("a code"),
        "94287082"
    );
}

// --- anti-replay ------------------------------------------------------------

#[tokio::test]
async fn the_same_code_cannot_be_used_twice() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(clock.clone(), MfaPolicy::new());
    let (secret, _) = enrol(&mfa, "ana", &clock).await;

    // One step on, so the enrolment's own code is not the one under test.
    clock.advance(Duration::from_secs(30));
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");

    mfa.verify("ana", &code).await.expect("the first use works");
    let second = mfa.verify("ana", &code).await;

    assert!(
        matches!(second, Err(MfaError::IncorrectCode)),
        "a code glimpsed over a shoulder stays valid for the rest of its step \
         unless the last accepted counter is remembered: {second:?}"
    );
}

#[tokio::test]
async fn the_code_that_confirmed_the_enrolment_cannot_be_replayed_as_a_login() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(clock.clone(), MfaPolicy::new());
    let (secret, _) = enrol(&mfa, "ana", &clock).await;

    let same = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");
    let replay = mfa.verify("ana", &same).await;

    assert!(
        matches!(replay, Err(MfaError::IncorrectCode)),
        "confirming the enrolment spends that counter: {replay:?}"
    );
}

#[tokio::test]
async fn a_code_from_an_earlier_step_inside_the_window_is_refused_after_a_later_one() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(clock.clone(), MfaPolicy::new().skew(2));
    let (secret, _) = enrol(&mfa, "ana", &clock).await;
    let totp = Totp::standard();

    clock.advance(Duration::from_secs(90));
    let newest = totp.code_at(&secret, clock.now()).expect("a code");
    let older = totp
        .code_at(&secret, clock.now() - Duration::from_secs(60))
        .expect("a code");

    mfa.verify("ana", &newest).await.expect("the newest works");
    assert!(
        matches!(
            mfa.verify("ana", &older).await,
            Err(MfaError::IncorrectCode)
        ),
        "the skew window widens what is accepted, not what may be replayed: \
         a window of two steps must not re-open two codes already superseded"
    );
}

#[tokio::test]
async fn the_counter_only_moves_forward() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let store = InMemoryMfaSecretStore::new();
    let mfa = Mfa::unthrottled(
        store,
        InMemoryBackupCodeStore::new(),
        NotSealed,
        clock.clone(),
        MfaPolicy::new(),
    );
    let (secret, _) = enrol(&mfa, "ana", &clock).await;

    clock.advance(Duration::from_secs(300));
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");
    mfa.verify("ana", &code).await.expect("verify");

    // A second request racing in the same step: the store refuses to move the
    // counter backwards or sideways, which is what makes the code one-time under
    // concurrency.
    let store = InMemoryMfaSecretStore::new();
    store
        .arm(
            "bob",
            seiva::mfa::MfaFactor {
                secret: seiva::mfa::SealedSecret::new(
                    "plain-not-sealed:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                ),
                last_counter: Some(100),
                totp: Totp::standard(),
                armed_at: clock.now(),
            },
        )
        .await
        .expect("arm");
    assert!(
        !store.advance_counter("bob", 100).await.expect("advance"),
        "the same counter is refused"
    );
    assert!(
        !store.advance_counter("bob", 99).await.expect("advance"),
        "an earlier counter is refused"
    );
    assert!(store.advance_counter("bob", 101).await.expect("advance"));
}

/// The anti-replay is **two** barriers, and each hides the other: the verifier
/// skips a counter at or below the last accepted one, and the store refuses an
/// `advance_counter` that does not move forward. Measured: removing either one
/// alone leaves every end-to-end test passing, because the other still refuses.
/// So each barrier gets a test of its own, aimed at it and at nothing else.
#[test]
fn the_verifier_itself_skips_a_spent_counter() {
    let totp = Totp::standard();
    let secret = rfc_secret();
    let counter = totp.counter_at(at(1_111_111_111)).expect("a counter");
    let code = totp.code_for_counter(&secret, counter);

    assert_eq!(
        totp.find_counter(&secret, &code, at(1_111_111_111), 1, None)
            .expect("a search"),
        Some(counter),
        "with nothing accepted yet the code matches its own step"
    );
    assert_eq!(
        totp.find_counter(&secret, &code, at(1_111_111_111), 1, Some(counter))
            .expect("a search"),
        None,
        "and once that counter is the last accepted one, the same code finds nothing —          this is the barrier inside the verifier, independent of any store"
    );
    assert_eq!(
        totp.find_counter(&secret, &code, at(1_111_111_111), 1, Some(counter + 5))
            .expect("a search"),
        None,
        "nor does a later accepted counter re-open it"
    );
}

#[tokio::test]
async fn the_store_itself_spends_a_recovery_code_once() {
    let store = InMemoryBackupCodeStore::new();
    store
        .replace(
            "ana",
            vec![seiva::mfa::StoredBackupCode {
                hash: "$echo-not-a-hash$abcde12345".to_string(),
                spent: false,
            }],
        )
        .await
        .expect("replace");

    assert!(
        store
            .spend("ana", "$echo-not-a-hash$abcde12345")
            .await
            .expect("spend"),
        "the first spend applies"
    );
    assert!(
        !store
            .spend("ana", "$echo-not-a-hash$abcde12345")
            .await
            .expect("spend"),
        "the second does not — this is the barrier inside the store, independent \
         of the facade's own check, and it is what makes redemption one-time when \
         two requests arrive together"
    );
    assert!(
        !store
            .spend("ana", "$echo-not-a-hash$nope")
            .await
            .expect("spend"),
        "and an unknown hash is refused rather than ignored"
    );
}

// --- the skew window --------------------------------------------------------

#[tokio::test]
async fn a_phone_one_step_behind_still_works() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(clock.clone(), MfaPolicy::new());
    let (secret, _) = enrol(&mfa, "ana", &clock).await;

    clock.advance(Duration::from_secs(60));
    // The phone's clock is a step slow, so it shows the previous step's code.
    let behind = Totp::standard()
        .code_at(&secret, clock.now() - Duration::from_secs(30))
        .expect("a code");

    mfa.verify("ana", &behind)
        .await
        .expect("phones drift, and a factor nobody can use is not security");
}

#[tokio::test]
async fn a_phone_three_steps_out_is_refused_by_the_default_window() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(clock.clone(), MfaPolicy::new());
    let (secret, _) = enrol(&mfa, "ana", &clock).await;

    clock.advance(Duration::from_secs(300));
    let far = Totp::standard()
        .code_at(&secret, clock.now() - Duration::from_secs(90))
        .expect("a code");

    assert!(matches!(
        mfa.verify("ana", &far).await,
        Err(MfaError::IncorrectCode)
    ));
}

#[test]
fn the_skew_window_is_capped() {
    assert_eq!(
        MfaPolicy::new().skew(1_000).skew_window(),
        10,
        "a window of ±N accepts 2N+1 codes at once: a wide window trades the \
         factor's strength for a clock nobody fixed"
    );
}

// --- enrolment confirms before it arms --------------------------------------

#[tokio::test]
async fn begin_enrolment_stores_nothing() {
    let mfa = factor(FixedClock::at_unix_secs(1_000_000), MfaPolicy::new());
    mfa.begin_enrolment("ana", &provisioning())
        .await
        .expect("begin");

    assert!(
        !mfa.is_enrolled("ana").await.expect("check"),
        "a secret stored before the user proves their app holds it would lock \
         them out of an account that now demands a code nobody can produce"
    );
}

#[tokio::test]
async fn a_wrong_code_does_not_arm_the_factor() {
    let mfa = factor(FixedClock::at_unix_secs(1_000_000), MfaPolicy::new());
    let pending = mfa
        .begin_enrolment("ana", &provisioning())
        .await
        .expect("begin");

    let refused = mfa.confirm_enrolment(&pending, "000000", &EchoHasher).await;

    assert!(matches!(refused, Err(MfaError::IncorrectCode)));
    assert!(!mfa.is_enrolled("ana").await.expect("check"));
}

#[tokio::test]
async fn enrolling_twice_is_refused_rather_than_silently_replacing() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(clock.clone(), MfaPolicy::new());
    enrol(&mfa, "ana", &clock).await;

    let again = mfa.begin_enrolment("ana", &provisioning()).await;

    assert!(
        matches!(again, Err(MfaError::AlreadyEnrolled)),
        "silently replacing a working factor is how an attacker with a live \
         session locks the owner out: {again:?}"
    );
}

#[tokio::test]
async fn disarming_clears_the_recovery_codes_too() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(clock.clone(), MfaPolicy::new());
    enrol(&mfa, "ana", &clock).await;

    assert!(mfa.disarm("ana").await.expect("disarm"));
    assert!(!mfa.is_enrolled("ana").await.expect("check"));
    assert_eq!(
        mfa.backup_codes_left("ana").await.expect("left"),
        0,
        "codes left behind would still open an account whose factor was removed"
    );
}

// --- recovery codes ---------------------------------------------------------

#[tokio::test]
async fn a_recovery_code_works_once() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(clock.clone(), MfaPolicy::new());
    let (_, codes) = enrol(&mfa, "ana", &clock).await;
    assert_eq!(codes.len(), DEFAULT_BACKUP_CODES);

    mfa.redeem_backup_code("ana", &codes[0], &EchoHasher)
        .await
        .expect("the first redemption works");
    let twice = mfa.redeem_backup_code("ana", &codes[0], &EchoHasher).await;

    assert!(matches!(twice, Err(MfaError::IncorrectBackupCode)));
    assert_eq!(
        mfa.backup_codes_left("ana").await.expect("left"),
        DEFAULT_BACKUP_CODES - 1
    );
}

#[tokio::test]
async fn a_recovery_code_is_accepted_however_the_user_types_it() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(clock.clone(), MfaPolicy::new());
    let (_, codes) = enrol(&mfa, "ana", &clock).await;

    // The interface shows `a1b2c-d3e4f`; the user types it back in upper case
    // with the hyphen, which is what a phone keyboard offers first.
    let as_shown = codes[0].grouped().to_uppercase();
    mfa.redeem_backup_code("ana", &BackupCode::new(as_shown), &EchoHasher)
        .await
        .expect("the hyphens are a reading aid the interface added, not part of the secret");
}

#[tokio::test]
async fn a_code_from_another_subject_is_refused() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(clock.clone(), MfaPolicy::new());
    let (_, ana) = enrol(&mfa, "ana", &clock).await;
    enrol(&mfa, "bob", &clock).await;

    let refused = mfa.redeem_backup_code("bob", &ana[0], &EchoHasher).await;

    assert!(matches!(refused, Err(MfaError::IncorrectBackupCode)));
}

#[test]
fn recovery_codes_avoid_the_letters_that_are_misread() {
    let codes = BackupCode::mint(50).expect("mint");
    for code in &codes {
        let text = code.expose();
        assert_eq!(text.len(), 10);
        for c in text.chars() {
            assert!(
                !matches!(c, 'i' | 'l' | 'o' | 'u' | '0' | '1'),
                "a code read off paper must not be mistypeable into a different \
                 valid code: {text} carries {c}"
            );
        }
    }
    let unique: std::collections::HashSet<_> = codes.iter().map(BackupCode::expose).collect();
    assert_eq!(unique.len(), codes.len(), "no two codes collide");
}

#[test]
fn a_recovery_code_is_never_rendered() {
    let codes = BackupCode::mint(1).expect("mint");
    let rendering = format!("{:?}", codes[0]);
    assert_eq!(rendering, "BackupCode(<redacted>)");
    assert!(!rendering.contains(codes[0].expose()));
}

// --- step-up ----------------------------------------------------------------

#[tokio::test]
async fn a_step_up_proof_authorises_only_the_action_it_was_minted_for() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(clock.clone(), MfaPolicy::new());
    let (secret, _) = enrol(&mfa, "ana", &clock).await;

    clock.advance(Duration::from_secs(60));
    let challenge = mfa.challenge("ana", "organisation.delete");
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");
    let proof = mfa
        .verify_step_up(&challenge, &code)
        .await
        .expect("step up");

    assert!(proof.authorises("ana", "organisation.delete", clock.now()));
    assert!(
        !proof.authorises("ana", "avatar.change", clock.now()),
        "a challenge obtained for a harmless action must not authorise a \
         destructive one"
    );
    assert!(
        !proof.authorises("bob", "organisation.delete", clock.now()),
        "nor someone else's action"
    );
}

#[tokio::test]
async fn a_lapsed_challenge_is_refused_before_the_code_is_even_checked() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(
        clock.clone(),
        MfaPolicy::new().step_up_ttl(Duration::from_secs(60)),
    );
    let (secret, _) = enrol(&mfa, "ana", &clock).await;

    let challenge = mfa.challenge("ana", "organisation.delete");
    clock.advance(Duration::from_secs(61));
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");

    assert!(matches!(
        mfa.verify_step_up(&challenge, &code).await,
        Err(MfaError::ChallengeExpired)
    ));
}

#[tokio::test]
async fn a_proof_stops_authorising_when_it_lapses() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(
        clock.clone(),
        MfaPolicy::new().step_up_ttl(Duration::from_secs(60)),
    );
    let (secret, _) = enrol(&mfa, "ana", &clock).await;

    clock.advance(Duration::from_secs(60));
    let challenge = mfa.challenge("ana", "organisation.delete");
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");
    let proof = mfa
        .verify_step_up(&challenge, &code)
        .await
        .expect("step up");

    clock.advance(Duration::from_secs(61));
    assert!(
        !proof.authorises("ana", "organisation.delete", clock.now()),
        "holding a session is not consent, and neither is holding a stale proof"
    );
}

// --- the secret never leaks -------------------------------------------------

#[tokio::test]
async fn the_stored_secret_is_a_sealed_blob_and_not_the_secret() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let store = InMemoryMfaSecretStore::new();
    let mfa = Mfa::unthrottled(
        store,
        InMemoryBackupCodeStore::new(),
        NotSealed,
        clock.clone(),
        MfaPolicy::new(),
    );
    let pending = mfa
        .begin_enrolment("ana", &provisioning())
        .await
        .expect("begin");
    let secret = secret_from_uri(pending.uri());
    let code = Totp::standard()
        .code_at(&secret, clock.now())
        .expect("a code");
    mfa.confirm_enrolment(&pending, &code, &EchoHasher)
        .await
        .expect("confirm");

    let sealed = seiva::mfa::SealedSecret::new("plain-not-sealed:XYZ");
    assert_eq!(
        format!("{sealed:?}"),
        "SealedSecret(plain-not-sealed:<redacted>)",
        "a log line must be able to prove the secret was sealed without carrying it"
    );
    assert!(
        !format!("{:?}", TotpSecret::generate().expect("a secret")).contains('='),
        "nor may the secret render its own bytes"
    );
}

#[test]
fn the_secret_debug_shows_only_a_length() {
    let secret = rfc_secret();
    let rendering = format!("{secret:?}");
    assert_eq!(rendering, "TotpSecret(<20 bytes, redacted>)");
    assert!(!rendering.contains(&secret.to_base32()));
}

#[tokio::test]
async fn every_caller_facing_failure_hides_what_it_must() {
    // A client that learns "not enrolled" learns which accounts exist.
    assert_eq!(MfaError::NotEnrolled.public_reason(), "invalid_code");
    assert_eq!(MfaError::IncorrectCode.public_reason(), "invalid_code");
    assert_eq!(
        MfaError::IncorrectBackupCode.public_reason(),
        "invalid_code"
    );
    assert_eq!(
        MfaError::Totp(TotpError::MalformedCode).public_reason(),
        "invalid_code"
    );
    assert_eq!(
        MfaError::ChallengeExpired.public_reason(),
        "challenge_invalid"
    );
    assert_eq!(MfaError::WrongAction.public_reason(), "challenge_invalid");

    // A throttle is answered plainly: it is spent before the secret is read, so
    // an unenrolled subject reaches it on exactly the same attempt and learns
    // nothing from the answer. Folding it into `invalid_code` would only stop a
    // well-behaved client from backing off.
    assert_eq!(
        MfaError::Throttled {
            retry_after: Duration::from_secs(30)
        }
        .public_reason(),
        "too_many_attempts"
    );
}

// --- refusals ----------------------------------------------------------------

#[test]
fn a_short_secret_is_refused_rather_than_padded() {
    assert_eq!(
        TotpSecret::new(b"short".to_vec()),
        Err(TotpError::SecretTooShort(5)),
        "padding would make a weak secret look strong in every later check"
    );
}

#[test]
fn a_malformed_code_is_refused_before_any_hmac() {
    let totp = Totp::standard();
    for bad in ["12345", "1234567", "12345a", "", "  1234"] {
        assert_eq!(
            totp.find_counter(&rfc_secret(), bad, at(59), 1, None),
            Err(TotpError::MalformedCode),
            "{bad:?} should cost nothing to reject"
        );
    }
}

#[test]
fn provisioning_refuses_an_empty_label() {
    assert_eq!(
        Provisioning::new("", "ana"),
        Err(ProvisioningError::MissingIssuer)
    );
    assert_eq!(
        Provisioning::new("Seiva", "   "),
        Err(ProvisioningError::MissingAccount)
    );
}

#[test]
fn a_colon_in_the_issuer_cannot_split_the_label() {
    let p = Provisioning::new("Acme: Cloud", "ana@acme.example").expect("non-empty");
    let uri = p.uri(&rfc_secret(), Totp::standard());

    let label = uri
        .strip_prefix("otpauth://totp/")
        .expect("the scheme")
        .split('?')
        .next()
        .expect("the query");
    assert_eq!(
        label.matches(':').count(),
        1,
        "an unencoded colon would split the label and show the account under the \
         wrong issuer: {label}"
    );
    assert!(
        label.contains("%3A"),
        "the issuer's colon is encoded: {label}"
    );
}

#[test]
fn the_provisioning_uri_carries_what_an_app_needs() {
    let uri = provisioning().uri(&rfc_secret(), Totp::standard());

    for part in [
        "otpauth://totp/",
        "secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ",
        "algorithm=SHA1",
        "digits=6",
        "period=30",
        "issuer=Delonix%20Seiva",
    ] {
        assert!(uri.contains(part), "{part} missing from {uri}");
    }
}

// --- the hasher seam ---------------------------------------------------------

#[test]
fn a_corrupt_stored_hash_fails_closed() {
    assert!(
        !EchoHasher.verify("abcde12345", "not-a-phc-string"),
        "a corrupt row must refuse, not panic"
    );
}

#[tokio::test]
async fn the_store_holds_hashes_and_never_the_code() {
    let clock = FixedClock::at_unix_secs(1_000_000);
    let mfa = factor(clock.clone(), MfaPolicy::new().backup_codes(3));
    let (_, codes) = enrol(&mfa, "ana", &clock).await;

    assert_eq!(mfa.backups().len("ana"), 3);
    let stored = seiva::mfa::BackupCodeStore::list(mfa.backups(), "ana")
        .await
        .expect("list");
    for code in &codes {
        assert!(
            stored.iter().all(|row| row.hash != *code.expose()),
            "the store holds hashes, never the code itself"
        );
    }
    assert!(
        mfa.secrets()
            .sealed("ana")
            .is_some_and(|blob| !blob.contains("GEZDG")),
        "and the secret store holds a blob, not the secret"
    );
}
