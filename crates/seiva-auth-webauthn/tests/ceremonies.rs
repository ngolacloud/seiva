//! The passkey ceremonies end to end against a simulated authenticator: a P-256
//! key that answers `navigator.credentials.create()` / `.get()` the way a browser
//! and an authenticator do — the attestation object (`fmt: none`), the COSE key,
//! the client data and the ECDSA signature over `authenticatorData ‖ SHA-256(clientDataJSON)`.
//! `webauthn-rs` verifies them as it would a real one.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use serde_cbor_2::Value as Cbor;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use seiva_auth_webauthn::memory::{InMemoryChallengeStore, InMemoryCredentialStore};
use seiva_auth_webauthn::{PasskeyError, Passkeys, RelyingParty, Subject};
use webauthn_rs::prelude::{
    CreationChallengeResponse, PublicKeyCredential, RegisterPublicKeyCredential,
    RequestChallengeResponse,
};

const RP_ID: &str = "app.example.test";
const ORIGIN: &str = "https://app.example.test";

// Authenticator data flags.
const UP: u8 = 0x01;
const UV: u8 = 0x04;
const AT: u8 = 0x40;

type Service = Passkeys<InMemoryCredentialStore, InMemoryChallengeStore>;

/// A clock the test moves by hand.
fn clock() -> (Arc<AtomicU64>, impl Fn() -> u64 + Send + Sync + 'static) {
    let now = Arc::new(AtomicU64::new(1_765_000_000_000));
    let read = now.clone();
    (now, move || read.load(Ordering::SeqCst))
}

