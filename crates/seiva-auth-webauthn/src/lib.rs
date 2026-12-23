//! Passkeys (WebAuthn / FIDO2) for Seiva — ADR 0037.
//!
//! [`Passkeys`] runs the two WebAuthn ceremonies over `webauthn-rs`, which owns
//! every byte of CBOR, COSE and attestation; nothing here parses them.
//!
//! - **Registration**: [`Passkeys::begin_registration`] mints the options for the
//!   browser's `navigator.credentials.create()` and keeps the ceremony state in the
//!   [`ChallengeStore`]; [`Passkeys::finish_registration`] verifies the response
//!   and keeps the credential in the [`CredentialStore`].
//! - **Authentication**: [`Passkeys::begin_authentication`] mints the options for
//!   `navigator.credentials.get()` over the subject's credentials;
//!   [`Passkeys::finish_authentication`] verifies the signature, the origin and the
//!   relying-party id, and that the signature counter moved forward, then stores
//!   the new counter.
//!
//! The properties the ADR asks for:
//!
//! - **A challenge is spent once.** A ceremony is *taken* from the store when it
//!   finishes, whatever the outcome, so a captured response cannot be replayed;
//!   one older than its TTL is refused even if the store still holds it.
//! - **A ceremony belongs to its subject.** A registration begun for one subject
//!   cannot be finished for another.
//! - **Origin and relying-party id are pinned** by `webauthn-rs`: a credential
//!   registered for the real site cannot sign in from a look-alike.
//! - **A counter that does not move forward is refused** ([`PasskeyError::PossibleClone`]):
//!   the authenticator may have been cloned. A credential whose counter is always
//!   zero (most synchronised passkeys) has no counter to check.
//! - **User verification is required** (PIN or biometrics on the authenticator),
//!   as `webauthn-rs`'s passkey ceremonies set it.
//!
//! The crate links no runtime and no database: both stores are ports. With the
//! `testing` feature, `memory` has in-memory doubles of each.

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use seiva_core::ports::BoxError;
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;
use webauthn_rs::prelude::{
    CreationChallengeResponse, CredentialID, Passkey, PasskeyAuthentication, PasskeyRegistration,
    PublicKeyCredential, RegisterPublicKeyCredential, RequestChallengeResponse, WebauthnError,
};
use webauthn_rs::{Webauthn, WebauthnBuilder};

#[cfg(feature = "testing")]
pub mod memory;
#[cfg(feature = "postgres")]
pub mod pg_credentials;
#[cfg(feature = "redis")]
pub mod redis_challenges;
pub mod step_up;

/// How long a ceremony may take, browser prompt included, when not configured.
pub const DEFAULT_CEREMONY_TTL: Duration = Duration::from_secs(300);

/// The relying party: the site the passkeys are bound to.
#[derive(Clone, Debug)]
pub struct RelyingParty {
    /// The relying-party id: the site's registrable domain, e.g. `example.com`.
    pub id: String,
    /// The exact origin the browser shows, e.g. `https://app.example.com`. Its
    /// host must be `id` or a subdomain of it.
    pub origin: Url,
    /// The name the authenticator shows the person.
    pub name: String,
}

/// The person a passkey is registered for.
#[derive(Clone, Debug)]
pub struct Subject<'a> {
    /// A stable id that never changes for this person (the WebAuthn user handle).
    pub id: Uuid,
    /// The account name the authenticator shows, e.g. an email address.
    pub name: &'a str,
    /// The person's display name.
    pub display_name: &'a str,
}

/// A registered passkey, as the [`CredentialStore`] keeps it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredCredential {
    /// The credential id, base64url without padding: what the browser sends back
    /// as `id` when it signs with this passkey.
    pub id: String,
    /// Whose passkey it is.
    pub subject: Uuid,
    /// The public key, the signature counter and the flags, as `webauthn-rs` keeps
    /// them. Serialisable; no secret: the private key never leaves the
    /// authenticator.
    pub passkey: Passkey,
}

/// The signature counter inside a passkey.
///
/// `webauthn-rs` keeps the counter in `Passkey`'s private `Credential` and
/// exposes it only behind its `danger-credential-internals` feature, so short of
/// turning that on the one way to read it is the serialisation that crate
/// documents as the thing to keep in a database. Reading it is what lets a store
/// refuse to walk the counter backwards — the comparison clone detection rests
/// on, which a last-writer-wins update can otherwise lower.
///
/// A passkey with no readable counter is an **error**, not a zero: failing closed
/// means the first test run after a `webauthn-rs` upgrade says the shape moved,
/// where a default would quietly switch the fence off and leave clone detection
/// resting on nothing.
#[cfg(any(feature = "postgres", feature = "testing"))]
pub(crate) fn counter_of(passkey: &Passkey) -> Result<i64, BoxError> {
    let value = serde_json::to_value(passkey)?;
    value
        .get("cred")
        .and_then(|cred| cred.get("counter"))
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| {
            BoxError::from(
                "this build of webauthn-rs serialises a passkey without a readable                  cred.counter, so a store cannot fence the signature counter",
            )
        })
}

