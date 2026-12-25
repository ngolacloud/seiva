//! Transactional mail as a framework primitive (ADR 0041).
//!
//! Three things live here, and nothing else:
//!
//! 1. [`Mail`] — a message that **cannot** be built with an injected header. Every
//!    field that reaches a header refuses control characters at construction, and
//!    the headers the message owns cannot be set by a caller at all.
//! 2. [`Mailer`] — the port. An application codes against this trait and never
//!    against a transport, so a service that sends no mail links no SMTP stack,
//!    no TLS stack and no resolver.
//! 3. The **asynchronous send**: [`enqueue_mail`] persists the message as a job on
//!    the ADR 0034 queue and returns, and [`MailJobHandler`] is the
//!    [`seiva::jobs::JobHandler`] that delivers it from a worker. A
//!    login never waits on a relay.
//!
//! # What this slice is not
//!
//! The `mail` feature alone has **no SMTP transport**, and deliberately so: a service
//! that sends no mail must not link an SMTP stack, a TLS stack and a resolver to depend
//! on `Mail`. The transport is `seiva::mail::smtp`, behind the `mail-smtp` feature, whose
//! `SmtpMailer` is a pooled `lettre` transport with mandatory TLS. Compose it where the
//! application is wired; code against [`Mailer`] everywhere else.
//!
//! Without a transport the only mailers are the doubles behind the `testing`
//! feature, so **such a deployment sends nothing** — the message is validated,
//! enqueued, claimed and handed to a mailer that remembers it.
//!
//! The template engine is a feature of its own, for the same reason. The copy lives
//! in `seiva::mail::templates` (`mail-templates`), which renders a named subject, text body and HTML
//! body from typed context, escaping the HTML part and never the text one.
//!
//! DKIM and the MX pre-check have both landed since this paragraph was written:
//! the pre-check is [`MxPreCheck`] with [`check_recipients`] here, and DKIM is
//! `SmtpMailerBuilder::dkim` / `dkim_for` in `seiva::mail::smtp`, per tenant with
//! the platform's identity as the fallback. `docs/adr/0041-native-mail.md` says
//! in its implementation status what each of them means for a deployment, and
//! what of ADR 0041 is still outstanding.
//!
//! # Example
//!
//! ```
//! # #[cfg(feature = "testing")] {
//! use seiva::mail::{Address, Mail};
//! use seiva_core::ports::Scope;
//!
//! let mail = Mail::builder(
//!     Address::named("Seiva", "no-reply@example.test").expect("a valid sender"),
//!     Scope::tenant("acme").expect("a valid tenant"),
//!     "Verify your address",
//! )
//! .to(Address::new("ana@example.test").expect("a valid recipient"))
//! .text("Open the link to verify your address.")
//! .build()
//! .expect("a valid message");
//!
//! assert_eq!(mail.recipients().count(), 1);
//!
//! // The injection attempt is refused where it is made, not where it is rendered.
//! assert!(Address::named("Ana\r\nBcc: attacker@example.test", "ana@example.test").is_err());
//! # }
//! ```

#![warn(clippy::pedantic)]

use core::fmt;

use async_trait::async_trait;
use seiva_core::ports::BoxError;

mod address;
pub mod budget;
#[cfg(feature = "mail-dns")]
pub mod dns;
mod job;
mod message;
pub mod precheck;
#[cfg(feature = "mail-smtp")]
pub mod smtp;
#[cfg(feature = "mail-templates")]
pub mod templates;

#[cfg(feature = "testing")]
pub mod testing;

pub use address::Address;
pub use budget::{budget_key, BudgetOnError, Outbox, SendBudget, SendCap, SendError};
pub use job::{enqueue_mail, MailJobHandler, MailWire, MAIL_JOB_KIND};
pub use job::{enqueue_mail_checked, EnqueueError};
pub use message::{Attachment, Mail, MailBuilder, MAX_RECIPIENTS};
pub use precheck::{check_recipients, DomainVerdict, MxPreCheck};

/// What a mail operation returns.
pub type MailResult<T> = Result<T, MailError>;

/// Why a message was refused, or why a send failed.
///
/// A refusal names the field, never the value: the refused bytes are
/// attacker-controlled, and an error that echoed them would carry the payload
/// into whatever sink logged the error.
#[derive(Debug)]
#[non_exhaustive]
pub enum MailError {
    /// The address is not a header-safe `local@domain`. The reported `address`
    /// is a redacted shape, not the input.
    InvalidAddress {
        /// A redacted description: length and control-character count.
        address: String,
    },
    /// The message addressed nobody. A message with no recipient is a bug that
    /// would otherwise be a job the worker claims and quietly discards.
    NoRecipient,
    /// Past [`MAX_RECIPIENTS`]: a campaign, not a transactional message.
    TooManyRecipients {
        /// How many were asked for.
        recipients: usize,
        /// How many are allowed.
        most: usize,
    },
    /// The subject was empty, over-long, or carried a control character.
    InvalidSubject,
    /// No plain-text body was set. Every message carries one, so an agent that
    /// will not render HTML still shows something.
    NoBody,
    /// The caller tried to set a header the message owns — a `Bcc` that would
    /// add a silent recipient, a `From` that would forge the sender.
    ReservedHeader {
        /// The name, lowercased.
        header: String,
    },
    /// The header name is empty or is not an RFC 5322 `field-name`.
    InvalidHeaderName {
        /// A redacted description of the name.
        header: String,
    },
    /// The header value carries a control character, so writing it would open
    /// another header.
    InvalidHeaderValue {
        /// Which header was refused.
        header: String,
    },
    /// The attachment's filename or content type was empty, path-shaped, or
    /// carried a control character.
    InvalidAttachment,
    /// The tenant the message would be sent on behalf of is not a tenant. Only
    /// reachable from a payload: [`Mail::builder`] takes a `Scope` that was
    /// already validated when it was built.
    InvalidScope,
    /// A recipient's domain cannot accept mail: the DNS/MX pre-check of
    /// ADR 0041 resolved it and the answer was `NXDOMAIN`, or a name with
    /// neither an `MX` nor an address record.
    ///
    /// Permanent, and the domain is named. Naming it is safe where naming a
    /// *mailbox* would not be: the rule [`MailError::public_reason`] enforces
    /// guards against an account-enumeration oracle, and an account is an
    /// address. A domain's existence is public DNS, so withholding it would
    /// hide the one actionable thing — which domain to go and fix.
    UndeliverableDomain {
        /// The domain, lowercased and without a root dot.
        domain: String,
    },
    /// The message could not be turned into, or recovered from, a job payload.
    Payload(BoxError),
    /// The transport failed. Whether it is worth retrying is
    /// [`MailError::is_transient`].
    Transport {
        /// Whether another attempt could succeed.
        transient: bool,
        /// What the transport said.
        source: BoxError,
    },
}