fn service() -> (Service, Arc<AtomicU64>) {
    let rp = RelyingParty {
        id: RP_ID.into(),
        origin: ORIGIN.parse().unwrap(),
        name: "Example".into(),
    };
    let (now, read) = clock();
    let passkeys = Passkeys::new(
        &rp,
        InMemoryCredentialStore::new(),
        InMemoryChallengeStore::new(),
    )
    .unwrap()
    .with_ttl(Duration::from_secs(60))
    .with_clock(read);
    (passkeys, now)
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn json<T: serde::Serialize>(v: &T) -> serde_json::Value {
    serde_json::to_value(v).unwrap()
}

/// A software authenticator holding one P-256 credential.
struct Authenticator {
    key: SigningKey,
    credential_id: Vec<u8>,
}

impl Authenticator {
    fn new(seed: u8) -> Self {
        let mut secret = [7u8; 32];
        secret[0] = seed;
        Self {
            key: SigningKey::from_slice(&secret).unwrap(),
            credential_id: vec![seed; 16],
        }
    }

    fn client_data(kind: &str, challenge: &str, origin: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "type": kind,
            "challenge": challenge,
            "origin": origin,
            "crossOrigin": false,
        }))
        .unwrap()
    }

    fn auth_data(flags: u8, counter: u32, attested: Option<Vec<u8>>) -> Vec<u8> {
        let mut data = Sha256::digest(RP_ID.as_bytes()).to_vec();
        data.push(flags);
        data.extend_from_slice(&counter.to_be_bytes());
        if let Some(attested) = attested {
            data.extend_from_slice(&attested);
        }
        data
    }

    /// The COSE_Key of the public key (EC2, ES256, P-256).
    fn cose_key(&self) -> Vec<u8> {
        let point = self.key.verifying_key().to_sec1_point(false);
        let bytes = point.as_bytes();
        let mut map = BTreeMap::new();
        map.insert(Cbor::Integer(1), Cbor::Integer(2)); // kty: EC2
        map.insert(Cbor::Integer(3), Cbor::Integer(-7)); // alg: ES256
        map.insert(Cbor::Integer(-1), Cbor::Integer(1)); // crv: P-256
        map.insert(Cbor::Integer(-2), Cbor::Bytes(bytes[1..33].to_vec()));
        map.insert(Cbor::Integer(-3), Cbor::Bytes(bytes[33..65].to_vec()));
        serde_cbor_2::to_vec(&Cbor::Map(map)).unwrap()
    }

    /// Answer `navigator.credentials.create()`.
    fn register(&self, options: &CreationChallengeResponse) -> RegisterPublicKeyCredential {
        self.register_with(options, ORIGIN, UP | UV)
    }

    fn register_with(
        &self,
        options: &CreationChallengeResponse,
        origin: &str,
        flags: u8,
    ) -> RegisterPublicKeyCredential {
        let challenge = json(options)["publicKey"]["challenge"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut attested = vec![0u8; 16]; // AAGUID
        attested.extend_from_slice(&(self.credential_id.len() as u16).to_be_bytes());
        attested.extend_from_slice(&self.credential_id);
        attested.extend_from_slice(&self.cose_key());
        let auth_data = Self::auth_data(flags | AT, 0, Some(attested));
        let mut object = BTreeMap::new();
        object.insert(Cbor::Text("fmt".into()), Cbor::Text("none".into()));
        object.insert(Cbor::Text("attStmt".into()), Cbor::Map(BTreeMap::new()));
        object.insert(Cbor::Text("authData".into()), Cbor::Bytes(auth_data));
        let attestation = serde_cbor_2::to_vec(&Cbor::Map(object)).unwrap();
        let client_data = Self::client_data("webauthn.create", &challenge, origin);
        serde_json::from_value(serde_json::json!({
            "id": b64(&self.credential_id),
            "rawId": b64(&self.credential_id),
            "type": "public-key",
            "response": {
                "attestationObject": b64(&attestation),
                "clientDataJSON": b64(&client_data),
            },
            "extensions": {},
        }))
        .unwrap()
    }

    /// Answer `navigator.credentials.get()` with signature counter `counter`.
    fn sign(&self, options: &RequestChallengeResponse, counter: u32) -> PublicKeyCredential {
        self.sign_with(options, counter, ORIGIN, UP | UV, &self.key)
    }

    fn sign_with(
        &self,
        options: &RequestChallengeResponse,
        counter: u32,
        origin: &str,
        flags: u8,
        key: &SigningKey,
    ) -> PublicKeyCredential {
        let challenge = json(options)["publicKey"]["challenge"]
            .as_str()
            .unwrap()
            .to_owned();
        let auth_data = Self::auth_data(flags, counter, None);
        let client_data = Self::client_data("webauthn.get", &challenge, origin);
        let mut signed = auth_data.clone();
        signed.extend_from_slice(&Sha256::digest(&client_data));
        let signature: Signature = key.sign(&signed);
        serde_json::from_value(serde_json::json!({
            "id": b64(&self.credential_id),
            "rawId": b64(&self.credential_id),
            "type": "public-key",
            "response": {
                "authenticatorData": b64(&auth_data),
                "clientDataJSON": b64(&client_data),
                "signature": b64(&signature.to_der().to_bytes()),
                "userHandle": null,
            },
            "extensions": {},
        }))
        .unwrap()
    }
}

fn ana() -> (Uuid, Subject<'static>) {
    let id = Uuid::from_u128(0xA11A);
    (
        id,
        Subject {
            id,
            name: "ana@example.test",
            display_name: "Ana",
        },
    )
}

/// Register `authenticator` for Ana; her id.
async fn registered(passkeys: &Service, authenticator: &Authenticator) -> Uuid {
    let (id, subject) = ana();
    let begun = passkeys.begin_registration(&subject).await.unwrap();
    let response = authenticator.register(&begun.options);
    let stored = passkeys
        .finish_registration(id, &begun.ceremony, &response)
        .await
        .unwrap();
    assert_eq!(stored.id, b64(&authenticator.credential_id));
    id
}

#[tokio::test]
async fn register_then_authenticate_with_the_counter_moving_forward() {
    let (passkeys, _) = service();
    let authenticator = Authenticator::new(1);
    let ana = registered(&passkeys, &authenticator).await;
    assert_eq!(passkeys.list(ana).await.unwrap().len(), 1);

    for counter in [1, 2, 7] {
        let begun = passkeys.begin_authentication(ana).await.unwrap();
        let signed = passkeys
            .finish_authentication(
                &begun.ceremony,
                &authenticator.sign(&begun.options, counter),
            )
            .await
            .unwrap();
        assert_eq!(signed.subject, ana);
        assert_eq!(signed.credential_id, b64(&authenticator.credential_id));
        assert!(signed.user_verified);
    }
}

