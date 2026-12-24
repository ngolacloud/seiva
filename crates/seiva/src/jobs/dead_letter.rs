//! Reading and replaying the dead letter: the half of ADR 0034's promise that
//! makes a dead job *evidence* rather than a row nobody can see.
//!
//! [`JobStatus::Dead`](crate::jobs::JobStatus::Dead) already says a dead job is "kept
//! for inspection and replay rather than deleted", and the status section of the
//! ADR recorded the gap in as many words: "Nothing lists, inspects or replays a
//! dead job, so the dead-letter state is evidence a human cannot yet read."
//!
//! # The listing carries no payload
//!
//! A [`DeadJob`] is the **envelope and the error**, with the payload's size and
//! not its bytes. That is not tidiness. A mail job's payload is the body of a
//! transactional email, which is to say a one-time code; a provisioning job's is
//! whatever the product put there. An admin screen that listed payloads would
//! print all of it, to everyone who can open the screen, and into whatever logs
//! sit behind it. `NewJob`'s own `Debug` makes the same cut for the same reason.
//!
//! One job's bytes are still reachable, through
//! [`dead_payload`](DeadLetterQueue::dead_payload): a separate call, for one id,
//! which a product can authorise and audit on its own terms. The difference
//! between "show me the queue" and "show me this payload" is the difference the
//! port exists to make visible.
//!
//! # The error text is kept verbatim
//!
//! [`last_error`](DeadJob::last_error) is **not** redacted. It is the whole
//! reason a dead job is worth keeping, and a redacted error teaches an operator
//! nothing. The cost is real and belongs to the handler: a handler that formats
//! its payload into the error it returns has put that payload where this will
//! show it. That is a thing for a handler to not do, not a thing for this to
//! paper over.
//!
//! # Scope is an argument, never an assumption
//!
//! Every method takes a [`Scope`]. A listing that ignored it would hand one
//! tenant's operator the whole table, and a `replay` that ignored it would let
//! them re-run another tenant's work. A job under another scope answers exactly
//! what a missing id answers, so a refusal is not an oracle for which ids exist.

use std::time::SystemTime;

use async_trait::async_trait;
use seiva_core::ports::{Id, Scope};

use crate::jobs::JobResult;

/// The most rows one [`list_dead`](DeadLetterQueue::list_dead) returns, whatever
/// is asked for.
///
/// An admin screen asking for a million rows gets two hundred, because the
/// alternative is a backend scanning a dead-letter table that has been growing
/// since the incident started.
pub const MAX_DEAD_PAGE: u32 = 200;

/// The page size a caller gets when it asks for none.
pub const DEFAULT_DEAD_PAGE: u32 = 50;

/// One dead job, as an operator reads it: the envelope, the attempt history and
/// the error — never the payload. See the module documentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeadJob {
    /// The job's identifier, which `dead_payload`, `replay` and `purge` take.
    pub id: Id,
    /// Which handler was meant to run it.
    pub kind: String,
    /// The tenant it ran under.
    pub scope: Scope,
    /// How many attempts were spent.
    pub attempts: u32,
    /// The budget those attempts came out of.
    pub max_attempts: u32,
    /// How many bytes the payload holds. The size is safe to show and is often
    /// the first thing that explains a failure; the bytes are not.
    pub payload_len: usize,
    /// When the last attempt gave up.
    pub failed_at: SystemTime,
    /// What the handler said, verbatim. **Not redacted** — see the module
    /// documentation.
    pub last_error: Option<String>,
}

/// Reading and replaying dead jobs.
///
/// A **separate** port from [`JobQueue`](crate::jobs::JobQueue) on purpose, and not
/// four more methods on it: a worker needs `claim`/`ack`/`retry`/`fail` and
/// nothing here, an admin surface needs these and none of those, and a backend
/// that implements only the first is still a complete queue. Adding them to
/// `JobQueue` would also break every existing implementation, which no operator
/// asked to pay for.
#[async_trait]
pub trait DeadLetterQueue: Send + Sync {
    /// The dead jobs under `scope`, newest failure first, at most
    /// `limit.min(MAX_DEAD_PAGE)` of them — and [`DEFAULT_DEAD_PAGE`] when
    /// `limit` is zero.
    ///
    /// # Errors
    ///
    /// [`JobError`](crate::jobs::JobError) from the backend.
    async fn list_dead(&self, scope: &Scope, limit: u32) -> JobResult<Vec<DeadJob>>;

    /// One dead job's payload bytes, or `None` when no dead job under `scope`
    /// has that id.
    ///
    /// Separate from the listing because showing a payload is a separate
    /// decision — see the module documentation.
    ///
    /// # Errors
    ///
    /// [`JobError`](crate::jobs::JobError) from the backend.
    async fn dead_payload(&self, scope: &Scope, id: Id) -> JobResult<Option<Vec<u8>>>;

    /// Put a dead job back on the queue, due now, with its attempt count reset.
    ///
    /// `true` when this call was the one that revived it. `false` when nothing
    /// changed — an unknown id, a job under another scope, or one that is not
    /// dead, which includes a job a concurrent replay already revived. A caller
    /// may therefore replay twice without producing two runs.
    ///
    /// The id does not change, so an idempotency key that pointed at this job
    /// still does: a replay is the same job running again, not a new one.
    ///
    /// # Errors
    ///
    /// [`JobError`](crate::jobs::JobError) from the backend.
    async fn replay(&self, scope: &Scope, id: Id) -> JobResult<bool>;

    /// Delete a dead job for good.
    ///
    /// `true` when this call deleted it, `false` when there was nothing under
    /// `scope` with that id to delete. The last resort for poison work nobody
    /// will fix, and the only operation here that destroys evidence.
    ///
    /// # Errors
    ///
    /// [`JobError`](crate::jobs::JobError) from the backend.
    async fn purge(&self, scope: &Scope, id: Id) -> JobResult<bool>;
}

#[async_trait]
impl<T: DeadLetterQueue + ?Sized> DeadLetterQueue for std::sync::Arc<T> {
    async fn list_dead(&self, scope: &Scope, limit: u32) -> JobResult<Vec<DeadJob>> {
        (**self).list_dead(scope, limit).await
    }

    async fn dead_payload(&self, scope: &Scope, id: Id) -> JobResult<Option<Vec<u8>>> {
        (**self).dead_payload(scope, id).await
    }

    async fn replay(&self, scope: &Scope, id: Id) -> JobResult<bool> {
        (**self).replay(scope, id).await
    }

    async fn purge(&self, scope: &Scope, id: Id) -> JobResult<bool> {
        (**self).purge(scope, id).await
    }
}

/// The page size to read, given what a caller asked for.
///
/// Zero means "the default"; anything above the cap is the cap. Pure, so a
/// backend and a test agree on the arithmetic without either guessing.
#[must_use]
pub fn dead_page_size(limit: u32) -> u32 {
    if limit == 0 {
        DEFAULT_DEAD_PAGE
    } else {
        limit.min(MAX_DEAD_PAGE)
    }
}
