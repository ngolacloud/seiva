//! The operator's side of the second factor (ADR 0036).
//!
//! A second factor creates a new way to lose an account: the phone is gone, the
//! recovery codes are in the same drawer, and somebody has to be able to take the
//! factor off. That person is an attacker's shortest path — disarming the factor
//! is the whole attack, performed by the support desk on the attacker's behalf —
//! so this module exists to make the path **narrow and recorded** rather than to
//! make it convenient.
//!
//! # What it refuses to get wrong
//!
//! **Nothing is disarmed without a fresh step-up proof naming the actor.** Not
//! "an operator is logged in": a proof, minted for the `mfa.disarm` action, still
//! inside its window, and whose subject is the actor doing it. A proof minted for
//! the *victim* does not let somebody else disarm them — it only lets the victim
//! disarm themselves, which is the self-service case and is legitimate.
//!
//! **Every disarm produces a record, whether or not it changed anything.** A
//! disarm of a subject who was never enrolled is reported as exactly that. An
//! operator told "done" for an account that does not have the factor stops
//! looking for the account that does.
//!
//! **A reason is required.** An audit entry that says who and when but not why is
//! an entry nobody can act on six months later.
//!
//! **The status carries no secret.** It answers "is there a factor, since when,
//! how many recovery codes are left" and nothing else. The sealed blob is not in
//! it, by construction, and a test holds that.
//!
//! # What it is not
//!
//! It does not **authorise**. This module has no notion of roles and cannot
//! acquire one without becoming an authorisation framework; the step-up proof is
//! a freshness and intent check, not a permission. Whatever route exposes this
//! must still decide that the caller may operate on this subject, and in this
//! tenant — `Mfa` carries no scope. It also registers no console resource: an
//! `AdminResource` names routes and a facade, which this module deliberately has
//! none of.

use std::fmt;
use std::time::SystemTime;

use async_trait::async_trait;
use seiva_core::ports::PortResult;

/// The step-up action a disarm demands. Named once, so a caller minting the
/// challenge and this module checking the proof cannot drift apart over a typo.
pub const DISARM_ACTION: &str = "mfa.disarm";

/// The largest page [`EnrolmentDirectory`] will return.
pub const MAX_ENROLMENT_PAGE: usize = 200;

/// The page size a caller gets when it asks for none.
pub const DEFAULT_ENROLMENT_PAGE: usize = 50;

/// Clamps a requested page size.
///
/// `0` means "no preference" and gets [`DEFAULT_ENROLMENT_PAGE`], not everything:
/// a directory of every enrolled subject is a dump, and the caller asking for it
/// is authenticated and therefore does not look suspicious.
#[must_use]
pub fn enrolment_page_size(limit: usize) -> usize {
    if limit == 0 {
        DEFAULT_ENROLMENT_PAGE
    } else {
        limit.min(MAX_ENROLMENT_PAGE)
    }
}

/// Who has the factor armed.
///
/// A port of its own, not a verb on [`MfaSecretStore`](crate::mfa::MfaSecretStore),
/// for the same reason the dead-letter queue is separate from the job queue (ADR
/// 0034): a backend that stores secrets is not obliged to be able to enumerate
/// them, and a deployment that never shows an operator the list should not have
/// to implement a scan it does not want to expose.
#[async_trait]
pub trait EnrolmentDirectory: Send + Sync {
    /// The enrolled subjects, in a stable order, starting after `after`.
    ///
    /// `after` is the last subject of the previous page, so paging cannot show
    /// the same person twice when the directory changes underneath it — an index
    /// would. Implementations clamp `limit` with
    /// [`enrolment_page_size`].
    async fn enrolled(&self, after: Option<&str>, limit: usize) -> PortResult<Vec<String>>;
}

#[async_trait]
impl<T: EnrolmentDirectory + ?Sized> EnrolmentDirectory for std::sync::Arc<T> {
    async fn enrolled(&self, after: Option<&str>, limit: usize) -> PortResult<Vec<String>> {
        (**self).enrolled(after, limit).await
    }
}

