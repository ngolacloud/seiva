//! The guess budget: ADR 0015's limiter, wired in front of every entry point
//! that accepts a code (ADR 0036).
//!
//! Six digits is a one-in-a-million guess. That number only means anything if
//! the attacker gets a handful of guesses rather than a million, and nothing in
//! TOTP itself supplies that limit — the verifier is cheap HMAC, so an
//! unthrottled endpoint is a brute-force oracle that happens to be slow only
//! because of the network. This module is the missing limit.
//!
//! # What it refuses to get wrong
//!
//! **One purpose cannot lock out another.** The budget is keyed on
//! [`Purpose`], so draining the login budget leaves the recovery budget intact.
//! Sharing one counter is how an attacker who cannot get in locks the owner out
//! of the only door that was left: pound the TOTP endpoint until the shared
//! counter is spent, and the legitimate recovery code is refused too.
//!
//! **The check runs before the secret lookup.** An enrolled and an unenrolled
//! subject therefore get the same refusal after the same amount of work. Checking
//! afterwards would make the throttle an enumeration oracle: only enrolled
//! subjects would ever reach it.
//!
//! **A store that is down refuses the attempt.** [`RateLimitStore`]'s own
//! documentation says a briefly unavailable store fails *open* by default and
//! that "a deployment fronting auth/OTP, for which an unthrottled window is
//! worse than shedding load, can choose to fail **closed**". This is that
//! deployment. A verification that could not be throttled does not happen.
//!
//! # What it counts
//!
//! **Attempts, not failures.** The port offers `check`, which increments; there
//! is no peek and no refund, so a success costs a unit of budget exactly as a
//! wrong code does. The default budgets are therefore sized for a human who
//! signs in repeatedly and mistypes, not trimmed to the smallest number that
//! stops an attacker: see [`ThrottlePolicy::default`].
//!
//! # What it does not do
//!
//! It does not know about tenants. [`Mfa`](crate::mfa::Mfa) carries no scope, so the
//! namespace comes from the composition root — see [`Throttle::new`].

use std::sync::Arc;
use std::time::Duration;

use seiva_core::ports::{RateLimitDecision, RateLimitStore};

use crate::mfa::{MfaError, MfaResult};

/// Which code-accepting entry point an attempt is spending budget on.
///
/// Each purpose carries its own counter, so one cannot exhaust another.
///
/// `#[non_exhaustive]`: match with a `_` arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Purpose {
    /// [`confirm_enrolment`](crate::mfa::Mfa::confirm_enrolment).
    Enrolment,
    /// [`verify`](crate::mfa::Mfa::verify).
    Verify,
    /// [`verify_step_up`](crate::mfa::Mfa::verify_step_up). Separate from
    /// [`Verify`](Purpose::Verify): a product that demands a fresh code for every
    /// sensitive action would otherwise spend the sign-in budget on routine work.
    StepUp,
    /// [`redeem_backup_code`](crate::mfa::Mfa::redeem_backup_code).
    BackupCode,
}

impl Purpose {
    /// The key segment. Stable: it is part of the store key, so changing it
    /// resets every live counter.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Purpose::Enrolment => "enrolment",
            Purpose::Verify => "verify",
            Purpose::StepUp => "step-up",
            Purpose::BackupCode => "backup-code",
        }
    }
}

/// How many attempts a subject gets, and over how long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuessBudget {
    attempts: u32,
    window: Duration,
}

impl GuessBudget {
    /// A budget of `attempts` per `window`.
    ///
    /// # Panics
    ///
    /// If `attempts` is zero — that is not a tight budget, it is an outage, and
    /// a silently closed door is worse than a loud one.
    #[must_use]
    pub fn new(attempts: u32, window: Duration) -> Self {
        assert!(attempts > 0, "a guess budget of zero refuses everyone");
        Self { attempts, window }
    }

    /// How many attempts the window allows.
    #[must_use]
    pub fn attempts(self) -> u32 {
        self.attempts
    }

    /// How long the window is.
    #[must_use]
    pub fn window(self) -> Duration {
        self.window
    }
}

/// The budget for each purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThrottlePolicy {
    enrolment: GuessBudget,
    verify: GuessBudget,
    step_up: GuessBudget,
    backup_code: GuessBudget,
}

impl Default for ThrottlePolicy {
    /// Sized for a human first.
    ///
    /// Ten TOTP attempts per five minutes is roughly 2 880 a day, so exhausting
    /// a six-digit space needs about a year of uninterrupted pounding, while a
    /// person who mistypes three codes in a row never notices the ceiling.
    ///
    /// Recovery codes get five an hour. They are longer, drawn from an alphabet
    /// with the ambiguous letters removed, and normally pasted rather than typed,
    /// so a tighter budget costs the owner nothing — and the codes are the last
    /// door, which is the one worth guarding hardest.
    fn default() -> Self {
        Self {
            enrolment: GuessBudget::new(10, Duration::from_secs(300)),
            verify: GuessBudget::new(10, Duration::from_secs(300)),
            step_up: GuessBudget::new(10, Duration::from_secs(300)),
            backup_code: GuessBudget::new(5, Duration::from_secs(3600)),
        }
    }
}

