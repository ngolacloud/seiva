//! The asynchronous send: a message becomes a job, and a worker delivers it.
//!
//! This module *is* the ADR 0041 decision that "sending is not request work". An
//! SMTP handshake can take seconds and can fail transiently; doing it inside the
//! request ties a login or a signup to a relay's health. [`enqueue_mail`] persists
//! the message and returns, and [`MailJobHandler`] — a plain
//! [`seiva::jobs::JobHandler`] — delivers it from the worker pass the
//! product already runs.
//!
//! # The payload is not trusted
//!
//! A message crosses a process boundary: enqueued here, claimed in a worker
//! elsewhere, after sitting in a database a migration or an operator could reach.
//! So [`MailWire`] is plain data, and `TryFrom<MailWire> for Mail` re-runs the
//! **whole** validation — every address, every header, the subject. A payload
//! edited by hand to carry `Bcc: attacker@example.test` is refused at the worker,
//! not delivered because it came off our own queue.

use crate::jobs::{Enqueued, HandlerError, JobError, JobHandler, JobQueue, LeasedJob, NewJob};
use async_trait::async_trait;
use seiva_core::ports::Scope;
use serde::{Deserialize, Serialize};

use crate::mail::precheck::{check_recipients, MxPreCheck};
use crate::mail::{Address, Attachment, Mail, MailError, Mailer};

/// The job kind a mail send is dispatched by.
///
/// A worker claims only the kinds its registry holds, so a product that
/// registers [`MailJobHandler`] under this name claims mail and nothing else.
pub const MAIL_JOB_KIND: &str = "seiva.mail.send";

/// The wire shape of a message: plain data, trusted by nothing.
///
/// Public because a backend may want to read a parked payload without this
/// crate's validation in the way — to count dead-lettered mail per tenant, say.
/// Turning one back into a [`Mail`] goes through `TryFrom`, which validates.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MailWire {
    /// The sender's address, and its display name when it had one.
    pub from: (String, Option<String>),
    /// The visible recipients.
    pub to: Vec<(String, Option<String>)>,
    /// The carbon copies.
    #[serde(default)]
    pub cc: Vec<(String, Option<String>)>,
    /// The blind carbon copies.
    #[serde(default)]
    pub bcc: Vec<(String, Option<String>)>,
    /// The subject.
    pub subject: String,
    /// The plain-text body.
    pub text: String,
    /// The HTML body, when there is one.
    #[serde(default)]
    pub html: Option<String>,
    /// The custom headers, in order.
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// The attachments: filename, content type, bytes.
    #[serde(default)]
    pub attachments: Vec<(String, String, Vec<u8>)>,
    /// The tenant, or `None` for [`Scope::Global`].
    pub tenant: Option<String>,
}

impl From<&Mail> for MailWire {
    fn from(mail: &Mail) -> Self {
        let wire = |a: &Address| (a.address().to_owned(), a.name().map(ToOwned::to_owned));
        Self {
            from: wire(mail.from()),
            to: mail.to().iter().map(wire).collect(),
            cc: mail.cc().iter().map(wire).collect(),
            bcc: mail.bcc().iter().map(wire).collect(),
            subject: mail.subject().to_owned(),
            text: mail.text().to_owned(),
            html: mail.html().map(ToOwned::to_owned),
            headers: mail.headers().to_vec(),
            attachments: mail
                .attachments()
                .iter()
                .map(|a| {
                    (
                        a.filename().to_owned(),
                        a.content_type().to_owned(),
                        a.bytes().to_vec(),
                    )
                })
                .collect(),
            tenant: mail.scope().tenant_id().map(|t| t.as_str().to_owned()),
        }
    }
}

impl TryFrom<MailWire> for Mail {
    type Error = MailError;

    /// Rebuilds a validated message from plain data.
    ///
    /// # Errors
    ///
    /// Whatever [`Address`] or [`crate::mail::MailBuilder::build`]
    /// would refuse at the edge — the same checks, run again, because the bytes
    /// in between were out of this module's hands.
    fn try_from(wire: MailWire) -> Result<Self, Self::Error> {
        let address = |(a, name): (String, Option<String>)| match name {
            Some(name) => Address::named(name, a),
            None => Address::new(a),
        };
        let scope = match wire.tenant {
            Some(tenant) => Scope::tenant(tenant).ok_or(MailError::InvalidScope)?,
            None => Scope::Global,
        };
        let mut builder = Mail::builder(address(wire.from)?, scope, wire.subject).text(wire.text);
        for to in wire.to {
            builder = builder.to(address(to)?);
        }
        for cc in wire.cc {
            builder = builder.cc(address(cc)?);
        }
        for bcc in wire.bcc {
            builder = builder.bcc(address(bcc)?);
        }
        if let Some(html) = wire.html {
            builder = builder.html(html);
        }
        for (name, value) in wire.headers {
            builder = builder.header(name, value);
        }
        for (filename, content_type, bytes) in wire.attachments {
            builder = builder.attach(Attachment::new(filename, content_type, bytes)?);
        }
        builder.build()
    }
}