/// A ceremony begun: the options the browser needs, and the ceremony id to send
/// back with its response.
#[derive(Clone, Debug, Serialize)]
pub struct Begun<T> {
    /// The id the finish call names. Opaque; random.
    pub ceremony: String,
    /// The options for `navigator.credentials.create()` / `.get()`.
    pub options: T,
}

/// A successful authentication.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authenticated {
    /// Who signed.
    pub subject: Uuid,
    /// With which passkey.
    pub credential_id: String,
    /// Whether the authenticator verified the person (PIN, biometrics).
    pub user_verified: bool,
}

/// Why a ceremony failed.
#[derive(Debug)]
pub enum PasskeyError {
    /// No such ceremony: never begun, already finished, or older than its TTL.
    UnknownCeremony,
    /// The ceremony was begun for another subject, or for the other ceremony.
    WrongCeremony,
    /// The subject has no passkey to authenticate with.
    NoCredentials,
    /// The signature counter did not move forward: the authenticator may have
    /// been cloned. The attempt is refused and the stored counter kept.
    PossibleClone,
    /// The response did not verify (signature, origin, relying-party id, user
    /// verification, a credential already registered, …).
    Rejected(WebauthnError),
    /// A store failed.
    Store(BoxError),
}

impl std::fmt::Display for PasskeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownCeremony => {
                f.write_str("no such passkey ceremony (finished, expired or never begun)")
            }
            Self::WrongCeremony => {
                f.write_str("the passkey ceremony belongs to another subject or step")
            }
            Self::NoCredentials => f.write_str("the subject has no passkey"),
            Self::PossibleClone => f.write_str(
                "the passkey's signature counter did not advance; it may have been cloned",
            ),
            Self::Rejected(e) => write!(f, "the passkey response did not verify: {e}"),
            Self::Store(e) => write!(f, "passkey store: {e}"),
        }
    }
}

impl std::error::Error for PasskeyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Rejected(e) => Some(e),
            Self::Store(e) => Some(e.as_ref()),
            _ => None,
        }
    }
}

impl From<WebauthnError> for PasskeyError {
    fn from(e: WebauthnError) -> Self {
        match e {
            WebauthnError::CredentialPossibleCompromise => Self::PossibleClone,
            other => Self::Rejected(other),
        }
    }
}

/// In-flight ceremony state, keyed by ceremony id (port).
///
/// The state is what `webauthn-rs` needs to finish; it stays on the server.
/// A multi-pod deployment needs a shared store, because the browser may finish on
/// another pod than the one it began on.
#[async_trait]
pub trait ChallengeStore: Send + Sync {
    /// Keep `state` under `ceremony` for at least `ttl`; it may be dropped after.
    async fn put(&self, ceremony: &str, state: Vec<u8>, ttl: Duration) -> Result<(), BoxError>;

    /// Remove and return the state under `ceremony`. A second call for the same
    /// ceremony returns `None`: that is what spends a challenge once.
    async fn take(&self, ceremony: &str) -> Result<Option<Vec<u8>>, BoxError>;
}

/// The registered passkeys (port).
#[async_trait]
pub trait CredentialStore: Send + Sync {
    /// The subject's passkeys.
    async fn of_subject(&self, subject: Uuid) -> Result<Vec<StoredCredential>, BoxError>;

    /// Keep a new passkey. A credential id already kept, for anyone, is an error.
    async fn insert(&self, credential: &StoredCredential) -> Result<(), BoxError>;

    /// Replace a kept passkey (same id, same subject): the counter moved.
    ///
    /// A store **must not** let the kept signature counter go backwards, and a
    /// `credential` carrying one no newer than what is kept must be accepted and
    /// ignored rather than refused. Clone detection is a comparison against the
    /// kept counter, so lowering it opens a replay window; and the caller that
    /// offers the lower one is the loser of a legitimate race between two pods,
    /// whose sign-in has already verified and must not now fail. An unknown
    /// credential is still an error.
    async fn update(&self, credential: &StoredCredential) -> Result<(), BoxError>;

    /// Remove the subject's passkey `id`; `false` if the subject has none by that id.
    async fn remove(&self, subject: Uuid, id: &str) -> Result<bool, BoxError>;
}

/// A challenge store behind an `Arc` is a challenge store.
///
/// Every composition root holds `Arc<dyn ChallengeStore>` — one Redis connection
/// shared by the whole process — and without this each one has to deref at the
/// call site.
#[async_trait]
impl<T: ChallengeStore + ?Sized> ChallengeStore for Arc<T> {
    async fn put(&self, ceremony: &str, state: Vec<u8>, ttl: Duration) -> Result<(), BoxError> {
        (**self).put(ceremony, state, ttl).await
    }

