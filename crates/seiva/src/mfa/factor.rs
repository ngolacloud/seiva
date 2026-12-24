//! Where a second factor verified **elsewhere** meets this one (ADR 0036/0037).
//!
//! ADR 0037's passkey factor lives in `seiva-auth-webauthn`, which is **outside
//! the workspace**: `webauthn-rs` asks Rust 1.89, above the workspace MSRV, and
//! is MPL-2.0. So `seiva::mfa` cannot depend on it, and the two crates can
//! only meet one way round — the passkey crate depending on this one. This module
//! is the side of that seam that lives here: the vocabulary for "a factor was
//! verified, by something that is not a TOTP code", and the two places that
//! vocabulary is read, [`StepUpChallenge::satisfied_by`] and
//! [`Mfa::admit_across`].
//!
//! [`StepUpChallenge::satisfied_by`]: crate::mfa::StepUpChallenge::satisfied_by
//! [`Mfa::admit_across`]: crate::mfa::Mfa::admit_across

use async_trait::async_trait;
use seiva_core::ports::PortResult;

/// Which factor satisfied a step-up.
///
/// A six-digit code read off a screen and a passkey bound to an origin are not
/// the same assurance, and a proof that cannot say which one it came from makes
/// that difference unauditable: the log line reads the same for a phished code
/// and a hardware key. [`StepUpProof::factor`] carries it.
///
/// [`StepUpProof::factor`]: crate::mfa::StepUpProof::factor
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FactorKind {
    /// A time-based code from this module (ADR 0036).
    Totp,
    /// A `WebAuthn` / FIDO2 passkey (ADR 0037).
    Passkey,
}

impl FactorKind {
    /// Whether a convincing copy of the login page can harvest this factor.
    ///
    /// A TOTP code is read by the user and retyped, so whoever is asking gets it;
    /// a passkey signs over the origin the browser is actually on, so the copy
    /// gets a signature that does not verify. Products use this to decide which
    /// actions a code may reach at all.
    #[must_use]
    pub fn is_phishing_resistant(self) -> bool {
        match self {
            Self::Passkey => true,
            Self::Totp => false,
        }
    }

    /// A stable word for the audit line. Never localised: it is read by machines.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Totp => "totp",
            Self::Passkey => "passkey",
        }
    }
}

/// A factor this module did not verify, offered to satisfy a step-up challenge.
///
/// There is deliberately **no constructor for [`FactorKind::Totp`]**. A TOTP
/// step-up goes through [`Mfa::verify_step_up`], which spends the step-up budget
/// and checks the code; a `VerifiedElsewhere::totp(..)` would be a way to mint
/// the same proof with neither. The only way to get a TOTP proof stays the one
/// that costs a code.
///
/// [`Mfa::verify_step_up`]: crate::mfa::Mfa::verify_step_up
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VerifiedElsewhere {
    kind: FactorKind,
    subject: String,
    user_verified: bool,
}

impl VerifiedElsewhere {
    /// A finished passkey assertion, as ADR 0037's `Authenticated` reports it.
    ///
    /// `user_verified` is that struct's own field, passed through rather than
    /// assumed: ADR 0037 requires user verification on both ceremonies, so a
    /// `false` here means something upstream changed, and
    /// [`StepUpChallenge::satisfied_by`] refuses it rather than trusting that the
    /// requirement still holds.
    ///
    /// [`StepUpChallenge::satisfied_by`]: crate::mfa::StepUpChallenge::satisfied_by
    #[must_use]
    pub fn passkey(subject: impl Into<String>, user_verified: bool) -> Self {
        Self {
            kind: FactorKind::Passkey,
            subject: subject.into(),
            user_verified,
        }
    }

    /// Which factor this was.
    #[must_use]
    pub fn kind(&self) -> FactorKind {
        self.kind
    }

    /// Who the far side says it verified.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// Whether the far side verified the *user*, not merely their presence.
    #[must_use]
    pub fn is_user_verified(&self) -> bool {
        self.user_verified
    }
}

/// A factor that can say whether a subject has armed it.
///
/// [`Mfa::admit_across`] reads this to answer the mandatory-policy question for a
/// subject whose only factor is a passkey. It asks nothing about verifying, so a
/// crate that cannot depend on this one's verification path can still implement
/// it; and it returns [`PortResult`] rather than a bare `bool`, because a store
/// that is down must not read as "not enrolled" — see [`Mfa::admit_across`].
///
/// [`Mfa::admit_across`]: crate::mfa::Mfa::admit_across
#[async_trait]
pub trait EnrolledFactor: Send + Sync {
    /// Which factor this directory speaks for.
    fn kind(&self) -> FactorKind;

    /// Whether `subject` has this factor armed.
    ///
    /// # Errors
    ///
    /// Whatever the backing store reports.
    async fn is_enrolled(&self, subject: &str) -> PortResult<bool>;
}

#[async_trait]
impl<T: EnrolledFactor + ?Sized> EnrolledFactor for std::sync::Arc<T> {
    fn kind(&self) -> FactorKind {
        (**self).kind()
    }

    async fn is_enrolled(&self, subject: &str) -> PortResult<bool> {
        (**self).is_enrolled(subject).await
    }
}