impl ThrottlePolicy {
    /// The budget in force for `purpose`.
    #[must_use]
    pub fn budget(&self, purpose: Purpose) -> GuessBudget {
        match purpose {
            Purpose::Enrolment => self.enrolment,
            Purpose::Verify => self.verify,
            Purpose::StepUp => self.step_up,
            Purpose::BackupCode => self.backup_code,
        }
    }

    /// Replaces one purpose's budget.
    #[must_use]
    pub fn with_budget(mut self, purpose: Purpose, budget: GuessBudget) -> Self {
        match purpose {
            Purpose::Enrolment => self.enrolment = budget,
            Purpose::Verify => self.verify = budget,
            Purpose::StepUp => self.step_up = budget,
            Purpose::BackupCode => self.backup_code = budget,
        }
        self
    }
}

/// The store key an attempt is counted under.
///
/// `mfa:{namespace}:{purpose}:{subject}`, with the subject last so that a
/// subject containing a colon cannot be made to collide with another key.
///
/// ```
/// use seiva::mfa::throttle::{throttle_key, Purpose};
/// assert_eq!(
///     throttle_key("acme", Purpose::Verify, "ana@example.com"),
///     "mfa:acme:verify:ana@example.com"
/// );
/// ```
#[must_use]
pub fn throttle_key(namespace: &str, purpose: Purpose, subject: &str) -> String {
    format!("mfa:{namespace}:{}:{subject}", purpose.as_str())
}

/// ADR 0015's limiter, in front of the second factor.
///
/// Holds the store behind an `Arc<dyn …>` rather than a type parameter, so
/// attaching one does not change [`Mfa`](crate::mfa::Mfa)'s shape.
#[derive(Clone)]
pub struct Throttle {
    store: Arc<dyn RateLimitStore>,
    namespace: String,
    policy: ThrottlePolicy,
}

impl Throttle {
    /// A throttle counting under `namespace`.
    ///
    /// The namespace is the **tenant boundary**, and it has to come from here
    /// because [`Mfa`](crate::mfa::Mfa) carries no scope: pass the tenant id. A
    /// composition root that passes the same namespace for every tenant gives
    /// them one shared counter, which means one tenant's attacker can lock out
    /// another tenant's user. For a product with no tenants, say so with
    /// [`single_tenant`](Self::single_tenant).
    #[must_use]
    pub fn new(store: Arc<dyn RateLimitStore>, namespace: impl Into<String>) -> Self {
        Self {
            store,
            namespace: namespace.into(),
            policy: ThrottlePolicy::default(),
        }
    }

    /// A throttle for a product that has no tenants, counting under `global`.
    #[must_use]
    pub fn single_tenant(store: Arc<dyn RateLimitStore>) -> Self {
        Self::new(store, "global")
    }

    /// Replaces the default budgets.
    #[must_use]
    pub fn with_policy(mut self, policy: ThrottlePolicy) -> Self {
        self.policy = policy;
        self
    }

    /// The budgets in force.
    #[must_use]
    pub fn policy(&self) -> ThrottlePolicy {
        self.policy
    }

    /// The namespace attempts are counted under.
    #[must_use]
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// Spends one unit of `subject`'s budget for `purpose`.
    ///
    /// # Errors
    ///
    /// [`MfaError::Throttled`] when the budget is spent, or
    /// [`MfaError::Store`] when the limiter itself could not be reached — which
    /// refuses the attempt, because an unthrottled verification is worse than a
    /// refused one.
    pub async fn spend(&self, purpose: Purpose, subject: &str) -> MfaResult<()> {
        let budget = self.policy.budget(purpose);
        let key = throttle_key(&self.namespace, purpose, subject);
        match self
            .store
            .check(&key, budget.attempts(), budget.window())
            .await
            .map_err(MfaError::Store)?
        {
            RateLimitDecision::Permitted => Ok(()),
            RateLimitDecision::Limited { retry_after } => Err(MfaError::Throttled { retry_after }),
            // A decision kind this build does not know is not a permission.
            _ => Err(MfaError::Throttled {
                retry_after: budget.window(),
            }),
        }
    }
}

// `Arc<dyn RateLimitStore>` is not `RefUnwindSafe`, and auto traits propagate
// through fields: attaching a limiter would otherwise have taken `UnwindSafe` and
// `RefUnwindSafe` away from every `Mfa`, which `cargo semver-checks` reports as a
// breaking change — and which is a cost the caller never agreed to pay for wiring
// up a throttle.
//
// Asserted rather than surrendered, and the assertion is narrow. The only thing
// reachable through a `Throttle` is `check`, which takes `&self` and returns a
// fresh decision; there is no state a caller can read back. A panic that
// interrupts a limiter leaves at worst a counter one off, so a subject gets one
// attempt more or one fewer — not a broken invariant observable as corrupt data.
// A poisoned lock inside an in-memory double surfaces as a panic of its own, not
// as a silent wrong answer. Nothing here says the *stores* or the *sealer* are
// unwind-safe: those are `Mfa`'s own type parameters and keep their own bounds.
impl std::panic::UnwindSafe for Throttle {}
impl std::panic::RefUnwindSafe for Throttle {}

impl std::fmt::Debug for Throttle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Throttle")
            .field("namespace", &self.namespace)
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}