#[tokio::test]
async fn a_counter_that_does_not_move_forward_is_refused_as_a_possible_clone() {
    let (passkeys, _) = service();
    let authenticator = Authenticator::new(2);
    let ana = registered(&passkeys, &authenticator).await;

    let begun = passkeys.begin_authentication(ana).await.unwrap();
    passkeys
        .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 5))
        .await
        .unwrap();
    // The same counter again, then a lower one: a cloned authenticator.
    for stale in [5, 4] {
        let begun = passkeys.begin_authentication(ana).await.unwrap();
        let refused = passkeys
            .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, stale))
            .await
            .unwrap_err();
        assert!(matches!(refused, PasskeyError::PossibleClone), "{refused}");
    }
    // The refusals kept the stored counter at 5, so 6 still signs in.
    let begun = passkeys.begin_authentication(ana).await.unwrap();
    passkeys
        .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 6))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_challenge_is_spent_once() {
    let (passkeys, _) = service();
    let authenticator = Authenticator::new(3);
    let ana = registered(&passkeys, &authenticator).await;

    let begun = passkeys.begin_authentication(ana).await.unwrap();
    let signed = authenticator.sign(&begun.options, 1);
    passkeys
        .finish_authentication(&begun.ceremony, &signed)
        .await
        .unwrap();
    // A captured response replayed against the same ceremony.
    let replay = passkeys
        .finish_authentication(&begun.ceremony, &signed)
        .await
        .unwrap_err();
    assert!(matches!(replay, PasskeyError::UnknownCeremony), "{replay}");

    // A failed finish spends the ceremony too: no second try at it.
    let begun = passkeys.begin_authentication(ana).await.unwrap();
    let other = Authenticator::new(9);
    let forged = authenticator.sign_with(&begun.options, 2, ORIGIN, UP | UV, &other.key);
    assert!(passkeys
        .finish_authentication(&begun.ceremony, &forged)
        .await
        .is_err());
    let retry = passkeys
        .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 2))
        .await
        .unwrap_err();
    assert!(matches!(retry, PasskeyError::UnknownCeremony), "{retry}");
}

#[tokio::test]
async fn a_ceremony_older_than_its_ttl_is_refused() {
    let (passkeys, now) = service();
    let authenticator = Authenticator::new(4);
    let ana = registered(&passkeys, &authenticator).await;

    let begun = passkeys.begin_authentication(ana).await.unwrap();
    now.fetch_add(61_000, Ordering::SeqCst);
    let late = passkeys
        .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 1))
        .await
        .unwrap_err();
    assert!(matches!(late, PasskeyError::UnknownCeremony), "{late}");
}

#[tokio::test]
async fn a_registration_begun_for_one_subject_cannot_finish_for_another() {
    let (passkeys, _) = service();
    let (_, subject) = ana();
    let begun = passkeys.begin_registration(&subject).await.unwrap();
    let mallory = Uuid::from_u128(0xBAD);
    let refused = passkeys
        .finish_registration(
            mallory,
            &begun.ceremony,
            &Authenticator::new(5).register(&begun.options),
        )
        .await
        .unwrap_err();
    assert!(matches!(refused, PasskeyError::WrongCeremony), "{refused}");
    assert!(passkeys.list(mallory).await.unwrap().is_empty());
}

#[tokio::test]
async fn an_authentication_ceremony_cannot_finish_a_registration() {
    let (passkeys, _) = service();
    let authenticator = Authenticator::new(6);
    let ana = registered(&passkeys, &authenticator).await;
    let begun = passkeys.begin_authentication(ana).await.unwrap();
    let (_, subject) = self::ana();
    let creation = passkeys.begin_registration(&subject).await.unwrap();
    let refused = passkeys
        .finish_registration(
            ana,
            &begun.ceremony,
            &Authenticator::new(7).register(&creation.options),
        )
        .await
        .unwrap_err();
    assert!(matches!(refused, PasskeyError::WrongCeremony), "{refused}");
}

