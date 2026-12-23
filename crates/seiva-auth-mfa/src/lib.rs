//! The ADR 0036 second factor: TOTP, recovery codes and step-up.
//!
//! Seiva authenticated a caller with **one** factor, so a phished password was a
//! full account takeover. This crate is the horizontal mechanism — RFC 6238 is the
//! same for every product — and leaves the policy (which actions demand a fresh
//! challenge, whether an organisation mandates the factor) to the product.
//!
//! # What this crate refuses to get wrong
//!
//! **The secret is a credential.** It is drawn from the OS CSPRNG, returned
//! exactly once inside the provisioning URI, and stored **sealed** — the store
//! holds a `sv1:` blob, not bytes, and with the `kms` feature that blob comes from
//! `seiva-kms`'s real key ring bound to associated data. Without the feature the
//! only sealer is `NotSealed`, whose name is the documentation.
//!
//! **A one-time password is one-time.** The verifier accepts a small window of
//! adjacent time-steps, because phones drift, and then refuses every counter at
//! or below the last one it accepted. Without that refusal a code glimpsed over a
//! shoulder stays valid for the rest of its step — and with a skew window, for
//! the rest of several.
//!
//! **Enrolment confirms before it arms.** `begin_enrolment` stores nothing;
//! `confirm_enrolment` requires one valid code first. A secret that was stored
//! wrong therefore locks nobody out: the factor is simply never armed.
//!
//! **Nothing cryptographic is written here.** HMAC from `hmac`, hashes from
//! `sha1`/`sha2`, base32 from `data-encoding`, constant-time comparison from
//! `subtle`, password hashing from `seiva-auth`'s Argon2id.

#![forbid(unsafe_code)]
#![warn(missing_docs, clippy::pedantic)]

use std::fmt;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use seiva_core::ports::{BoxError, Clock, PortResult};

pub mod admin;
pub mod admission;
pub mod backup;
pub mod factor;
#[cfg(feature = "kms")]
pub mod kms;
mod provisioning;
#[cfg(feature = "testing")]
pub mod testing;
pub mod throttle;
pub mod totp;

pub use admin::{
    enrolment_page_size, DisarmRecord, EnrolmentDirectory, FactorStatus, DEFAULT_ENROLMENT_PAGE,
    DISARM_ACTION, MAX_ENROLMENT_PAGE,
};
pub use admission::{is_enrolment_action, Admission, ENROLMENT_ACTIONS};
pub use backup::{BackupCode, StoredBackupCode, DEFAULT_BACKUP_CODES};
pub use factor::{EnrolledFactor, FactorKind, VerifiedElsewhere};
pub use provisioning::{Provisioning, ProvisioningError};
pub use throttle::{GuessBudget, Purpose, Throttle, ThrottlePolicy};
pub use totp::{Algorithm, Totp, TotpError, TotpSecret};

/// A sealed TOTP secret, as the store holds it.
///
/// Opaque on purpose: the inner string is a `seiva-kms` `sv1:` blob, and nothing
/// outside a [`SecretSealer`] should read it. `Debug` renders only the format
/// prefix, so a log line proves the secret was sealed without carrying it.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedSecret(String);

impl SealedSecret {
    /// Wraps a sealed blob. A sealer calls this; nothing else should.
    #[must_use]
    pub fn new(blob: impl Into<String>) -> Self {
        Self(blob.into())
    }

    /// The blob, for a store to persist.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SealedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let prefix = self.0.split(':').next().unwrap_or("");
        write!(f, "SealedSecret({prefix}:<redacted>)")
    }
}

/// Seals and opens a TOTP secret.
///
/// Synchronous, because the real implementation — `seiva-kms`'s key ring — is
/// AES-GCM over a cached data key and does no I/O. `record` is bound into the
/// associated data, so a sealed secret cannot be moved from one subject to
/// another: an attacker with write access to the table cannot copy their own
/// enrolment onto someone else's row.
pub trait SecretSealer: Send + Sync {
    /// Seals `secret` for `record`.
    ///
    /// # Errors
    ///
    /// Whatever the key ring reports.
    fn seal(&self, record: &str, secret: &TotpSecret) -> Result<SealedSecret, BoxError>;

    /// Opens `sealed`, which must have been sealed for the same `record`.
    ///
    /// # Errors
    ///
    /// Whatever the key ring reports, including a refusal when the associated
    /// data does not match.
    fn open(&self, record: &str, sealed: &SealedSecret) -> Result<TotpSecret, BoxError>;
}

/// An armed second factor, as the store holds it.
#[derive(Clone, Debug)]
pub struct MfaFactor {
    /// The sealed secret.
    pub secret: SealedSecret,
    /// The highest time-step counter that has been accepted. `None` before the
    /// first successful verification.
    pub last_counter: Option<u64>,
    /// The parameters the secret was enrolled under. Stored rather than assumed:
    /// changing the step or digit count later would invalidate every enrolled
    /// authenticator silently.
    pub totp: Totp,
    /// When the factor was armed.
    pub armed_at: SystemTime,
}