impl MailError {
    /// Whether another attempt could succeed.
    ///
    /// Drives the retry decision in [`MailJobHandler`]: a transient transport
    /// failure spends an attempt, and everything else — a refused message, a
    /// rejected recipient — dead-letters at once, because retrying a message the
    /// relay will refuse again only burns the attempt budget and the relay's
    /// patience.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            MailError::Transport {
                transient: true,
                ..
            }
        )
    }

    /// What may be told to the caller that asked for the send.
    ///
    /// Collapses every refusal to a short, stable reason. A caller learns that
    /// *its* message was refused and which field, never what the relay said about
    /// the recipient — an address a probe can confirm or deny is an account
    /// enumeration oracle.
    #[must_use]
    pub fn public_reason(&self) -> &'static str {
        match self {
            MailError::InvalidAddress { .. } => "invalid_address",
            MailError::NoRecipient | MailError::TooManyRecipients { .. } => "invalid_recipients",
            MailError::InvalidSubject | MailError::NoBody => "invalid_message",
            MailError::ReservedHeader { .. }
            | MailError::InvalidHeaderName { .. }
            | MailError::InvalidHeaderValue { .. } => "invalid_header",
            MailError::InvalidAttachment => "invalid_attachment",
            MailError::InvalidScope => "invalid_scope",
            MailError::UndeliverableDomain { .. } => "undeliverable_domain",
            MailError::Payload(_) | MailError::Transport { .. } => "temporarily_unavailable",
        }
    }
}

impl fmt::Display for MailError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MailError::InvalidAddress { address } => {
                write!(f, "the address is not a header-safe local@domain: {address}")
            }
            MailError::NoRecipient => f.write_str("a message must address at least one recipient"),
            MailError::TooManyRecipients { recipients, most } => write!(
                f,
                "a message may address at most {most} recipients, not {recipients}"
            ),
            MailError::InvalidSubject => {
                f.write_str("the subject is empty, over-long, or carries a control character")
            }
            MailError::NoBody => f.write_str("a message must carry a plain-text body"),
            MailError::ReservedHeader { header } => write!(
                f,
                "the message owns the `{header}` header and a caller may not set it"
            ),
            MailError::InvalidHeaderName { header } => {
                write!(f, "not an RFC 5322 field-name: {header}")
            }
            MailError::UndeliverableDomain { domain } => write!(
                f,
                "no mail exchanger and no address record for the recipient domain `{domain}`"
            ),
            MailError::InvalidHeaderValue { header } => write!(
                f,
                "the value of `{header}` carries a control character, which would open another header"
            ),
            MailError::InvalidAttachment => f.write_str(
                "the attachment's filename or content type is empty, path-shaped, or carries a control character",
            ),
            MailError::InvalidScope => {
                f.write_str("the message names a tenant that is not a valid tenant id")
            }
            MailError::Payload(error) => write!(f, "the mail job payload failed: {error}"),
            MailError::Transport { transient, source } => {
                let kind = if *transient { "transient" } else { "permanent" };
                write!(f, "the mail transport failed ({kind}): {source}")
            }
        }
    }
}

impl std::error::Error for MailError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            MailError::Payload(error) | MailError::Transport { source: error, .. } => {
                Some(&**error)
            }
            _ => None,
        }
    }
}

/// Sends a message. The port every application codes against.
///
/// Object-safe on purpose: a composition root binds `Arc<dyn Mailer>` and swaps
/// an SMTP transport for a double without rebuilding the application.
///
/// An implementation **must not** mutate the message: `Mail` is already
/// validated, and a transport that rewrote a header would put the injection
/// defence back on the transport's side of the boundary.
#[async_trait]
pub trait Mailer: Send + Sync {
    /// Delivers `message`, or says why it could not.
    ///
    /// # Errors
    ///
    /// [`MailError::Transport`] with `transient: true` when another attempt
    /// could succeed, and `transient: false` when it could not.
    async fn send(&self, message: &Mail) -> MailResult<()>;
}

#[async_trait]
impl<T: Mailer + ?Sized> Mailer for std::sync::Arc<T> {
    async fn send(&self, message: &Mail) -> MailResult<()> {
        (**self).send(message).await
    }
}
