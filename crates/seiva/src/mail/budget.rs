//! The per-tenant send budget: ADR 0015's limiter in front of the outbox
//! (ADR 0041).
//!
//! A relay's reputation is a shared, slow-to-rebuild asset. One looping caller —
//! a retry storm in a product's own code, a compromised tenant, a `for` loop over
//! a customer list that was supposed to be a test — can burn it in an afternoon,
//! and every other tenant on the same relay pays for it. ADR 0041 said the budget
//! was "the slice that installs the cap"; this is it.
//!
//! # What it refuses to get wrong
//!
//! **The tenant comes from the message, never from the caller.** The key is built
//! from [`Mail::scope`], which was validated when the message was built, so a
//! caller cannot spend another tenant's budget or dodge its own by naming a
//! different one.
//!
//! **A retry does not re-spend.** The unit is charged at **admission** — when the
//! message enters the queue — and not at delivery. Charging at delivery would
//! make a transient relay failure eat the tenant's budget, so a relay having a
//! bad ten minutes would lock a tenant out of its own mail for the rest of the
//! window. Admission also stops a looping caller before it fills the queue, which
//! is the other half of what the loop costs.
//!
//! # Fail **open**, and why that is the opposite of the MFA throttle
//!
//! When the limiter cannot be reached this sends the message anyway, by default.
//! [`seiva_core::ports::RateLimitStore`]'s own documentation says a
//! briefly unavailable store fails open *because rate limiting is
//! abuse-dampening, not a durable business guarantee* — and a password-reset mail
//! that is not sent because Redis blinked locks a real person out of a real
//! account.
//!
//! `seiva::mfa` takes the other branch unconditionally, and that is not an
//! inconsistency: there, an unthrottled window makes a six-digit code
//! brute-forceable, which is worse than shedding load. Same port, two call sites,
//! two opposite answers, each argued from what the unthrottled window costs. A
//! deployment that would rather hold mail than risk the relay can say so with
//! [`SendCap::on_store_error`].
//!
//! # What it does not do
//!
//! **It counts messages, not recipients.** The port increments by one per call
//! and offers no way to charge more, so a message to fifty people costs the same
//! as a message to one. [`MAX_RECIPIENTS`](crate::mail::MAX_RECIPIENTS) bounds the
//! amplification at fifty times the message budget; a separate per-recipient
//! budget is a later slice, and ADR 0041's status says so.
//!
//! It also only guards [`Outbox`]. A composition root that reaches past it for a
//! [`Mailer`](crate::mail::Mailer) sends uncapped, which is why `Outbox` is the thing a
//! product should hold.

use std::sync::Arc;
use std::time::Duration;

use crate::jobs::{Enqueued, JobError, JobQueue};
use seiva_core::ports::{RateLimitDecision, RateLimitStore, Scope};

use crate::mail::{enqueue_mail, Mail};

/// How many messages a tenant may enqueue, and over how long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendBudget {
    messages: u32,
    window: Duration,
}

impl SendBudget {
    /// A budget of `messages` per `window`.
    ///
    /// # Panics
    ///
    /// If `messages` is zero — a budget nobody can spend is an outage, and a
    /// silent one is worse than a loud one.
    #[must_use]
    pub fn new(messages: u32, window: Duration) -> Self {
        assert!(messages > 0, "a send budget of zero sends nothing");
        Self { messages, window }
    }

    /// How many messages the window allows.
    #[must_use]
    pub fn messages(self) -> u32 {
        self.messages
    }

    /// How long the window is.
    #[must_use]
    pub fn window(self) -> Duration {
        self.window
    }
}

impl Default for SendBudget {
    /// Six hundred messages an hour.
    ///
    /// Sized for transactional mail: a product sending a receipt, a reset link or
    /// an invitation per signed-in action does not reach it, and a loop does
    /// within seconds. It is not a campaign allowance — ADR 0041 is about
    /// transactional mail, and `MAX_RECIPIENTS` already refuses the campaign
    /// shape.
    fn default() -> Self {
        Self::new(600, Duration::from_secs(3600))
    }
}

/// What to do when the shared limiter cannot be reached.
///
/// Mirrors the decision `seiva::http` records as `StoreErrorPolicy`; kept local
/// because `seiva::mail` must not turn on the HTTP feature. When a fourth call
/// site needs it, the type belongs in `seiva-core` next to the port itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum BudgetOnError {
    /// Enqueue the message anyway. The port's documented contract for
    /// abuse-dampening, and the default: a reset mail that is not sent because
    /// the limiter blinked locks a real person out. The trade-off is that while
    /// the store is down every replica has lost its ceiling at once.
    #[default]
    Send,
    /// Refuse while the limiter is unavailable, for a deployment that would
    /// rather hold mail than risk the relay's reputation.
    Refuse,
}

/// The store key a tenant's messages are counted under.
///
/// `mail:send:{tenant}`, or `mail:send:global` for [`Scope::Global`]. A tenant id
/// cannot be empty — [`Scope::tenant`] refuses that — so the global key cannot be
/// impersonated by a tenant named `""`.
///
/// ```
/// use seiva::mail::budget::budget_key;
/// use seiva_core::ports::Scope;
///
/// let acme = Scope::tenant("acme").expect("a valid tenant");
/// assert_eq!(budget_key(&acme), "mail:send:acme");
/// assert_eq!(budget_key(&Scope::Global), "mail:send:global");
/// ```
#[must_use]
pub fn budget_key(scope: &Scope) -> String {
    match scope.tenant_id() {
        Some(tenant) => format!("mail:send:{}", tenant.as_str()),
        None => "mail:send:global".to_owned(),
    }
}

/// ADR 0015's limiter, in front of the outbox.
#[derive(Clone)]
pub struct SendCap {
    store: Arc<dyn RateLimitStore>,
    budget: SendBudget,
    on_store_error: BudgetOnError,
}