#[tokio::test]
async fn a_look_alike_origin_is_refused() {
    let (passkeys, _) = service();
    let authenticator = Authenticator::new(8);
    let (id, subject) = ana();
    let phishing = "https://app.example-test.com";

    let begun = passkeys.begin_registration(&subject).await.unwrap();
    let refused = passkeys
        .finish_registration(
            id,
            &begun.ceremony,
            &authenticator.register_with(&begun.options, phishing, UP | UV),
        )
        .await
        .unwrap_err();
    assert!(matches!(refused, PasskeyError::Rejected(_)), "{refused}");

    let ana = registered(&passkeys, &authenticator).await;
    let begun = passkeys.begin_authentication(ana).await.unwrap();
    let signed = authenticator.sign_with(&begun.options, 1, phishing, UP | UV, &authenticator.key);
    let refused = passkeys
        .finish_authentication(&begun.ceremony, &signed)
        .await
        .unwrap_err();
    assert!(matches!(refused, PasskeyError::Rejected(_)), "{refused}");
}

#[tokio::test]
async fn a_signature_by_another_key_is_refused() {
    let (passkeys, _) = service();
    let authenticator = Authenticator::new(10);
    let ana = registered(&passkeys, &authenticator).await;
    let begun = passkeys.begin_authentication(ana).await.unwrap();
    let forged = authenticator.sign_with(
        &begun.options,
        1,
        ORIGIN,
        UP | UV,
        &Authenticator::new(11).key,
    );
    let refused = passkeys
        .finish_authentication(&begun.ceremony, &forged)
        .await
        .unwrap_err();
    assert!(matches!(refused, PasskeyError::Rejected(_)), "{refused}");
}

#[tokio::test]
async fn user_verification_is_required() {
    let (passkeys, _) = service();
    let authenticator = Authenticator::new(12);
    let (id, subject) = ana();
    let begun = passkeys.begin_registration(&subject).await.unwrap();
    let refused = passkeys
        .finish_registration(
            id,
            &begun.ceremony,
            &authenticator.register_with(&begun.options, ORIGIN, UP),
        )
        .await
        .unwrap_err();
    assert!(matches!(refused, PasskeyError::Rejected(_)), "{refused}");

    let ana = registered(&passkeys, &authenticator).await;
    let begun = passkeys.begin_authentication(ana).await.unwrap();
    let presence_only = authenticator.sign_with(&begun.options, 1, ORIGIN, UP, &authenticator.key);
    let refused = passkeys
        .finish_authentication(&begun.ceremony, &presence_only)
        .await
        .unwrap_err();
    assert!(matches!(refused, PasskeyError::Rejected(_)), "{refused}");
}

#[tokio::test]
async fn a_registered_authenticator_is_excluded_from_the_next_registration() {
    let (passkeys, _) = service();
    let authenticator = Authenticator::new(13);
    registered(&passkeys, &authenticator).await;
    let (_, subject) = ana();
    let begun = passkeys.begin_registration(&subject).await.unwrap();
    let excluded: Vec<String> = json(&begun.options)["publicKey"]["excludeCredentials"]
        .as_array()
        .expect("excludeCredentials")
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(excluded, [b64(&authenticator.credential_id)]);
}

#[tokio::test]
async fn a_removed_passkey_no_longer_signs_in() {
    let (passkeys, _) = service();
    let authenticator = Authenticator::new(14);
    let ana = registered(&passkeys, &authenticator).await;
    let id = b64(&authenticator.credential_id);

    // Someone else cannot remove Ana's passkey.
    assert!(!passkeys.remove(Uuid::from_u128(0xBAD), &id).await.unwrap());
    // Removed between begin and finish: the finish is refused.
    let begun = passkeys.begin_authentication(ana).await.unwrap();
    assert!(passkeys.remove(ana, &id).await.unwrap());
    let refused = passkeys
        .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 1))
        .await
        .unwrap_err();
    assert!(matches!(refused, PasskeyError::NoCredentials), "{refused}");
    let none = passkeys.begin_authentication(ana).await.unwrap_err();
    assert!(matches!(none, PasskeyError::NoCredentials), "{none}");
}