    async fn take(&self, ceremony: &str) -> Result<Option<Vec<u8>>, BoxError> {
        (**self).take(ceremony).await
    }
}

/// A credential store behind an `Arc` is a credential store.
#[async_trait]
impl<T: CredentialStore + ?Sized> CredentialStore for Arc<T> {
    async fn of_subject(&self, subject: Uuid) -> Result<Vec<StoredCredential>, BoxError> {
        (**self).of_subject(subject).await
    }

    async fn insert(&self, credential: &StoredCredential) -> Result<(), BoxError> {
        (**self).insert(credential).await
    }

    async fn update(&self, credential: &StoredCredential) -> Result<(), BoxError> {
        (**self).update(credential).await
    }

    async fn remove(&self, subject: Uuid, id: &str) -> Result<bool, BoxError> {
        (**self).remove(subject, id).await
    }
}

/// What a ceremony keeps between begin and finish.
#[derive(Serialize, Deserialize)]
struct Ceremony {
    subject: Uuid,
    /// Milliseconds since the epoch after which the ceremony is refused.
    expires_at_ms: u64,
    step: Step,
}

#[derive(Serialize, Deserialize)]
enum Step {
    Register(PasskeyRegistration),
    Authenticate(PasskeyAuthentication),
}

type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

fn system_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The passkey ceremonies over a [`CredentialStore`] and a [`ChallengeStore`].
pub struct Passkeys<C, K> {
    webauthn: Webauthn,
    credentials: C,
    challenges: K,
    ttl: Duration,
    now_ms: Clock,
}

impl<C: CredentialStore, K: ChallengeStore> Passkeys<C, K> {
    /// The ceremonies for `rp`, with [`DEFAULT_CEREMONY_TTL`].
    ///
    /// # Errors
    ///
    /// [`PasskeyError::Rejected`] when the origin is not the relying-party id or a
    /// subdomain of it, or is not `https` (bar `localhost`).
    pub fn new(rp: &RelyingParty, credentials: C, challenges: K) -> Result<Self, PasskeyError> {
        let webauthn = WebauthnBuilder::new(&rp.id, &rp.origin)?
            .rp_name(&rp.name)
            .timeout(DEFAULT_CEREMONY_TTL)
            .build()?;
        Ok(Self {
            webauthn,
            credentials,
            challenges,
            ttl: DEFAULT_CEREMONY_TTL,
            now_ms: Arc::new(system_ms),
        })
    }

    /// How long a ceremony may take before it is refused.
    #[must_use]
    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// The clock the TTL is measured on, in milliseconds since the epoch (tests).
    #[must_use]
    pub fn with_clock(mut self, now_ms: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        self.now_ms = Arc::new(now_ms);
        self
    }

    /// The subject's passkeys.
    ///
    /// # Errors
    ///
    /// [`PasskeyError::Store`] when the credential store fails.
    pub async fn list(&self, subject: Uuid) -> Result<Vec<StoredCredential>, PasskeyError> {
        self.credentials
            .of_subject(subject)
            .await
            .map_err(PasskeyError::Store)
    }

    /// Begin registering a passkey for `subject`. The subject's passkeys are
    /// excluded, so the same authenticator is not registered twice.
    ///
    /// # Errors
    ///
    /// [`PasskeyError::Store`] when a store fails; [`PasskeyError::Rejected`] when
    /// `webauthn-rs` cannot mint the challenge.
    pub async fn begin_registration(
        &self,
        subject: &Subject<'_>,
    ) -> Result<Begun<CreationChallengeResponse>, PasskeyError> {
        let exclude: Vec<CredentialID> = self
            .list(subject.id)
            .await?
            .iter()
            .map(|c| c.passkey.cred_id().clone())
            .collect();
        let (options, state) = self.webauthn.start_passkey_registration(
            subject.id,
            subject.name,
            subject.display_name,
            (!exclude.is_empty()).then_some(exclude),
        )?;
        let ceremony = self.keep(subject.id, Step::Register(state)).await?;
        Ok(Begun { ceremony, options })
    }

    /// Finish registering: verify the browser's `response` to the `ceremony` begun
    /// for `subject`, and keep the passkey.
    ///
    /// # Errors
    ///
    /// [`PasskeyError::UnknownCeremony`], [`PasskeyError::WrongCeremony`],
    /// [`PasskeyError::Rejected`] when the response does not verify, or
    /// [`PasskeyError::Store`].
    pub async fn finish_registration(
        &self,
        subject: Uuid,
        ceremony: &str,
        response: &RegisterPublicKeyCredential,
    ) -> Result<StoredCredential, PasskeyError> {
        let kept = self.take(ceremony).await?;
        let Step::Register(state) = kept.step else {
            return Err(PasskeyError::WrongCeremony);
        };
        if kept.subject != subject {
            return Err(PasskeyError::WrongCeremony);
        }
        let passkey = self
            .webauthn
            .finish_passkey_registration(response, &state)?;
        let credential = StoredCredential {
            id: credential_id_text(passkey.cred_id()),
            subject,
            passkey,
        };
        self.credentials
            .insert(&credential)
            .await
            .map_err(PasskeyError::Store)?;
        Ok(credential)
    }