impl SendCap {
    /// A cap over `store`, with the default budget and fail-open behaviour.
    #[must_use]
    pub fn new(store: Arc<dyn RateLimitStore>) -> Self {
        Self {
            store,
            budget: SendBudget::default(),
            on_store_error: BudgetOnError::default(),
        }
    }

    /// Replaces the budget.
    #[must_use]
    pub fn with_budget(mut self, budget: SendBudget) -> Self {
        self.budget = budget;
        self
    }

    /// What to do when the limiter cannot be reached (default
    /// [`BudgetOnError::Send`]).
    #[must_use]
    pub fn on_store_error(mut self, policy: BudgetOnError) -> Self {
        self.on_store_error = policy;
        self
    }

    /// The budget in force.
    #[must_use]
    pub fn budget(&self) -> SendBudget {
        self.budget
    }

    /// Spends one unit of the budget `scope` is counted against.
    ///
    /// # Errors
    ///
    /// [`SendError::OverBudget`] when the window is spent, or when it could not
    /// be consulted and the policy is [`BudgetOnError::Refuse`].
    pub async fn spend(&self, scope: &Scope) -> Result<(), SendError> {
        let key = budget_key(scope);
        let decision = self
            .store
            .check(&key, self.budget.messages(), self.budget.window())
            .await;
        match decision {
            Ok(RateLimitDecision::Permitted) => Ok(()),
            Ok(RateLimitDecision::Limited { retry_after }) => {
                Err(SendError::OverBudget { retry_after })
            }
            // A decision kind this build does not know is not a permission: an
            // unrecognised answer is treated as the limiter being unreachable.
            Ok(_) | Err(_) => match self.on_store_error {
                BudgetOnError::Send => Ok(()),
                _ => Err(SendError::OverBudget {
                    retry_after: self.budget.window(),
                }),
            },
        }
    }
}

// `Arc<dyn RateLimitStore>` is neither `UnwindSafe` nor `RefUnwindSafe`, and auto
// traits propagate through fields: without these, attaching a cap would take both
// away from every `Outbox`, which the semver gate reports as a
// breaking change. Asserted narrowly — the only thing reachable through a
// `SendCap` is `spend`, which takes `&self` and returns a fresh decision, and a
// panic that interrupts the limiter leaves at worst a counter one off.
impl std::panic::UnwindSafe for SendCap {}
impl std::panic::RefUnwindSafe for SendCap {}

impl std::fmt::Debug for SendCap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendCap")
            .field("budget", &self.budget)
            .field("on_store_error", &self.on_store_error)
            .finish_non_exhaustive()
    }
}

/// Why a message was not accepted for sending.
#[derive(Debug)]
#[non_exhaustive]
pub enum SendError {
    /// The tenant's send budget for this window is spent.
    OverBudget {
        /// How long until the window rolls over.
        retry_after: Duration,
    },
    /// The queue refused the job.
    Queue(JobError),
}

impl SendError {
    /// What a client is told. The budget is answered plainly: it says nothing
    /// about any other tenant, and a caller that cannot tell "slow down" from
    /// "something broke" retries immediately and makes it worse.
    #[must_use]
    pub fn public_reason(&self) -> &'static str {
        match self {
            SendError::OverBudget { .. } => "send_budget_exhausted",
            SendError::Queue(_) => "temporarily_unavailable",
        }
    }
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SendError::OverBudget { retry_after } => write!(
                f,
                "the tenant's send budget is spent; retry in {} s",
                retry_after.as_secs()
            ),
            SendError::Queue(error) => write!(f, "the queue refused the message: {error}"),
        }
    }
}

impl std::error::Error for SendError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SendError::Queue(error) => Some(error),
            _ => None,
        }
    }
}

impl From<JobError> for SendError {
    fn from(error: JobError) -> Self {
        SendError::Queue(error)
    }
}

/// The thing a product holds to send mail: a queue, and optionally the cap in
/// front of it.
///
/// Prefer this to calling [`enqueue_mail`] directly. The free function is the
/// capless path and stays for a product that enforces its own ceiling; an
/// `Outbox` is where the budget — and, later, the template registry and the
/// egress guard — attach.
pub struct Outbox<Q> {
    queue: Q,
    cap: Option<SendCap>,
}

impl<Q> Outbox<Q>
where
    Q: JobQueue,
{
    /// An outbox over `queue`, with **no** cap. A deployment composed like this
    /// has no ceiling on outbound mail.
    pub fn new(queue: Q) -> Self {
        Self { queue, cap: None }
    }

    /// Puts ADR 0015's limiter in front of the queue.
    #[must_use]
    pub fn with_cap(mut self, cap: SendCap) -> Self {
        self.cap = Some(cap);
        self
    }

    /// The cap in force, if any. `None` means outbound mail is uncapped.
    #[must_use]
    pub fn cap(&self) -> Option<&SendCap> {
        self.cap.as_ref()
    }

    /// The queue, for a product that also drains it.
    pub fn queue(&self) -> &Q {
        &self.queue
    }

    /// Spends one unit of the message's own tenant budget and enqueues it.
    ///
    /// The budget is charged **before** the job is written, so a refused message
    /// never reaches the queue; and only here, so the worker's retries are free.
    ///
    /// # Errors
    ///
    /// [`SendError::OverBudget`] or [`SendError::Queue`].
    pub async fn send(
        &self,
        message: &Mail,
        idempotency_key: Option<&str>,
    ) -> Result<Enqueued, SendError> {
        if let Some(cap) = &self.cap {
            cap.spend(message.scope()).await?;
        }
        Ok(enqueue_mail(&self.queue, message, idempotency_key).await?)
    }
}