#[tokio::test]
async fn an_authenticator_that_always_reports_zero_is_not_taken_for_a_clone() {
    // Synced passkeys (iCloud Keychain, Google Password Manager) report a
    // signature counter of 0 on every use: there is no counter to compare, so
    // `webauthn-rs` lets them through. A counter that once moved past 0 cannot
    // go back to it (the clone test above).
    let (passkeys, _) = service();
    let authenticator = Authenticator::new(15);
    let ana = registered(&passkeys, &authenticator).await;
    for _ in 0..3 {
        let begun = passkeys.begin_authentication(ana).await.unwrap();
        passkeys
            .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 0))
            .await
            .unwrap();
    }
    let begun = passkeys.begin_authentication(ana).await.unwrap();
    passkeys
        .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 3))
        .await
        .unwrap();
    let begun = passkeys.begin_authentication(ana).await.unwrap();
    let refused = passkeys
        .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 0))
        .await
        .unwrap_err();
    assert!(matches!(refused, PasskeyError::PossibleClone), "{refused}");
}

// --- the seam to ADR 0036 -------------------------------------------------------
//
// `mfa_seam.rs` proves the joint against hand-built `Authenticated` values. These
// two drive it from a *real* ceremony, so the thing the product will actually
// hold — whatever `finish_authentication` returns — is the thing that satisfies a
// step-up and the thing the directory counts.

#[tokio::test]
async fn a_real_assertion_satisfies_a_real_step_up_challenge() {
    use seiva_auth_mfa::testing::{InMemoryBackupCodeStore, InMemoryMfaSecretStore, NotSealed};
    use seiva_auth_mfa::{FactorKind, Mfa, MfaPolicy};
    use seiva_auth_webauthn::step_up::{step_up_subject, verified};
    use seiva_ports::Clock as _;

    struct Frozen(std::time::SystemTime);
    impl seiva_ports::Clock for Frozen {
        fn now(&self) -> std::time::SystemTime {
            self.0
        }
    }

    let (passkeys, _) = service();
    let authenticator = Authenticator::new(11);
    let ana = registered(&passkeys, &authenticator).await;

    let begun = passkeys.begin_authentication(ana).await.unwrap();
    let signed = passkeys
        .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 3))
        .await
        .unwrap();

    let clock = Frozen(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
    let now = clock.now();
    let factor = Mfa::unthrottled(
        InMemoryMfaSecretStore::new(),
        InMemoryBackupCodeStore::new(),
        NotSealed,
        clock,
        MfaPolicy::new(),
    );
    let challenge = factor.challenge(&step_up_subject(ana), "organisation.delete");

    let proof = challenge
        .satisfied_by(&verified(&signed), now)
        .expect("what finish_authentication returns satisfies the step-up");
    assert!(proof.authorises(&step_up_subject(ana), "organisation.delete", now));
    assert_eq!(proof.factor(), FactorKind::Passkey);
    assert!(
        proof.factor().is_phishing_resistant(),
        "which is the whole reason a passkey may reach an action a code may not"
    );
}

#[tokio::test]
async fn the_directory_counts_a_registered_passkey_and_stops_counting_a_removed_one() {
    use seiva_auth_mfa::EnrolledFactor;
    use seiva_auth_webauthn::step_up::step_up_subject;

    let (passkeys, _) = service();
    let authenticator = Authenticator::new(12);
    let ana = registered(&passkeys, &authenticator).await;
    let subject = step_up_subject(ana);

    assert!(
        passkeys.is_enrolled(&subject).await.unwrap(),
        "a registered passkey is a second factor, and this is how a mandatory \
         policy comes to know it"
    );

    assert!(passkeys
        .remove(ana, &b64(&authenticator.credential_id))
        .await
        .unwrap());
    assert!(
        !passkeys.is_enrolled(&subject).await.unwrap(),
        "and the day it is removed the policy sees that too, on the next request"
    );
}