    /// Begin authenticating `subject` with one of their passkeys.
    ///
    /// # Errors
    ///
    /// [`PasskeyError::NoCredentials`] when the subject has none;
    /// [`PasskeyError::Store`] or [`PasskeyError::Rejected`] otherwise.
    pub async fn begin_authentication(
        &self,
        subject: Uuid,
    ) -> Result<Begun<RequestChallengeResponse>, PasskeyError> {
        let passkeys: Vec<Passkey> = self
            .list(subject)
            .await?
            .into_iter()
            .map(|c| c.passkey)
            .collect();
        if passkeys.is_empty() {
            return Err(PasskeyError::NoCredentials);
        }
        let (options, state) = self.webauthn.start_passkey_authentication(&passkeys)?;
        let ceremony = self.keep(subject, Step::Authenticate(state)).await?;
        Ok(Begun { ceremony, options })
    }

    /// Finish authenticating: verify the browser's `response` to `ceremony`, check
    /// the counter moved forward, and keep the new counter.
    ///
    /// # Errors
    ///
    /// [`PasskeyError::UnknownCeremony`], [`PasskeyError::WrongCeremony`],
    /// [`PasskeyError::PossibleClone`] when the counter did not advance,
    /// [`PasskeyError::Rejected`] when the response does not verify, or
    /// [`PasskeyError::Store`].
    pub async fn finish_authentication(
        &self,
        ceremony: &str,
        response: &PublicKeyCredential,
    ) -> Result<Authenticated, PasskeyError> {
        let kept = self.take(ceremony).await?;
        let Step::Authenticate(state) = kept.step else {
            return Err(PasskeyError::WrongCeremony);
        };
        let result = self
            .webauthn
            .finish_passkey_authentication(response, &state)?;
        let id = credential_id_text(result.cred_id());
        let mut credential = self
            .list(kept.subject)
            .await?
            .into_iter()
            .find(|c| c.id == id)
            // Removed between begin and finish: no longer the subject's passkey.
            .ok_or(PasskeyError::NoCredentials)?;
        if credential.passkey.update_credential(&result) == Some(true) {
            self.credentials
                .update(&credential)
                .await
                .map_err(PasskeyError::Store)?;
        }
        Ok(Authenticated {
            subject: kept.subject,
            credential_id: id,
            user_verified: result.user_verified(),
        })
    }

    /// Remove the subject's passkey `id`; `false` if they have none by that id.
    ///
    /// # Errors
    ///
    /// [`PasskeyError::Store`] when the credential store fails.
    pub async fn remove(&self, subject: Uuid, id: &str) -> Result<bool, PasskeyError> {
        self.credentials
            .remove(subject, id)
            .await
            .map_err(PasskeyError::Store)
    }

    async fn keep(&self, subject: Uuid, step: Step) -> Result<String, PasskeyError> {
        let ceremony = Uuid::new_v4().simple().to_string();
        let ttl_ms = u64::try_from(self.ttl.as_millis()).unwrap_or(u64::MAX);
        let kept = Ceremony {
            subject,
            expires_at_ms: (self.now_ms)().saturating_add(ttl_ms),
            step,
        };
        let state = serde_json::to_vec(&kept).map_err(|e| PasskeyError::Store(Box::new(e)))?;
        self.challenges
            .put(&ceremony, state, self.ttl)
            .await
            .map_err(PasskeyError::Store)?;
        Ok(ceremony)
    }

    /// Take the ceremony out of the store — spent, whatever happens next — and
    /// refuse it if it is past its TTL.
    async fn take(&self, ceremony: &str) -> Result<Ceremony, PasskeyError> {
        let state = self
            .challenges
            .take(ceremony)
            .await
            .map_err(PasskeyError::Store)?
            .ok_or(PasskeyError::UnknownCeremony)?;
        let kept: Ceremony =
            serde_json::from_slice(&state).map_err(|e| PasskeyError::Store(Box::new(e)))?;
        if (self.now_ms)() > kept.expires_at_ms {
            return Err(PasskeyError::UnknownCeremony);
        }
        Ok(kept)
    }
}

/// A credential id as text: base64url without padding, as the browser sends it.
#[must_use]
pub fn credential_id_text(id: &CredentialID) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(id)
}