/// What an operator may be told about one subject's factor.
///
/// Deliberately small. It carries no sealed secret, no replay counter and no
/// recovery-code hashes: an admin screen that can show them is an admin screen
/// that can leak them, and none of the three answers an operator's question.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FactorStatus {
    subject: String,
    armed_at: Option<SystemTime>,
    backup_codes_left: usize,
    backup_codes_issued: usize,
}

impl FactorStatus {
    /// Builds a status.
    #[must_use]
    pub fn new(
        subject: impl Into<String>,
        armed_at: Option<SystemTime>,
        backup_codes_left: usize,
        backup_codes_issued: usize,
    ) -> Self {
        Self {
            subject: subject.into(),
            armed_at,
            backup_codes_left,
            backup_codes_issued,
        }
    }

    /// The subject this is about.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// Whether a factor is armed at all.
    #[must_use]
    pub fn is_enrolled(&self) -> bool {
        self.armed_at.is_some()
    }

    /// When the factor was armed, if it is.
    #[must_use]
    pub fn armed_at(&self) -> Option<SystemTime> {
        self.armed_at
    }

    /// How many recovery codes are unspent.
    ///
    /// The number an operator needs before telling someone to use one, and the
    /// number that says "this account is one bad day from a support ticket".
    #[must_use]
    pub fn backup_codes_left(&self) -> usize {
        self.backup_codes_left
    }

    /// How many recovery codes were issued, spent ones included.
    #[must_use]
    pub fn backup_codes_issued(&self) -> usize {
        self.backup_codes_issued
    }
}

/// What a disarm did, for the audit log to keep.
///
/// Returned rather than written: this module has no audit sink and inventing one
/// would put a second, parallel audit trail beside ADR 0019's. The caller writes
/// it where its other privileged actions already go.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DisarmRecord {
    actor: String,
    subject: String,
    reason: String,
    at: SystemTime,
    was_enrolled: bool,
    codes_cleared: usize,
}

impl DisarmRecord {
    /// Who did it.
    #[must_use]
    pub fn actor(&self) -> &str {
        &self.actor
    }

    /// Whose factor it was.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// Why, in the operator's own words.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// When.
    #[must_use]
    pub fn at(&self) -> SystemTime {
        self.at
    }

    /// Whether there was a factor to take off.
    ///
    /// `false` is the interesting case: the operator believes they have fixed an
    /// account, and the account they fixed was never enrolled.
    #[must_use]
    pub fn was_enrolled(&self) -> bool {
        self.was_enrolled
    }

    /// How many unspent recovery codes went with it.
    ///
    /// A disarm that left usable recovery codes behind would leave a second door
    /// open on an account whose owner was told the factor is off.
    #[must_use]
    pub fn codes_cleared(&self) -> usize {
        self.codes_cleared
    }

    pub(crate) fn new(
        actor: impl Into<String>,
        subject: impl Into<String>,
        reason: impl Into<String>,
        at: SystemTime,
        was_enrolled: bool,
        codes_cleared: usize,
    ) -> Self {
        Self {
            actor: actor.into(),
            subject: subject.into(),
            reason: reason.into(),
            at,
            was_enrolled,
            codes_cleared,
        }
    }
}

impl fmt::Debug for DisarmRecord {
    /// Renders every field: this is the record, and a record that hides half of
    /// itself in a log line is not a record. Nothing here is a secret — the
    /// reason is the operator's own prose, and a deployment that puts secrets in
    /// free text has a different problem.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DisarmRecord")
            .field("actor", &self.actor)
            .field("subject", &self.subject)
            .field("reason", &self.reason)
            .field("at", &self.at)
            .field("was_enrolled", &self.was_enrolled)
            .field("codes_cleared", &self.codes_cleared)
            .finish()
    }
}
