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
    use seiva_core::ports::Clock as _;

    struct Frozen(std::time::SystemTime);
    impl seiva_core::ports::Clock for Frozen {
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

/// The durable passkey directory — the other half of a multi-replica deployment
/// (ADR 0037).
///
/// `across_pods` above hands both pods one `Arc` of the same in-memory
/// directory, which is a test fixture and not a deployment: two real replicas
/// each hold their own map, so a passkey registered against one does not exist
/// against the other. These tests give each pod its own connection to one
/// Postgres, which is what a deployment has.
///
/// The store-level assertions are written **once** and run over both the double
/// and Postgres, so the two cannot drift: a product that developed against the
/// double meets the same answers in production.
///
/// ```console
/// $ podman run -d --rm --name seiva-passkey-pg \
///     -e POSTGRES_PASSWORD=seiva -e POSTGRES_DB=seiva \
///     -p 127.0.0.1:55461:5432 postgres:16
/// $ SEIVA_WEBAUTHN_TEST_DSN=postgres://postgres:seiva@127.0.0.1:55461/seiva \
///     cargo test --manifest-path crates/seiva-auth-webauthn/Cargo.toml
/// ```
#[cfg(feature = "postgres")]
mod durable_credentials {
    use super::{ana, b64, service, Authenticator, ORIGIN, RP_ID};
    use seiva_auth_webauthn::memory::{InMemoryChallengeStore, InMemoryCredentialStore};
    use seiva_auth_webauthn::pg_credentials::{
        ConfigError, PgCredentialStore, PgCredentialsConfig,
    };
    use seiva_auth_webauthn::{
        CredentialStore, PasskeyError, Passkeys, RelyingParty, StoredCredential,
    };
    use std::time::Duration;
    use uuid::Uuid;
    use webauthn_rs::prelude::Passkey;

    /// The DSN, or `None` with a reason printed.
    fn dsn() -> Option<String> {
        match std::env::var("SEIVA_WEBAUTHN_TEST_DSN") {
            Ok(dsn) => Some(dsn),
            Err(_) => {
                eprintln!(
                    "skipping: set SEIVA_WEBAUTHN_TEST_DSN to run the durable passkey proofs"
                );
                None
            }
        }
    }

    /// A store over its own table, created empty. Each test owns one, so the file
    /// runs in parallel against one server.
    async fn store(dsn: &str, table: &str) -> PgCredentialStore {
        let config = PgCredentialsConfig::new()
            .with_table(format!("pk_{table}"))
            .expect("a bare identifier");
        let store = PgCredentialStore::connect(dsn, config)
            .await
            .expect("SEIVA_WEBAUTHN_TEST_DSN is set, so connecting to it must succeed");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP TABLE IF EXISTS {}",
            store.table()
        )))
        .execute(store.pool())
        .await
        .expect("drop any table a previous run left");
        store.migrate().await.expect("migrate");
        store
    }

    /// One real passkey, registered through a real ceremony: nothing here
    /// hand-builds the opaque part.
    async fn a_real_credential() -> StoredCredential {
        let (passkeys, _) = service();
        let authenticator = Authenticator::new(1);
        let (id, subject) = ana();
        let begun = passkeys.begin_registration(&subject).await.unwrap();
        let response = authenticator.register(&begun.options);
        passkeys
            .finish_registration(id, &begun.ceremony, &response)
            .await
            .expect("register")
    }

    /// The same passkey filed under another credential id. A store keys on
    /// `StoredCredential::id` and never reads the id inside the opaque passkey, so
    /// this is enough to give a store several rows to tell apart.
    fn with_id(credential: &StoredCredential, id: &str) -> StoredCredential {
        StoredCredential {
            id: id.to_owned(),
            ..credential.clone()
        }
    }

    fn with_subject(credential: &StoredCredential, subject: Uuid) -> StoredCredential {
        StoredCredential {
            subject,
            ..credential.clone()
        }
    }

    /// The same passkey with its signature counter set to `counter`.
    ///
    /// `webauthn-rs` moves the counter only from an authentication result, so a
    /// test that wants a particular one rewrites the serialisation — the same
    /// field a store fences on, which is why a shape change breaks this too.
    fn with_counter(credential: &StoredCredential, counter: u64) -> StoredCredential {
        let mut value = serde_json::to_value(&credential.passkey).unwrap();
        value["cred"]["counter"] = serde_json::json!(counter);
        let passkey: Passkey = serde_json::from_value(value).expect("a passkey back");
        StoredCredential {
            passkey,
            ..credential.clone()
        }
    }

    /// The same passkey with its backup state flipped to `backed_up`.
    fn with_backup_state(credential: &StoredCredential, backed_up: bool) -> StoredCredential {
        let mut value = serde_json::to_value(&credential.passkey).unwrap();
        value["cred"]["backup_state"] = serde_json::json!(backed_up);
        let passkey: Passkey = serde_json::from_value(value).expect("a passkey back");
        StoredCredential {
            passkey,
            ..credential.clone()
        }
    }

    /// A field a store kept for `id`, read out of the passkey it answers with.
    async fn kept_field(
        store: &dyn CredentialStore,
        subject: Uuid,
        id: &str,
        field: &str,
    ) -> serde_json::Value {
        let credential = store
            .of_subject(subject)
            .await
            .expect("read")
            .into_iter()
            .find(|c| c.id == id)
            .expect("the passkey is kept");
        serde_json::to_value(&credential.passkey).unwrap()["cred"][field].clone()
    }

    /// The counter a store kept for `id`.
    async fn kept_counter(store: &dyn CredentialStore, subject: Uuid, id: &str) -> u64 {
        kept_field(store, subject, id, "counter")
            .await
            .as_u64()
            .expect("a readable counter")
    }

    /// Every assertion the port makes, over whichever store is handed in.
    ///
    /// Written once on purpose: a double that answers differently from the
    /// durable store is a test suite that proves nothing about production.
    async fn the_port_is_held(store: &dyn CredentialStore, base: &StoredCredential) {
        let ana = base.subject;
        let bruno = Uuid::from_u128(0xB121);

        // Nothing kept: an empty answer, not an error, and not a missing one.
        assert!(store.of_subject(ana).await.expect("read").is_empty());

        let first = with_counter(&with_id(base, "cred-one"), 3);
        store.insert(&first).await.expect("insert");
        let kept = store.of_subject(ana).await.expect("read");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "cred-one");
        assert_eq!(kept[0].subject, ana);
        assert_eq!(
            serde_json::to_value(&kept[0].passkey).unwrap(),
            serde_json::to_value(&first.passkey).unwrap(),
            "the passkey comes back exactly as it went in: it is the public key, \
             the counter and the flags, and a store that reshaped any of them \
             would break verification months later"
        );

        // A credential id already kept is an error — for its own subject and for
        // anybody else, because the browser sends the id alone and two people
        // holding one id is a sign-in that cannot say whose it is.
        store
            .insert(&first)
            .await
            .expect_err("the same id again is refused");
        store
            .insert(&with_subject(&first, bruno))
            .await
            .expect_err("and refused for another subject too");
        assert_eq!(store.of_subject(bruno).await.expect("read").len(), 0);

        // One subject's passkeys are one subject's.
        let theirs = with_id(base, "cred-theirs");
        store
            .insert(&with_subject(&theirs, bruno))
            .await
            .expect("insert for the other subject");
        assert_eq!(store.of_subject(ana).await.expect("read").len(), 1);
        assert_eq!(store.of_subject(bruno).await.expect("read").len(), 1);

        // The order is the byte order of the id. These four sort one way by bytes
        // and another under a locale collation, which folds case and ignores `-`
        // and `_` — and a base64url id is made of exactly those.
        for id in ["_z", "Ab", "-a", "ab"] {
            store.insert(&with_id(base, id)).await.expect("insert");
        }
        let ids: Vec<String> = store
            .of_subject(ana)
            .await
            .expect("read")
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(
            ids,
            vec!["-a", "Ab", "_z", "ab", "cred-one"],
            "both stores must answer in one order, or no suite can hold both"
        );

        // An update moves the counter forward.
        store
            .update(&with_counter(&first, 9))
            .await
            .expect("update");
        assert_eq!(kept_counter(store, ana, "cred-one").await, 9);

        // And never backwards, and that is not an error: it is what the loser of
        // a race between two pods offers, and its sign-in has already verified.
        store
            .update(&with_counter(&first, 4))
            .await
            .expect("a lower counter is accepted and ignored, not refused");
        assert_eq!(
            kept_counter(store, ana, "cred-one").await,
            9,
            "lowering the kept counter opens a replay window: a later ceremony \
             would begin at the lower one and accept an assertion already used"
        );

        // A synced passkey — an iCloud or a Google one — has no device counter:
        // it stays at zero for ever, and `update_credential` reports a change
        // only when a backup flag moves. A fence written `<` instead of `<=`
        // would drop every one of those updates, in silence, for the passkeys
        // most people actually carry.
        let synced = with_counter(&with_id(base, "cred-synced"), 0);
        store.insert(&synced).await.expect("insert");
        assert_eq!(
            kept_field(store, ana, "cred-synced", "backup_state").await,
            serde_json::json!(false)
        );
        store
            .update(&with_backup_state(&synced, true))
            .await
            .expect("update");
        assert_eq!(
            kept_field(store, ana, "cred-synced", "backup_state").await,
            serde_json::json!(true),
            "a passkey that never moves its counter must still be updatable, or \
             the flags webauthn-rs asks to keep are never kept at all"
        );

        // An unknown passkey cannot be updated, and neither can another
        // subject's: an update that silently did nothing would read as a counter
        // that never moves.
        store
            .update(&with_counter(&with_id(base, "cred-nobody"), 2))
            .await
            .expect_err("no such passkey");
        store
            .update(&with_subject(&with_counter(&first, 11), bruno))
            .await
            .expect_err("not that subject's passkey");
        assert_eq!(kept_counter(store, ana, "cred-one").await, 9);

        // Removal is the subject's own.
        assert!(
            !store.remove(bruno, "cred-one").await.expect("remove"),
            "another subject cannot remove this passkey"
        );
        assert!(store.remove(ana, "cred-one").await.expect("remove"));
        assert!(
            !store.remove(ana, "cred-one").await.expect("remove"),
            "and removing it twice is false, not an error"
        );
        assert!(store
            .of_subject(ana)
            .await
            .expect("read")
            .iter()
            .all(|c| c.id != "cred-one"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_in_memory_double_holds_the_port() {
        let base = a_real_credential().await;
        the_port_is_held(&InMemoryCredentialStore::new(), &base).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn postgres_holds_the_same_port() {
        let Some(dsn) = dsn() else { return };
        let base = a_real_credential().await;
        the_port_is_held(&store(&dsn, "port").await, &base).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_updates_racing_leave_the_higher_counter_kept() {
        let Some(dsn) = dsn() else { return };
        let base = a_real_credential().await;
        let store = std::sync::Arc::new(store(&dsn, "race").await);
        let credential = with_counter(&with_id(&base, "cred-race"), 0);
        store.insert(&credential).await.expect("insert");

        // Two pods finishing two ceremonies for one passkey. The lower write is
        // the one that must lose, whichever lands last. A fence read before the
        // row lock — `WITH kept AS (SELECT counter …)` — passes this test only by
        // luck, because Postgres re-checks the UPDATE's own `WHERE` against the
        // new version of the row and not a value carried in from a CTE.
        // Sixteen rounds: each is a coin flip for a store with no fence, so
        // sixteen leaves about two chances in ten thousand of a green by luck,
        // and every round costs three commits against a real disk.
        for round in 0..16u64 {
            let high = with_counter(&credential, 1_000 + round * 2);
            let low = with_counter(&credential, 999 + round * 2);
            let (a, b) = (std::sync::Arc::clone(&store), std::sync::Arc::clone(&store));
            let one = tokio::spawn(async move { a.update(&high).await });
            let two = tokio::spawn(async move { b.update(&low).await });
            one.await.unwrap().expect("the higher write");
            two.await
                .unwrap()
                .expect("the lower write is ignored, not refused");
            assert_eq!(
                kept_counter(&*store, credential.subject, "cred-race").await,
                1_000 + round * 2,
                "round {round}: the lower counter landed, so the kept counter \
                 went backwards and clone detection lost a step"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn migrating_twice_changes_nothing() {
        let Some(dsn) = dsn() else { return };
        let base = a_real_credential().await;
        let store = store(&dsn, "migrate").await;
        store
            .insert(&with_id(&base, "cred-keep"))
            .await
            .expect("insert");
        store.migrate().await.expect("a second migrate");
        assert_eq!(
            store.of_subject(base.subject).await.expect("read").len(),
            1,
            "a composition root calls migrate on every boot: a second call must \
             not empty the directory"
        );
    }

    #[test]
    fn a_table_name_that_is_not_an_identifier_is_refused() {
        // The name is interpolated into every statement, so this is the only
        // place it can be checked.
        for bad in [
            "",
            "1pk",
            "pk passkeys",
            "pk\"; DROP TABLE users; --",
            "pk-keys",
        ] {
            assert_eq!(
                PgCredentialsConfig::new().with_table(bad).unwrap_err(),
                ConfigError::InvalidTable(bad.to_owned()),
                "{bad:?} must not reach a statement"
            );
        }
        assert!(PgCredentialsConfig::new()
            .with_table("seiva_passkeys_v2")
            .is_ok());
    }

    type Pod = Passkeys<PgCredentialStore, InMemoryChallengeStore>;

    /// One replica: its own connection to the shared directory, its own ceremony
    /// store — because this file's subject is the credentials, and a ceremony
    /// begun and finished on the same pod needs nothing shared.
    async fn pod(dsn: &str, table: &str) -> Pod {
        let config = PgCredentialsConfig::new()
            .with_table(format!("pk_{table}"))
            .expect("a bare identifier");
        let credentials = PgCredentialStore::connect(dsn, config)
            .await
            .expect("connect");
        let rp = RelyingParty {
            id: RP_ID.into(),
            origin: ORIGIN.parse().unwrap(),
            name: "Example".into(),
        };
        Passkeys::new(&rp, credentials, InMemoryChallengeStore::new())
            .unwrap()
            .with_ttl(Duration::from_secs(60))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_passkey_registered_on_one_pod_signs_in_on_the_other() {
        let Some(dsn) = dsn() else { return };
        let _ = store(&dsn, "signin").await; // an empty table for this test
        let pod_a = pod(&dsn, "signin").await;
        let pod_b = pod(&dsn, "signin").await;
        let authenticator = Authenticator::new(1);
        let (id, subject) = ana();

        let begun = pod_a.begin_registration(&subject).await.unwrap();
        let response = authenticator.register(&begun.options);
        let stored = pod_a
            .finish_registration(id, &begun.ceremony, &response)
            .await
            .expect("register on A");
        assert_eq!(stored.id, b64(&authenticator.credential_id));

        // B never saw the registration. With the in-memory directory this is
        // where a real deployment's sign-in is refused as "no such credential".
        let begun = pod_b
            .begin_authentication(id)
            .await
            .expect("B must know Ana has a passkey");
        let signed = pod_b
            .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 2))
            .await
            .expect("the guarantee the durable store exists for");
        assert_eq!(signed.subject, id);
        assert_eq!(signed.credential_id, stored.id);
        assert!(signed.user_verified);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_replayed_assertion_is_refused_on_the_pod_that_did_not_see_it() {
        let Some(dsn) = dsn() else { return };
        let _ = store(&dsn, "clone").await;
        let pod_a = pod(&dsn, "clone").await;
        let pod_b = pod(&dsn, "clone").await;
        let authenticator = Authenticator::new(2);
        let (id, subject) = ana();

        let begun = pod_a.begin_registration(&subject).await.unwrap();
        let response = authenticator.register(&begun.options);
        pod_a
            .finish_registration(id, &begun.ceremony, &response)
            .await
            .expect("register on A");

        // A sign-in on A at counter 5. A writes the counter to the directory.
        let begun = pod_a.begin_authentication(id).await.unwrap();
        pod_a
            .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 5))
            .await
            .expect("the first sign-in");

        // Now the same counter against B: a cloned authenticator, replaying what
        // it signed before. B reads the counter A wrote, so it refuses. With a
        // per-pod directory B would read a counter of zero and let it through —
        // clone detection would be per-pod, which is the same as absent.
        let begun = pod_b.begin_authentication(id).await.unwrap();
        let error = pod_b
            .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 5))
            .await
            .expect_err("a counter that did not move must be refused on any pod");
        assert!(
            matches!(error, PasskeyError::PossibleClone),
            "and refused as a possible clone, not as some other failure: {error:?}"
        );

        // A genuine next assertion still works, from either pod.
        let begun = pod_b.begin_authentication(id).await.unwrap();
        pod_b
            .finish_authentication(&begun.ceremony, &authenticator.sign(&begun.options, 6))
            .await
            .expect("the real authenticator moves on");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_passkey_removed_on_one_pod_is_gone_on_the_other() {
        let Some(dsn) = dsn() else { return };
        let _ = store(&dsn, "removal").await;
        let pod_a = pod(&dsn, "removal").await;
        let pod_b = pod(&dsn, "removal").await;
        let authenticator = Authenticator::new(3);
        let (id, subject) = ana();

        let begun = pod_a.begin_registration(&subject).await.unwrap();
        let response = authenticator.register(&begun.options);
        let stored = pod_a
            .finish_registration(id, &begun.ceremony, &response)
            .await
            .expect("register on A");

        assert!(pod_b.remove(id, &stored.id).await.expect("remove on B"));
        assert!(
            pod_a.list(id).await.expect("list").is_empty(),
            "a passkey a person revoked must be gone from every replica at once, \
             or the lost device still signs in on half the cluster"
        );
        pod_a
            .begin_authentication(id)
            .await
            .expect_err("and she has nothing left to authenticate with");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_directory_outlives_the_process_that_wrote_it() {
        let Some(dsn) = dsn() else { return };
        let base = a_real_credential().await;
        let first = store(&dsn, "restart").await;
        first
            .insert(&with_counter(&with_id(&base, "cred-durable"), 12))
            .await
            .expect("insert");
        drop(first);

        // A fresh pool and a fresh store, as a restarted pod has.
        let config = PgCredentialsConfig::new()
            .with_table("pk_restart")
            .expect("a bare identifier");
        let again = PgCredentialStore::connect(&dsn, config)
            .await
            .expect("connect");
        assert_eq!(kept_counter(&again, base.subject, "cred-durable").await, 12);
    }
}
