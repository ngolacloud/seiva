//! Mandatory enrolment (ADR 0036).
//!
//! `MfaPolicy::mandatory` says an organisation requires a second factor. Until
//! now nothing read it, which is the worst state for a policy flag to be in: an
//! operator who sets it believes the organisation is protected, and the only
//! thing that changed is a boolean in a struct.
//!
//! # The trap this module exists to avoid
//!
//! **A mandatory policy that also blocks enrolment is a policy nobody can
//! satisfy.** The naive gate — "if the organisation mandates a factor and this
//! subject has none, refuse" — locks every existing user out of the one flow that
//! would let them comply, on the day the flag is turned on. So the gate is asked
//! *what* is being attempted, and the enrolment path stays open to a subject who
//! has no factor yet. Signing out stays open too: a user who cannot comply and
//! cannot leave is a user whose session is a trap.
//!
//! # What it does not do
//!
//! It does not **authorise**, it does not know which actions are sensitive — that
//! is the product's policy, as the Decision says — and it reads the store on
//! every call rather than caching, so an operator who disarms a factor takes
//! effect on the next request instead of whenever something expires.

/// The actions that stay reachable to a subject with no factor.
///
/// Exact matches, never prefixes: `mfa.enrol.begin.something` is not an
/// enrolment action, and a prefix rule would make the allowlist a wildcard that
/// grows by accident.
pub const ENROLMENT_ACTIONS: &[&str] = &[
    // Draw a secret and show the provisioning URI.
    "mfa.enrol.begin",
    // Arm the factor with one valid code.
    "mfa.enrol.confirm",
    // Leave. A user who can neither comply nor sign out is in a trap.
    "auth.sign_out",
];

/// Whether `action` stays reachable to a subject with no factor.
#[must_use]
pub fn is_enrolment_action(action: &str) -> bool {
    ENROLMENT_ACTIONS.contains(&action)
}

/// What the policy allows right now.
///
/// `#[must_use]`: a decision a caller drops is a gate that is not a gate, and
/// dropping it is the easiest mistake to make at a call site that already returns
/// a `Result`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
#[non_exhaustive]
pub enum Admission {
    /// Serve the request.
    Satisfied,
    /// The organisation mandates a second factor and this subject has none.
    /// Serve the enrolment path and nothing else.
    EnrolmentRequired,
}

impl Admission {
    /// Whether the request may proceed.
    #[must_use]
    pub fn is_satisfied(self) -> bool {
        matches!(self, Admission::Satisfied)
    }

    /// What a client is told.
    ///
    /// Its own string, and not `invalid_code`: a client that cannot tell "enrol
    /// first" from "wrong code" shows the user a login error for a situation a
    /// login can never fix.
    #[must_use]
    pub fn public_reason(self) -> Option<&'static str> {
        match self {
            Admission::Satisfied => None,
            // No `_` arm, deliberately. `#[non_exhaustive]` obliges *other*
            // crates to write one; inside this module the match stays exhaustive,
            // so adding a variant here is a compile error until somebody decides
            // what it means — which is a stronger guarantee than a default arm
            // that would silently pick one.
            Admission::EnrolmentRequired => Some("mfa_enrolment_required"),
        }
    }
}