/// Persists `message` as a job and returns at once.
///
/// The request is finished here: nothing in this function opens a socket,
/// resolves a name or waits on a relay. The idempotency key is the caller's,
/// because only the caller knows whether two "verify your address" messages are
/// one retried signup or two genuine requests.
///
/// # Errors
///
/// Whatever the queue's backend returns. A refusal here means the message was
/// **not** accepted, so a caller that must not drop it retries or fails the
/// request — the mail is not silently lost.
pub async fn enqueue_mail(
    queue: &dyn JobQueue,
    message: &Mail,
    idempotency_key: Option<&str>,
) -> Result<Enqueued, JobError> {
    // Serialising a `MailWire` cannot fail on its shape — every field is a
    // string, a byte vector or an option of one — so this maps the unreachable
    // case rather than hiding it behind an `expect`.
    let payload =
        serde_json::to_vec(&MailWire::from(message)).map_err(|e| JobError::Backend(Box::new(e)))?;
    let mut job = NewJob::new(MAIL_JOB_KIND, payload, message.scope().clone());
    if let Some(key) = idempotency_key {
        job = job.idempotency_key(key);
    }
    queue.enqueue(job).await
}

/// Why a checked enqueue did not accept the message.
///
/// Two failures that must not be collapsed: a refused message is the caller's
/// to fix and will be refused again, while a refused *queue* is the
/// deployment's and may well work on the next call. Mapping the first into the
/// second — a `JobError::Backend` carrying a `MailError` — would tell a caller
/// to retry a typo forever.
#[derive(Debug)]
#[non_exhaustive]
pub enum EnqueueError {
    /// The pre-check refused a recipient's domain, so **nothing was enqueued**.
    /// Always [`MailError::UndeliverableDomain`] today.
    Refused(MailError),
    /// The queue refused the job. The message was valid.
    Queue(JobError),
}

impl std::fmt::Display for EnqueueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EnqueueError::Refused(error) => write!(f, "the message was refused: {error}"),
            EnqueueError::Queue(error) => write!(f, "the queue refused the job: {error}"),
        }
    }
}

impl std::error::Error for EnqueueError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            EnqueueError::Refused(error) => Some(error),
            EnqueueError::Queue(error) => Some(error),
        }
    }
}

/// [`enqueue_mail`] with the optional DNS/MX pre-check of ADR 0041 in front of
/// it.
///
/// The Decision asks for the check to run **before enqueue**, and sequencing two
/// calls by hand is how a pre-check ends up wired at four call sites out of
/// five. This runs the check, and enqueues only if nothing was refused — so a
/// domain that cannot accept mail never becomes a job that a worker claims,
/// hands to the relay, and retries until the attempt budget is gone.
///
/// The check is still optional: a product that does not want it calls
/// [`enqueue_mail`], which is unchanged.
///
/// # Errors
///
/// [`EnqueueError::Refused`] if a recipient domain is undeliverable — nothing
/// was enqueued. [`EnqueueError::Queue`] if the queue refused the job.
pub async fn enqueue_mail_checked(
    queue: &dyn JobQueue,
    check: &dyn MxPreCheck,
    message: &Mail,
    idempotency_key: Option<&str>,
) -> Result<Enqueued, EnqueueError> {
    check_recipients(check, message)
        .await
        .map_err(EnqueueError::Refused)?;
    enqueue_mail(queue, message, idempotency_key)
        .await
        .map_err(EnqueueError::Queue)
}

/// Delivers a mail job through a [`Mailer`].
///
/// Register it in the pass the product already runs:
///
/// ```ignore
/// let handlers = JobHandlers::new().with(MAIL_JOB_KIND, MailJobHandler::new(mailer));
/// ```
pub struct MailJobHandler<M> {
    mailer: M,
}

impl<M> MailJobHandler<M> {
    /// Wraps a mailer.
    #[must_use]
    pub const fn new(mailer: M) -> Self {
        Self { mailer }
    }

    /// The wrapped mailer, so a composition root can still reach it.
    #[must_use]
    pub const fn mailer(&self) -> &M {
        &self.mailer
    }
}

#[async_trait]
impl<M: Mailer> JobHandler for MailJobHandler<M> {
    /// Validates the payload, then sends.
    ///
    /// The two failure modes are kept apart on purpose:
    ///
    /// * a payload that will not validate is **permanent** — it will not
    ///   validate on the next attempt either, and spending five attempts on it
    ///   only delays the dead-letter that was always coming;
    /// * a transport failure is retryable exactly when the transport says it is
    ///   ([`MailError::is_transient`]), so a relay that refuses a recipient
    ///   dead-letters at once instead of being asked four more times.
    async fn handle(&self, job: &LeasedJob) -> Result<(), HandlerError> {
        let wire: MailWire = serde_json::from_slice(job.payload()).map_err(|e| {
            HandlerError::permanent(format!(
                "mail job {:?} carries a payload that is not a message: {e}",
                job.id()
            ))
        })?;
        let mail = Mail::try_from(wire).map_err(|e| {
            HandlerError::permanent(format!(
                "mail job {:?} was refused on the way out of the queue: {} ({})",
                job.id(),
                e.public_reason(),
                e
            ))
        })?;
        match self.mailer.send(&mail).await {
            Ok(()) => Ok(()),
            Err(error) if error.is_transient() => Err(HandlerError::retryable(error.to_string())),
            Err(error) => Err(HandlerError::permanent(error.to_string())),
        }
    }
}
