//! Where this factor meets ADR 0036's step-up and mandatory policy.
//!
//! ADR 0036 carries the vocabulary — [`FactorKind`], [`VerifiedElsewhere`],
//! [`EnrolledFactor`] — because the dependency can only run this way round: this
//! crate asks Rust 1.89 and is MPL-2.0-adjacent, so `seiva-auth-mfa` cannot
//! depend on it. This module is the other end.
//!
//! # The one text form
//!
//! A passkey is keyed by [`Uuid`]; a step-up challenge is keyed by `&str`, and
//! `satisfied_by` compares those strings exactly. So the two only line up if the
//! product writes the subject the same way on both sides. [`step_up_subject`] is
//! that one way, and [`Passkeys::is_enrolled`] **refuses any other** rather than
//! answering about it: `Uuid::parse_str` accepts the simple, braced and URN forms
//! too, and a directory that cheerfully found `A1B2…` under a challenge minted
//! for `a1b2…` would be agreeing with a step-up that is about to refuse.
//!
//! [`Passkeys::is_enrolled`]: EnrolledFactor::is_enrolled

use async_trait::async_trait;
use seiva_auth_mfa::{EnrolledFactor, FactorKind, VerifiedElsewhere};
use seiva_core::ports::PortResult;
use uuid::Uuid;

use crate::{Authenticated, ChallengeStore, CredentialStore, Passkeys};

/// The subject, as both this crate and ADR 0036 must spell it.
///
/// Lower-case and hyphenated, which is what [`Uuid`]'s own `Display` produces.
/// Mint step-up challenges with this and nothing else; see the module note.
#[must_use]
pub fn step_up_subject(subject: Uuid) -> String {
    subject.to_string()
}

/// A finished assertion, as ADR 0036's step-up will read it.
///
/// `user_verified` is carried across rather than asserted: this crate requires
/// user verification on both ceremonies, so a `false` cannot arrive today, and
/// `StepUpChallenge::satisfied_by` refuses it rather than trusting that the
/// requirement still holds the day it is relaxed.
#[must_use]
pub fn verified(authenticated: &Authenticated) -> VerifiedElsewhere {
    VerifiedElsewhere::passkey(
        step_up_subject(authenticated.subject),
        authenticated.user_verified,
    )
}

#[async_trait]
impl<C, K> EnrolledFactor for Passkeys<C, K>
where
    C: CredentialStore + Send + Sync,
    K: ChallengeStore + Send + Sync,
{
    fn kind(&self) -> FactorKind {
        FactorKind::Passkey
    }

    /// Whether `subject` has a passkey, for `Mfa::admit_across`.
    ///
    /// # Errors
    ///
    /// When `subject` is not a UUID in the form [`step_up_subject`] writes, or
    /// when the credential store fails. **Neither is reported as "not
    /// enrolled"**: under a mandatory policy that answer sends a protected user
    /// off to enrol a weaker factor, so a malformed subject and an unreachable
    /// store both fail closed instead.
    async fn is_enrolled(&self, subject: &str) -> PortResult<bool> {
        let parsed = Uuid::parse_str(subject)
            .map_err(|why| format!("subject {subject:?} is not a UUID: {why}"))?;
        if step_up_subject(parsed) != subject {
            return Err(format!(
                "subject {subject:?} is a UUID in another form; ADR 0036 \
                 challenges are minted with `step_up_subject`, which writes \
                 {:?}, and `satisfied_by` compares the two as text",
                step_up_subject(parsed)
            )
            .into());
        }
        Ok(!self.list(parsed).await?.is_empty())
    }
}