/// Holds the sealed secret and the replay counter.
#[async_trait]
pub trait MfaSecretStore: Send + Sync {
    /// The armed factor for `subject`, if any.
    async fn get(&self, subject: &str) -> PortResult<Option<MfaFactor>>;

    /// Arms a factor for `subject`, replacing any previous one.
    async fn arm(&self, subject: &str, factor: MfaFactor) -> PortResult<()>;

    /// Advances the replay counter, **only** if the stored counter is still below
    /// `counter`.
    ///
    /// Returns `false` when it is not, which means a concurrent verification
    /// already accepted this step or a later one. An implementation must express
    /// this as one conditional update whose affected-row count it checks: a read
    /// followed by a write lets two requests in the same step both succeed, which
    /// is exactly the replay this counter exists to stop.
    async fn advance_counter(&self, subject: &str, counter: u64) -> PortResult<bool>;

    /// Disarms the factor, if one is armed. Returns whether anything was removed.
    async fn disarm(&self, subject: &str) -> PortResult<bool>;
}

/// Holds the hashed recovery codes.
#[async_trait]
pub trait BackupCodeStore: Send + Sync {
    /// Replaces `subject`'s codes with `codes`.
    async fn replace(&self, subject: &str, codes: Vec<StoredBackupCode>) -> PortResult<()>;

    /// `subject`'s codes, spent ones included.
    async fn list(&self, subject: &str) -> PortResult<Vec<StoredBackupCode>>;

    /// Marks the code whose hash is `hash` as spent, **only** if it is not spent
    /// already.
    ///
    /// Returns `false` when it was already spent — which is how a redemption is
    /// one-time under concurrency, and must likewise be one conditional update.
    async fn spend(&self, subject: &str, hash: &str) -> PortResult<bool>;
}

/// Per-organisation policy.
///
/// *Which* actions are sensitive is the product's policy and is not represented
/// here; the mechanism is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MfaPolicy {
    skew: u32,
    step_up_ttl: Duration,
    backup_codes: usize,
    mandatory: bool,
}

impl MfaPolicy {
    /// One step either side, a five-minute step-up, ten recovery codes, optional.
    #[must_use]
    pub fn new() -> Self {
        Self {
            skew: 1,
            step_up_ttl: Duration::from_secs(300),
            backup_codes: DEFAULT_BACKUP_CODES,
            mandatory: false,
        }
    }

    /// Sets how many adjacent time-steps either side are accepted, capped at 10.
    ///
    /// The cap is the point. A window of ±N accepts 2N+1 codes at once, so a wide
    /// window trades the factor's strength for a clock nobody fixed; ten steps is
    /// already five minutes of validity on the standard period.
    #[must_use]
    pub fn skew(mut self, steps: u32) -> Self {
        self.skew = steps.min(10);
        self
    }

    /// Sets how long a step-up challenge lives, clamped to 30 s–15 min.
    #[must_use]
    pub fn step_up_ttl(mut self, ttl: Duration) -> Self {
        self.step_up_ttl = ttl.clamp(Duration::from_secs(30), Duration::from_secs(900));
        self
    }

    /// Sets how many recovery codes an enrolment mints.
    #[must_use]
    pub fn backup_codes(mut self, count: usize) -> Self {
        self.backup_codes = count.clamp(1, 50);
        self
    }

    /// Whether the organisation requires the factor of everyone.
    #[must_use]
    pub fn mandatory(mut self, mandatory: bool) -> Self {
        self.mandatory = mandatory;
        self
    }

    /// The skew window, in steps.
    #[must_use]
    pub fn skew_window(self) -> u32 {
        self.skew
    }

    /// How long a step-up challenge lives.
    #[must_use]
    pub fn step_up_lifetime(self) -> Duration {
        self.step_up_ttl
    }

    /// How many recovery codes to mint.
    #[must_use]
    pub fn backup_code_count(self) -> usize {
        self.backup_codes
    }

    /// Whether the factor is required org-wide.
    #[must_use]
    pub fn is_mandatory(self) -> bool {
        self.mandatory
    }
}

impl Default for MfaPolicy {
    fn default() -> Self {
        Self::new()
    }
}

/// An enrolment waiting to be confirmed.
///
/// It holds the secret in the clear and lives in the caller's hands — typically
/// a short-lived server-side session — because the user has to scan it before
/// anything can be stored. `Debug` carries neither the secret nor the URI.
#[derive(Clone)]
pub struct PendingEnrolment {
    subject: String,
    secret: TotpSecret,
    totp: Totp,
    uri: String,
}

impl PendingEnrolment {
    /// Who is enrolling.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// The one-time `otpauth://` URI to render as a QR code.
    ///
    /// **This is the credential.** Render it, do not log it, and do not store it.
    #[must_use]
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// The parameters the secret was drawn under.
    #[must_use]
    pub fn parameters(&self) -> Totp {
        self.totp
    }
}

