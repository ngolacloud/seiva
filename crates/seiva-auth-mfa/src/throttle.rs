//! The verification throttle (ADR 0036 × ADR 0015).
//!
//! Six digits is one chance in a million, which sounds safe until an attacker is
//! allowed a million tries. The throttle is what turns the arithmetic into a
//! guarantee, so this crate treats an unthrottled deployment as a composition
//! error rather than as a default: the factor is assembled through
//! [`Mfa::throttled`](crate::Mfa::throttled) or through
//! [`Mfa::unthrottled`](crate::Mfa::unthrottled), and a reviewer reads which one
//! was chosen on the line that builds it.
//!
//! The budget is spent through ADR 0015's [`RateLimitStore`], so a cluster
//! enforces one budget instead of one budget per replica — the whole point of
//! that port, and the difference between five tries and five tries times the
//! number of pods.

use std::time::Duration;

use seiva_ports::{RateLimitDecision, RateLimitStore};

/// Attempts per window, per subject.
///
/// Two budgets, because the two secrets are not alike: a TOTP code lives for
/// thirty seconds and a recovery code lives until it is spent, so guessing the
/// latter is worth far more patience and gets a far longer window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThrottlePolicy {
    attempts: u32,
    window: Duration,
    recovery_attempts: u32,
    recovery_window: Duration,
    on_store_error: OnStoreError,
}

/// What to do when the limiter itself is unreachable.
///
/// [`RateLimitStore`]'s own documentation says abuse-dampening fails **open** by
/// default, and that "a deployment fronting auth/OTP, for which an unthrottled
/// window is worse than shedding load, can choose to fail **closed**". This is
/// that call site, so the default here is the opposite of the port's: closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnStoreError {
    /// Refuse the attempt. A verification nobody can perform is an outage; an
    /// unbounded guessing window is a breach.
    FailClosed,
    /// Let the attempt through. Explicit on purpose: a deployment that prefers
    /// availability has to say so in code, where it can be reviewed.
    FailOpen,
}

impl ThrottlePolicy {
    /// Five TOTP attempts per five minutes, five recovery attempts per hour,
    /// failing closed.
    ///
    /// Five is chosen against the human and not against the attacker: a person
    /// mistyping six digits, or whose phone drifted, needs two or three tries,
    /// and a budget that a legitimate user routinely exhausts is a budget an
    /// operator will be asked to remove.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            attempts: 5,
            window: Duration::from_secs(300),
            recovery_attempts: 5,
            recovery_window: Duration::from_secs(3600),
            on_store_error: OnStoreError::FailClosed,
        }
    }

    /// Sets the TOTP budget.
    #[must_use]
    pub const fn attempts(mut self, attempts: u32, window: Duration) -> Self {
        self.attempts = attempts;
        self.window = window;
        self
    }

    /// Sets the recovery-code budget.
    #[must_use]
    pub const fn recovery_attempts(mut self, attempts: u32, window: Duration) -> Self {
        self.recovery_attempts = attempts;
        self.recovery_window = window;
        self
    }

    /// Chooses what an unreachable limiter means.
    #[must_use]
    pub const fn on_store_error(mut self, behaviour: OnStoreError) -> Self {
        self.on_store_error = behaviour;
        self
    }

    /// The TOTP budget: attempts per window.
    #[must_use]
    pub const fn totp_budget(self) -> (u32, Duration) {
        (self.attempts, self.window)
    }

    /// The recovery-code budget: attempts per window.
    #[must_use]
    pub const fn recovery_budget(self) -> (u32, Duration) {
        (self.recovery_attempts, self.recovery_window)
    }

    /// What an unreachable limiter means here.
    #[must_use]
    pub const fn store_error_behaviour(self) -> OnStoreError {
        self.on_store_error
    }
}

impl Default for ThrottlePolicy {
    fn default() -> Self {
        Self::new()
    }
}

/// Which budget an attempt is spending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bucket {
    /// A TOTP code, whether presented for a login or for a step-up.
    Totp,
    /// A recovery code.
    Recovery,
}

impl Bucket {
    /// The segment that keeps the two budgets apart in the shared store.
    #[must_use]
    pub const fn segment(self) -> &'static str {
        match self {
            Bucket::Totp => "totp",
            Bucket::Recovery => "recovery",
        }
    }
}

/// The key one subject's budget is spent under.
///
/// Versioned (`mfa:v1:`) because the key space is shared with every other ADR
/// 0015 caller in the deployment and a later change of shape must not inherit
/// half-spent windows. The bucket segment is fixed and the subject is last, so no
/// subject can be spelled to land in another subject's window — the only
/// variable part is the tail.
#[must_use]
pub fn throttle_key(bucket: Bucket, subject: &str) -> String {
    format!("mfa:v1:{}:{subject}", bucket.segment())
}

/// The absence of a limiter, as the type system spells it.
///
/// It is the default fifth parameter of [`Mfa`](crate::Mfa), so an existing
/// `Mfa<S, B, K, C>` still names the same type. It cannot be constructed from
/// outside this crate — there is no public constructor — because a limiter that
/// permits everything while *looking* like a limiter is worse than none: an
/// unthrottled factor is assembled through
/// [`Mfa::unthrottled`](crate::Mfa::unthrottled), where the word is on the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoLimiter(pub(crate) ());

#[async_trait::async_trait]
impl RateLimitStore for NoLimiter {
    async fn check(
        &self,
        _key: &str,
        _limit: u32,
        _window: Duration,
    ) -> seiva_ports::PortResult<RateLimitDecision> {
        // Never reached: a factor parameterised by `NoLimiter` holds `None`, and
        // the budget is only spent through `Some`. The impl exists so that
        // `verify` is available on the unthrottled factor at all.
        Ok(RateLimitDecision::Permitted)
    }
}

/// A limiter and the budget it enforces, as the factor holds them.
///
/// Generic rather than `Arc<dyn …>`: every other collaborator of
/// [`Mfa`](crate::Mfa) is a type parameter, the call is not a virtual one, and a
/// factor built from concrete parts keeps the auto traits those parts have. A
/// composition root that wants a trait object passes one — `Arc<T>` is itself a
/// [`RateLimitStore`] when `T` is.
#[derive(Debug, Clone)]
pub struct Throttle<R> {
    store: R,
    policy: ThrottlePolicy,
}

impl<R> Throttle<R> {
    /// Binds a limiter to a budget.
    #[must_use]
    pub const fn new(store: R, policy: ThrottlePolicy) -> Self {
        Self { store, policy }
    }

    /// The budget in force.
    #[must_use]
    pub const fn policy(&self) -> ThrottlePolicy {
        self.policy
    }

    /// The limiter itself, for a composition root that reports its own wiring.
    #[must_use]
    pub const fn store(&self) -> &R {
        &self.store
    }

    /// Spends one attempt from `bucket`'s budget for `subject`.
    ///
    /// Returns the limiter's decision, or the store's error for the caller to
    /// resolve against [`OnStoreError`].
    ///
    /// # Errors
    ///
    /// Whatever the [`RateLimitStore`] reports.
    pub async fn spend(
        &self,
        bucket: Bucket,
        subject: &str,
    ) -> seiva_ports::PortResult<RateLimitDecision>
    where
        R: RateLimitStore,
    {
        let (limit, window) = match bucket {
            Bucket::Totp => self.policy.totp_budget(),
            Bucket::Recovery => self.policy.recovery_budget(),
        };
        self.store
            .check(&throttle_key(bucket, subject), limit, window)
            .await
    }
}
