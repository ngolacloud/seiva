//! The email channel, over `seiva-mail` (ADR 0041).
//!
//! The mechanism/policy line, drawn where ADR 0042 draws it: this crate carries
//! the **handler** — claim the delivery job, load the notification under its own
//! scope, hand it over, enqueue the mail — and the product carries the
//! [`MailRenderer`], because the copy, the sender identity and the mapping from a
//! recipient id to an address are all its own.
//!
//! The mail is **enqueued**, not sent, so SMTP's retry schedule stays the mail
//! queue's business (ADR 0041) and a relay outage does not spend this
//! notification's attempt budget.

use async_trait::async_trait;
use seiva_jobs::{HandlerError, JobHandler, JobQueue, LeasedJob};
use seiva_mail::{enqueue_mail, Mail, MailResult};
use seiva_ports::Scope;

use crate::{Channel, DeliveryJob, InboxQuery, Notification, NotificationStore};

/// Turns a notification into a message. The product's.
///
/// Not `async`: rendering is a pure function of the notification and the
/// product's templates. A renderer that needed to look something up wants a
/// mapper upstream of the fan-out, where the lookup happens once rather than once
/// per channel.
pub trait MailRenderer: Send + Sync {
    /// Renders `notification`, or says why it cannot be mailed.
    ///
    /// # Errors
    ///
    /// Whatever the message refuses — most usefully
    /// [`MailError::InvalidAddress`](seiva_mail::MailError::InvalidAddress) when
    /// the recipient has no mailable address, which is a **permanent** failure
    /// and dead-letters rather than being retried five times.
    fn render(&self, notification: &Notification) -> MailResult<Mail>;
}

/// Delivers the email channel of a notification.
pub struct EmailChannel<S, R, Q> {
    store: S,
    renderer: R,
    mail_queue: Q,
}

impl<S, R, Q> EmailChannel<S, R, Q> {
    /// Wires the store it reads, the renderer the product wrote, and the queue
    /// the mail is enqueued on.
    #[must_use]
    pub const fn new(store: S, renderer: R, mail_queue: Q) -> Self {
        Self {
            store,
            renderer,
            mail_queue,
        }
    }
}

#[async_trait]
impl<S, R, Q> JobHandler for EmailChannel<S, R, Q>
where
    S: NotificationStore,
    R: MailRenderer,
    Q: JobQueue,
{
    async fn handle(&self, job: &LeasedJob) -> Result<(), HandlerError> {
        let delivery: DeliveryJob = serde_json::from_slice(job.payload()).map_err(|e| {
            HandlerError::permanent(format!(
                "delivery job {:?} carries a payload that is not a delivery: {e}",
                job.id()
            ))
        })?;
        if delivery.channel != Channel::Email {
            // The registry claims one kind for every channel, so a handler that
            // only does email must refuse the rest rather than deliver them
            // wrongly. Permanent: the payload will say the same next time.
            return Err(HandlerError::permanent(format!(
                "the email channel was handed a `{}` delivery",
                delivery.channel
            )));
        }

        // Read the inbox under the JOB's scope, which the queue stamped — not a
        // scope from the payload. A payload an operator edited could otherwise
        // name another tenant's notification and have it mailed out.
        let scope: Scope = job.scope().clone();
        let page = self
            .store
            .list(
                &scope,
                &delivery.recipient,
                InboxQuery::page(crate::MAX_PAGE),
            )
            .await
            .map_err(HandlerError::retryable)?;
        let Some(notification) = page.into_iter().find(|n| n.id() == delivery.notification) else {
            // Gone, or never in this tenant. Either way no attempt will find it.
            return Err(HandlerError::permanent(format!(
                "notification {:?} is not in {}'s inbox under {scope:?}",
                delivery.notification, delivery.recipient
            )));
        };

        let mail = self
            .renderer
            .render(&notification)
            .map_err(|error| HandlerError::permanent(error.to_string()))?;

        // Enqueued, not sent: SMTP's retries are the mail queue's (ADR 0041), so
        // a relay outage does not burn this job's attempts.
        enqueue_mail(
            &self.mail_queue,
            &mail,
            Some(&format!("notification:{:?}", notification.id())),
        )
        .await
        .map_err(HandlerError::retryable)?;
        Ok(())
    }
}