impl fmt::Debug for PendingEnrolment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingEnrolment")
            .field("subject", &self.subject)
            .field("secret", &self.secret)
            .field("totp", &self.totp)
            .field("uri", &"<redacted>")
            .finish()
    }
}

/// What a successful enrolment hands back, once.
#[derive(Debug)]
pub struct ArmedFactor {
    /// The recovery codes, in plain text, to show exactly once.
    pub backup_codes: Vec<BackupCode>,
}

/// A challenge the product mints before a sensitive action.
///
/// Holding a session is not consent to delete the organisation. The challenge
/// names the action it was minted for, and [`Mfa::verify_step_up`] refuses a proof
/// presented for a different one — otherwise a challenge obtained for "change
/// avatar" would authorise "delete organisation".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepUpChallenge {
    subject: String,
    action: String,
    expires_at: SystemTime,
}

impl StepUpChallenge {
    /// Who the challenge is for.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// Which action it authorises.
    #[must_use]
    pub fn action(&self) -> &str {
        &self.action
    }

    /// When it lapses.
    #[must_use]
    pub fn expires_at(&self) -> SystemTime {
        self.expires_at
    }

    /// Satisfies this challenge with a factor verified somewhere else.
    ///
    /// This is the seam ADR 0037's passkey factor crosses: `seiva-auth-webauthn`
    /// finishes its own ceremony, against its own origin and counter, and hands
    /// the result here to become the same [`StepUpProof`] a code would have
    /// produced — one that remembers it came from a passkey.
    ///
    /// Three things are checked, and none of them is the ceremony, which is the
    /// far side's business:
    ///
    /// 1. the challenge has not lapsed, read against `now` from the caller's own
    ///    clock, exactly as [`Mfa::verify_step_up`] reads it;
    /// 2. `verified` names **this** challenge's subject — a passkey assertion
    ///    carries the subject it was signed for, and one naming anybody else must
    ///    not satisfy this challenge, however valid that assertion is;
    /// 3. the user was verified, not merely present.
    ///
    /// No budget is spent: the far side's ceremony is single-use and already
    /// taken by the time it reports, so there is nothing here for a guesser to
    /// repeat.
    ///
    /// # Errors
    ///
    /// [`MfaError::ChallengeExpired`], [`MfaError::FactorSubjectMismatch`],
    /// [`MfaError::UserNotVerified`].
    ///
    /// [`Mfa::verify_step_up`]: crate::Mfa::verify_step_up
    pub fn satisfied_by(
        &self,
        verified: &VerifiedElsewhere,
        now: SystemTime,
    ) -> MfaResult<StepUpProof> {
        if now >= self.expires_at {
            return Err(MfaError::ChallengeExpired);
        }
        if verified.subject() != self.subject {
            return Err(MfaError::FactorSubjectMismatch);
        }
        if !verified.is_user_verified() {
            return Err(MfaError::UserNotVerified);
        }
        Ok(StepUpProof {
            subject: self.subject.clone(),
            action: self.action.clone(),
            expires_at: self.expires_at,
            factor: verified.kind(),
        })
    }
}

/// The proof a satisfied challenge produces, for a route to check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepUpProof {
    subject: String,
    action: String,
    expires_at: SystemTime,
    factor: FactorKind,
}

impl StepUpProof {
    /// Whether this proof authorises `action` for `subject` at `now`.
    ///
    /// All three are checked together, because a proof that is merely unexpired
    /// authorises nothing by itself.
    #[must_use]
    pub fn authorises(&self, subject: &str, action: &str, now: SystemTime) -> bool {
        self.subject == subject && self.action == action && now < self.expires_at
    }

    /// Who the proof is for.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// Which action it authorises.
    #[must_use]
    pub fn action(&self) -> &str {
        &self.action
    }

    /// Which factor satisfied the challenge.
    ///
    /// Carried so a route may hold a code to a lower ceiling than a passkey, and
    /// so the audit line says which one was presented. See
    /// [`FactorKind::is_phishing_resistant`].
    #[must_use]
    pub fn factor(&self) -> FactorKind {
        self.factor
    }
}