/// The same ceremonies across two replicas, over a real Redis `ChallengeStore`.
///
/// Everything above runs both halves of a ceremony in one process, which is the
/// one thing a multi-replica deployment cannot promise. These drive the real
/// authenticator and `webauthn-rs` against two **separately connected** stores,
/// so what is proved is that a ceremony begun on one pod finishes on another —
/// the ADR 0037 item this store exists for. Skips without
/// `SEIVA_REDIS_TEST_URL`.
#[cfg(feature = "redis")]
mod across_pods {
    use super::{ana, b64, Authenticator, ORIGIN, RP_ID};
    use seiva_auth_webauthn::memory::InMemoryCredentialStore;
    use seiva_auth_webauthn::redis_challenges::RedisChallengeStore;
    use seiva_auth_webauthn::{Passkeys, RelyingParty};
    use std::sync::Arc;
    use std::time::Duration;
    use uuid::Uuid;

    type Pod = Passkeys<Arc<InMemoryCredentialStore>, RedisChallengeStore>;

    /// One pod: its own Redis connection, the cluster's shared credential store.
    async fn pod(credentials: &Arc<InMemoryCredentialStore>, url: &str) -> Pod {
        let rp = RelyingParty {
            id: RP_ID.into(),
            origin: ORIGIN.parse().unwrap(),
            name: "Example".into(),
        };
        let challenges = RedisChallengeStore::connect(url)
            .await
            .expect("connect to the test Redis")
            .with_prefix("seiva:test:across_pods:");
        Passkeys::new(&rp, Arc::clone(credentials), challenges)
            .unwrap()
            .with_ttl(Duration::from_secs(60))
    }

    #[tokio::test]
    async fn a_ceremony_begun_on_one_pod_finishes_on_the_other() {
        let Ok(url) = std::env::var("SEIVA_REDIS_TEST_URL") else {
            eprintln!("skipping: set SEIVA_REDIS_TEST_URL to run the two-pod passkey proof");
            return;
        };
        // One cluster: two pods, one directory of credentials, two connections.
        let credentials = Arc::new(InMemoryCredentialStore::new());
        let pod_a = pod(&credentials, &url).await;
        let pod_b = pod(&credentials, &url).await;

        let authenticator = Authenticator::new(1);
        let (id, subject) = ana();

        // Registration: the browser gets its options from A and posts the
        // response to B. With the in-memory store this is where a real
        // deployment's sign-up breaks.
        let begun = pod_a.begin_registration(&subject).await.unwrap();
        let response = authenticator.register(&begun.options);
        let stored = pod_b
            .finish_registration(id, &begun.ceremony, &response)
            .await
            .expect("the pod that did not begin it must be able to finish it");
        assert_eq!(stored.id, b64(&authenticator.credential_id));
        assert_eq!(stored.subject, id);
        assert_eq!(
            pod_a.list(id).await.unwrap().len(),
            1,
            "and the credential B wrote is the one A lists"
        );

        // Authentication, the other way round.
        let begun = pod_b.begin_authentication(id).await.unwrap();
        let signed = pod_a
            .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 2))
            .await
            .expect("and back the other way");
        assert_eq!(signed.subject, id);
        assert!(signed.user_verified);

        // The challenge is spent, wherever it is asked from: a captured response
        // replayed against the other pod is refused too.
        let begun = pod_a.begin_authentication(id).await.unwrap();
        let signed = authenticator.sign(&begun.options, 3);
        pod_b
            .finish_authentication(&begun.ceremony, &signed)
            .await
            .expect("first finish");
        pod_a
            .finish_authentication(&begun.ceremony, &signed)
            .await
            .expect_err("a replay against ANOTHER pod must be refused: the ceremony was taken");
    }

    #[tokio::test]
    async fn an_unknown_subject_is_refused_before_redis_is_asked_to_invent_one() {
        let Ok(url) = std::env::var("SEIVA_REDIS_TEST_URL") else {
            eprintln!("skipping: set SEIVA_REDIS_TEST_URL to run the two-pod passkey proof");
            return;
        };
        let credentials = Arc::new(InMemoryCredentialStore::new());
        let pod_a = pod(&credentials, &url).await;
        pod_a
            .begin_authentication(Uuid::from_u128(0xDEAD))
            .await
            .expect_err("a subject with no passkey cannot begin an authentication");
    }
}