/// Why an MFA operation failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum MfaError {
    /// No factor is armed for this subject.
    NotEnrolled,
    /// A factor is already armed. Re-enrolling must disarm first, deliberately:
    /// silently replacing a working factor is how an attacker with a live session
    /// locks the owner out.
    AlreadyEnrolled,
    /// The code did not match any accepted step, or was replayed.
    IncorrectCode,
    /// The recovery code did not match, or was already spent.
    IncorrectBackupCode,
    /// The step-up challenge has lapsed.
    ChallengeExpired,
    /// The step-up proof was presented for a different action or subject.
    WrongAction,
    /// A factor verified elsewhere named a different subject than the challenge.
    ///
    /// Distinct from [`WrongAction`](Self::WrongAction) because it is not a user
    /// mistake: a passkey assertion carries the subject it was signed for, so one
    /// naming somebody else means the two came from different places.
    FactorSubjectMismatch,
    /// A factor verified elsewhere reported presence without user verification.
    UserNotVerified,
    /// The OS refused entropy.
    Entropy(String),
    /// A TOTP-level failure.
    Totp(TotpError),
    /// The sealer refused.
    Sealing(BoxError),
    /// Hashing a recovery code failed.
    Hashing(BoxError),
    /// A store failed.
    Store(BoxError),
    /// A privileged action was attempted without a step-up proof that authorises
    /// it: the wrong action, a lapsed window, or a proof minted for somebody
    /// other than the actor performing it.
    StepUpRequired,
    /// A recorded action was attempted with no reason given. An audit entry that
    /// says who and when but not why is an entry nobody can act on.
    NoReason,
    /// The guess budget for this subject and purpose is spent (ADR 0015). The
    /// attempt was refused **before** the secret was looked up, so this says
    /// nothing about whether the subject is enrolled.
    Throttled {
        /// How long until the window rolls over.
        retry_after: Duration,
    },
}

impl MfaError {
    /// What a client is told.
    ///
    /// A client is never told whether a subject is enrolled, whether a code was
    /// malformed or merely wrong, or whether a recovery code was unknown or
    /// already spent — each of those is an oracle, and the first is an account
    /// enumeration oracle. [`Throttled`](MfaError::Throttled) is answered
    /// plainly, because it is not one: the budget is spent before the secret is
    /// read, so an unenrolled subject reaches it on exactly the same attempt.
    #[must_use]
    pub fn public_reason(&self) -> &'static str {
        match self {
            MfaError::NotEnrolled
            | MfaError::IncorrectCode
            | MfaError::IncorrectBackupCode
            | MfaError::Totp(_) => "invalid_code",
            // The three ways a step-up can be refused read the same to a
            // client, which is the point: "start over" is the only useful
            // instruction, and saying *which* of them it was would tell an
            // attacker whether the subject they named exists and what it has
            // armed. The variants stay distinct for the operator's log.
            MfaError::ChallengeExpired
            | MfaError::WrongAction
            | MfaError::StepUpRequired
            | MfaError::FactorSubjectMismatch
            | MfaError::UserNotVerified => "challenge_invalid",
            // A caller's own mistake, not something a client provoked: it never
            // reaches an end user, and folding it into `challenge_invalid` would
            // send an operator hunting for an expired challenge.
            MfaError::NoReason => "reason_required",
            MfaError::AlreadyEnrolled => "already_enrolled",
            MfaError::Throttled { .. } => "too_many_attempts",
            MfaError::Entropy(_)
            | MfaError::Sealing(_)
            | MfaError::Hashing(_)
            | MfaError::Store(_) => "temporarily_unavailable",
        }
    }
}

impl fmt::Display for MfaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MfaError::NotEnrolled => f.write_str("no second factor is armed for this subject"),
            MfaError::AlreadyEnrolled => f.write_str("a second factor is already armed"),
            MfaError::IncorrectCode => f.write_str("the code did not match or was replayed"),
            MfaError::IncorrectBackupCode => {
                f.write_str("the recovery code did not match or was already spent")
            }
            MfaError::ChallengeExpired => f.write_str("the step-up challenge has expired"),
            MfaError::WrongAction => {
                f.write_str("the step-up proof was minted for a different action or subject")
            }
            MfaError::FactorSubjectMismatch => f.write_str(
                "the factor verified elsewhere names a different subject than the challenge",
            ),
            MfaError::UserNotVerified => {
                f.write_str("the factor verified elsewhere reported presence without verification")
            }
            MfaError::Entropy(why) => write!(f, "the OS refused entropy: {why}"),
            MfaError::Totp(error) => write!(f, "{error}"),
            MfaError::Sealing(error) => write!(f, "sealing the secret failed: {error}"),
            MfaError::Hashing(error) => write!(f, "hashing a recovery code failed: {error}"),
            MfaError::Store(error) => write!(f, "the MFA store failed: {error}"),
            MfaError::StepUpRequired => {
                f.write_str("this action needs a fresh step-up proof naming the actor")
            }
            MfaError::NoReason => f.write_str("a recorded action needs a reason"),
            MfaError::Throttled { retry_after } => {
                write!(f, "too many attempts; retry in {} s", retry_after.as_secs())
            }
        }
    }
}

impl std::error::Error for MfaError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            MfaError::Totp(error) => Some(error),
            MfaError::Sealing(error) | MfaError::Hashing(error) | MfaError::Store(error) => {
                Some(&**error)
            }
            _ => None,
        }
    }
}

impl From<TotpError> for MfaError {
    fn from(error: TotpError) -> Self {
        MfaError::Totp(error)
    }
}

/// The result of an MFA operation.
pub type MfaResult<T> = Result<T, MfaError>;

/// The second factor.
///
/// Composes a secret store, a recovery-code store, a sealer and a clock. It does
/// no I/O of its own beyond those, links no runtime, and is zero-cost for a
/// service that never enrols anyone.
pub struct Mfa<S, B, K, C> {
    secrets: S,
    backups: B,
    sealer: K,
    clock: C,
    policy: MfaPolicy,
    totp: Totp,
    throttle: Option<Throttle>,
}

impl<S, B, K, C> Mfa<S, B, K, C>
where
    S: MfaSecretStore,
    B: BackupCodeStore,
    K: SecretSealer,
    C: Clock,
{
    /// Assembles the factor.
    ///
    /// Deprecated because it does not say whether codes are throttled, and the
    /// answer it gives silently is "no". "Treat it as required" is not a
    /// requirement: it is a request, and a request is invisible in a diff. Use
    /// [`throttled`](Self::throttled) or [`unthrottled`](Self::unthrottled), one
    /// of which names what this one leaves to inference. Equivalent to
    /// `unthrottled`, and kept for one minor version.
    #[deprecated(
        since = "0.4.1",
        note = "say which: `Mfa::throttled` or `Mfa::unthrottled` (ADR 0036) — \
                an unthrottled factor is brute-forceable and must be chosen, \
                not defaulted into"
    )]
    pub fn new(secrets: S, backups: B, sealer: K, clock: C, policy: MfaPolicy) -> Self {
        Self::unthrottled(secrets, backups, sealer, clock, policy)
    }

    /// Assembles the factor **with** ADR 0015's limiter in front of every entry
    /// point that accepts a code, with a separate budget per [`Purpose`].
    ///
    /// This is the composition a deployment wants. Six digits is a
    /// one-in-a-million guess and the verifier is cheap HMAC, so nothing but the
    /// throttle makes that million matter.
    pub fn throttled(
        secrets: S,
        backups: B,
        sealer: K,
        clock: C,
        policy: MfaPolicy,
        throttle: Throttle,
    ) -> Self {
        Self {
            secrets,
            backups,
            sealer,
            clock,
            policy,
            totp: Totp::standard(),
            throttle: Some(throttle),
        }
    }

    /// Assembles the factor **without** a throttle, deliberately.
    ///
    /// **This composition is brute-forceable on its own.** It is legitimate only
    /// where something in front already counts the attempts — a gateway limiter,
    /// or a test measuring the factor itself — and the word is here so that a
    /// reviewer reads the choice on the line that makes it instead of inferring
    /// it from a call that says nothing.
    pub fn unthrottled(secrets: S, backups: B, sealer: K, clock: C, policy: MfaPolicy) -> Self {
        Self {
            secrets,
            backups,
            sealer,
            clock,
            policy,
            totp: Totp::standard(),
            throttle: None,
        }
    }

    /// Attaches a limiter to a factor that has none.
    ///
    /// Kept for a composition root that builds in stages; building it in one go
    /// with [`throttled`](Self::throttled) says the same thing in one line and
    /// cannot be half-done.
    #[must_use]
    pub fn with_throttle(mut self, throttle: Throttle) -> Self {
        self.throttle = Some(throttle);
        self
    }

    /// The limiter in force, if any. `None` means every code-accepting entry
    /// point is unthrottled.
    #[must_use]
    pub fn throttle(&self) -> Option<&Throttle> {
        self.throttle.as_ref()
    }

    /// Spends one unit of budget, or does nothing when no throttle is attached.
    async fn spend(&self, purpose: Purpose, subject: &str) -> MfaResult<()> {
        match &self.throttle {
            Some(throttle) => throttle.spend(purpose, subject).await,
            None => Ok(()),
        }
    }

    /// Uses non-standard TOTP parameters. Interoperability suffers; see
    /// [`Algorithm`].
    #[must_use]
    pub fn with_parameters(mut self, totp: Totp) -> Self {
        self.totp = totp;
        self
    }

    /// The policy in force.
    pub fn policy(&self) -> MfaPolicy {
        self.policy
    }

    /// The secret store, for a composition root that also exposes an admin view
    /// of who is enrolled — and for a test that asserts on what was stored
    /// rather than on what the facade reports.
    pub fn secrets(&self) -> &S {
        &self.secrets
    }

    /// The recovery-code store, likewise.
    pub fn backups(&self) -> &B {
        &self.backups
    }

    /// Draws a secret and returns the one-time provisioning URI. **Stores
    /// nothing.**
    ///
    /// The factor is not armed until [`confirm_enrolment`](Self::confirm_enrolment)
    /// sees one valid code, which proves the user's app holds the same secret. A
    /// secret stored before that proof would lock the user out of an account that
    /// now demands a code nobody can produce.
    ///
    /// # Errors
    ///
    /// [`MfaError::AlreadyEnrolled`] if a factor is armed, [`MfaError::Entropy`],
    /// or [`MfaError::Store`].
    pub async fn begin_enrolment(
        &self,
        subject: &str,
        provisioning: &Provisioning,
    ) -> MfaResult<PendingEnrolment> {
        if self
            .secrets
            .get(subject)
            .await
            .map_err(MfaError::Store)?
            .is_some()
        {
            return Err(MfaError::AlreadyEnrolled);
        }

        let secret = TotpSecret::generate()?;
        let uri = provisioning.uri(&secret, self.totp);
        Ok(PendingEnrolment {
            subject: subject.to_string(),
            secret,
            totp: self.totp,
            uri,
        })
    }

    /// Arms the factor once `code` proves the secret arrived, seals the secret,
    /// and mints the recovery codes.
    ///
    /// The code's counter is recorded as the last accepted one, so the very code
    /// that confirmed the enrolment cannot then be replayed as a login.
    ///
    /// # Errors
    ///
    /// [`MfaError::Throttled`], [`MfaError::IncorrectCode`],
    /// [`MfaError::Sealing`], [`MfaError::Hashing`], [`MfaError::Entropy`] or
    /// [`MfaError::Store`].
    pub async fn confirm_enrolment(
        &self,
        pending: &PendingEnrolment,
        code: &str,
        hasher: &dyn CodeHasher,
    ) -> MfaResult<ArmedFactor> {
        self.spend(Purpose::Enrolment, pending.subject()).await?;
        let now = self.clock.now();
        let counter = pending
            .totp
            .find_counter(&pending.secret, code, now, self.policy.skew_window(), None)?
            .ok_or(MfaError::IncorrectCode)?;

        let sealed = self
            .sealer
            .seal(pending.subject(), &pending.secret)
            .map_err(MfaError::Sealing)?;

        self.secrets
            .arm(
                pending.subject(),
                MfaFactor {
                    secret: sealed,
                    last_counter: Some(counter),
                    totp: pending.totp,
                    armed_at: now,
                },
            )
            .await
            .map_err(MfaError::Store)?;

        let codes = BackupCode::mint(self.policy.backup_code_count())?;
        let stored = codes
            .iter()
            .map(|code| {
                Ok(StoredBackupCode {
                    hash: hasher.hash(&code.normalised()).map_err(MfaError::Hashing)?,
                    spent: false,
                })
            })
            .collect::<MfaResult<Vec<_>>>()?;
        self.backups
            .replace(pending.subject(), stored)
            .await
            .map_err(MfaError::Store)?;

        Ok(ArmedFactor {
            backup_codes: codes,
        })
    }

    /// Verifies a TOTP code and advances the replay counter.
    ///
    /// # Errors
    ///
    /// [`MfaError::Throttled`] when the guess budget is spent — checked first,
    /// before the secret is read — then [`MfaError::NotEnrolled`],
    /// [`MfaError::IncorrectCode`] (which also covers a replay and a lost race on
    /// the counter), [`MfaError::Sealing`] or [`MfaError::Store`].
    pub async fn verify(&self, subject: &str, code: &str) -> MfaResult<()> {
        self.spend(Purpose::Verify, subject).await?;
        self.verify_code(subject, code).await
    }

    /// The verification itself, with no budget spent.
    ///
    /// Exists so [`verify_step_up`](Self::verify_step_up) spends the
    /// [`StepUp`](Purpose::StepUp) budget and only that one: delegating to
    /// [`verify`](Self::verify) would charge both, and a product that demands a
    /// fresh code for every sensitive action would spend its users' sign-in
    /// budget on routine work.
    async fn verify_code(&self, subject: &str, code: &str) -> MfaResult<()> {
        let factor = self
            .secrets
            .get(subject)
            .await
            .map_err(MfaError::Store)?
            .ok_or(MfaError::NotEnrolled)?;

        let secret = self
            .sealer
            .open(subject, &factor.secret)
            .map_err(MfaError::Sealing)?;

        let counter = factor
            .totp
            .find_counter(
                &secret,
                code,
                self.clock.now(),
                self.policy.skew_window(),
                factor.last_counter,
            )?
            .ok_or(MfaError::IncorrectCode)?;

        // A lost race here means another request in the same step already
        // advanced the counter — which is precisely the replay this guards, so it
        // is reported as a wrong code and not as a store failure.
        if !self
            .secrets
            .advance_counter(subject, counter)
            .await
            .map_err(MfaError::Store)?
        {
            return Err(MfaError::IncorrectCode);
        }
        Ok(())
    }

    /// Redeems a recovery code, one time only.
    ///
    /// Every stored code is checked, with no early return: stopping at the first
    /// match would make the response time report how far down the list the code
    /// sat.
    ///
    /// # Errors
    ///
    /// [`MfaError::Throttled`], [`MfaError::IncorrectBackupCode`] or
    /// [`MfaError::Store`].
    pub async fn redeem_backup_code(
        &self,
        subject: &str,
        code: &BackupCode,
        hasher: &dyn CodeHasher,
    ) -> MfaResult<()> {
        self.spend(Purpose::BackupCode, subject).await?;
        let stored = self.backups.list(subject).await.map_err(MfaError::Store)?;
        let normalised = code.normalised();

        let mut matched = None;
        for candidate in &stored {
            if hasher.verify(&normalised, &candidate.hash) && !candidate.spent {
                matched = Some(candidate.hash.clone());
            }
        }

        let hash = matched.ok_or(MfaError::IncorrectBackupCode)?;
        if !self
            .backups
            .spend(subject, &hash)
            .await
            .map_err(MfaError::Store)?
        {
            // Another request spent it between the read and the write: one-time
            // means one, and the loser is told the code is wrong.
            return Err(MfaError::IncorrectBackupCode);
        }
        Ok(())
    }

    /// How many unspent recovery codes remain.
    ///
    /// # Errors
    ///
    /// [`MfaError::Store`].
    pub async fn backup_codes_left(&self, subject: &str) -> MfaResult<usize> {
        Ok(self
            .backups
            .list(subject)
            .await
            .map_err(MfaError::Store)?
            .iter()
            .filter(|code| !code.spent)
            .count())
    }

    /// Mints a step-up challenge for `action`.
    #[must_use]
    pub fn challenge(&self, subject: &str, action: &str) -> StepUpChallenge {
        StepUpChallenge {
            subject: subject.to_string(),
            action: action.to_string(),
            expires_at: self.clock.now() + self.policy.step_up_lifetime(),
        }
    }

    /// Consumes a challenge with a fresh TOTP code, returning a proof.
    ///
    /// # Errors
    ///
    /// [`MfaError::ChallengeExpired`], [`MfaError::Throttled`] — spending the
    /// [`StepUp`](Purpose::StepUp) budget, not the sign-in one — or anything
    /// [`verify`](Self::verify) reports.
    pub async fn verify_step_up(
        &self,
        challenge: &StepUpChallenge,
        code: &str,
    ) -> MfaResult<StepUpProof> {
        // Expiry first: it is free, and it tells the caller only what the
        // challenge it is holding already says. Spending budget on a stale
        // challenge would let anyone replaying a captured one drain a live
        // subject's step-up budget without ever presenting a code.
        let now = self.clock.now();
        if now >= challenge.expires_at {
            return Err(MfaError::ChallengeExpired);
        }
        self.spend(Purpose::StepUp, challenge.subject()).await?;
        self.verify_code(challenge.subject(), code).await?;
        Ok(StepUpProof {
            subject: challenge.subject.clone(),
            action: challenge.action.clone(),
            expires_at: challenge.expires_at,
            factor: FactorKind::Totp,
        })
    }

    /// Disarms the factor and clears the recovery codes.
    ///
    /// # Errors
    ///
    /// [`MfaError::Store`].
    /// Whether `subject` may be served `action` under this organisation's policy.
    ///
    /// Reads the secret store on every call rather than caching: an operator who
    /// takes a factor off takes effect on the next request, not whenever a cache
    /// expires.
    ///
    /// The enrolment path — [`ENROLMENT_ACTIONS`] — stays open to a subject with
    /// no factor. Without that, the day an organisation turns the flag on is the
    /// day every existing user is locked out of the only flow that would let them
    /// comply.
    ///
    /// It does **not** decide which actions are sensitive, which is the product's
    /// policy, and it does not authorise.
    ///
    /// # Errors
    ///
    /// [`MfaError::Store`].
    pub async fn admit(&self, subject: &str, action: &str) -> MfaResult<Admission> {
        if !self.policy.is_mandatory() || is_enrolment_action(action) {
            return Ok(Admission::Satisfied);
        }
        if self.is_enrolled(subject).await? {
            Ok(Admission::Satisfied)
        } else {
            Ok(Admission::EnrolmentRequired)
        }
    }

    /// Like [`admit`](Self::admit), but counting factors this crate did not build.
    ///
    /// A subject whose only factor is a passkey (ADR 0037) has a second factor,
    /// and `admit` cannot see it: it reads this crate's secret store, where that
    /// subject has nothing. Under a mandatory policy that answer sends somebody
    /// who is *already* protected off to enrol a weaker factor, which is both
    /// insulting and a downgrade. `others` are the directories that know.
    ///
    /// This crate's own factor is read first, because it is the one whose store
    /// is already open; the rest are asked in the order given, and the first
    /// armed factor ends the walk, so a product may put its cheapest directory
    /// first.
    ///
    /// **A directory that fails is not a directory that said no.** The error is
    /// returned. Folding it into [`Admission::EnrolmentRequired`] would mean that
    /// the hour a passkey store is unreachable is the hour every passkey user in
    /// the organisation is told to enrol a TOTP factor — an outage turning itself
    /// into a fleet-wide downgrade, which is the opposite of what the policy is
    /// for.
    ///
    /// # Errors
    ///
    /// [`MfaError::Store`], whether from this crate's store or from one of
    /// `others`.
    pub async fn admit_across(
        &self,
        subject: &str,
        action: &str,
        others: &[&dyn EnrolledFactor],
    ) -> MfaResult<Admission> {
        if self.admit(subject, action).await?.is_satisfied() {
            return Ok(Admission::Satisfied);
        }
        for directory in others {
            if directory
                .is_enrolled(subject)
                .await
                .map_err(MfaError::Store)?
            {
                return Ok(Admission::Satisfied);
            }
        }
        Ok(Admission::EnrolmentRequired)
    }

    /// One subject's factor, as an operator may be told about it.
    ///
    /// Carries no sealed secret, no replay counter and no recovery-code hash: an
    /// admin screen that can show them is an admin screen that can leak them, and
    /// none of the three answers an operator's question. A subject with no factor
    /// is reported, not refused — "this account is not enrolled" is the answer
    /// the support desk called about.
    ///
    /// # Errors
    ///
    /// [`MfaError::Store`].
    pub async fn factor_status(&self, subject: &str) -> MfaResult<FactorStatus> {
        let armed_at = self
            .secrets
            .get(subject)
            .await
            .map_err(MfaError::Store)?
            .map(|factor| factor.armed_at);
        let codes = self.backups.list(subject).await.map_err(MfaError::Store)?;
        Ok(FactorStatus::new(
            subject,
            armed_at,
            codes.iter().filter(|code| !code.spent).count(),
            codes.len(),
        ))
    }

    /// Takes the factor off, with a step-up proof and a reason, and returns the
    /// record of it.
    ///
    /// This is the account-recovery path, which is to say it is what an attacker
    /// asks the support desk to do for them. Three things stand in the way, and
    /// each is checked here rather than hoped for at the call site:
    ///
    /// - **`proof` must authorise [`DISARM_ACTION`] for `actor`, now.** A proof
    ///   minted for another action, or lapsed, or minted for the *subject* while
    ///   somebody else is the actor, is refused. The self-service case —
    ///   `actor == subject`, the owner stepping up to remove their own factor —
    ///   passes, because that is the same person proving the same thing.
    /// - **`reason` must say something.** Blank or whitespace is refused.
    /// - **The recovery codes go with it.** Leaving them behind leaves a second
    ///   door open on an account whose owner was told the factor is off.
    ///
    /// It does **not** authorise: this crate has no roles. Whatever route exposes
    /// this still decides that the caller may operate on this subject, and in
    /// this tenant.
    ///
    /// # Errors
    ///
    /// [`MfaError::StepUpRequired`], [`MfaError::NoReason`] or
    /// [`MfaError::Store`].
    pub async fn disarm_as(
        &self,
        actor: &str,
        proof: &StepUpProof,
        subject: &str,
        reason: &str,
    ) -> MfaResult<DisarmRecord> {
        let now = self.clock.now();
        if !proof.authorises(actor, DISARM_ACTION, now) {
            return Err(MfaError::StepUpRequired);
        }
        if reason.trim().is_empty() {
            return Err(MfaError::NoReason);
        }

        let codes_cleared = self
            .backups
            .list(subject)
            .await
            .map_err(MfaError::Store)?
            .iter()
            .filter(|code| !code.spent)
            .count();
        self.backups
            .replace(subject, Vec::new())
            .await
            .map_err(MfaError::Store)?;
        let was_enrolled = self
            .secrets
            .disarm(subject)
            .await
            .map_err(MfaError::Store)?;

        Ok(DisarmRecord::new(
            actor,
            subject,
            reason,
            now,
            was_enrolled,
            codes_cleared,
        ))
    }

    /// Disarms the factor and clears the recovery codes, with no proof and no
    /// record.
    ///
    /// The mechanism, for a flow that has its own record of why — closing an
    /// account, for instance. An operator taking a factor off a locked-out user
    /// should go through [`disarm_as`](Self::disarm_as) instead: an unrecorded
    /// disarm is the one an audit cannot reconstruct.
    ///
    /// # Errors
    ///
    /// [`MfaError::Store`].
    pub async fn disarm(&self, subject: &str) -> MfaResult<bool> {
        self.backups
            .replace(subject, Vec::new())
            .await
            .map_err(MfaError::Store)?;
        self.secrets.disarm(subject).await.map_err(MfaError::Store)
    }

    /// Whether a factor is armed.
    ///
    /// # Errors
    ///
    /// [`MfaError::Store`].
    pub async fn is_enrolled(&self, subject: &str) -> MfaResult<bool> {
        Ok(self
            .secrets
            .get(subject)
            .await
            .map_err(MfaError::Store)?
            .is_some())
    }
}

/// Hashes and verifies a recovery code.
///
/// A seam rather than a dependency: `seiva-auth`'s `PasswordHashers` implements it
/// at the composition root, so this crate does not pull Argon2 into a service that
/// never enrols anyone, and a deployment can keep one hashing policy for both
/// passwords and recovery codes (ADR 0017).
pub trait CodeHasher: Send + Sync {
    /// Hashes `code` into a PHC string.
    ///
    /// # Errors
    ///
    /// Whatever the hasher reports.
    fn hash(&self, code: &str) -> Result<String, BoxError>;

    /// Whether `code` matches `phc`. A malformed `phc` is `false`, never a panic:
    /// a corrupt row must fail closed.
    fn verify(&self, code: &str, phc: &str) -> bool;
}
