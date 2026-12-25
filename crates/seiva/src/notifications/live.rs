//! The live in-app push: the notification a reader with a socket open sees
//! **arrive**, rather than finding it when they come back.
//!
//! ADR 0042 draws the line that makes this a separate thing from the inbox:
//! "Realtime (ADR 0031) delivers to a socket that is open right now; this is the
//! stored thing that survives the session." The store is still the record. This
//! is the nudge that tells an open page the record moved.
//!
//! # What crosses the socket, and what does not
//!
//! A [`LiveNotice`] carries the **envelope and the id**, never `data`. The inbox
//! is the record and the client fetches from it; a frame that duplicated the
//! payload would be a second copy to keep in step, and `data` is the product's:
//! an invitation token, an invoice total, a one-time code. `Notification`'s own
//! `Debug` makes the same cut for the same reason.
//!
//! The notice is keyed on the notification's **id**, which is stable across a
//! replay — that is what `NewNotification::dedupe_key` buys. A client that
//! upserts on the id therefore shows one entry for an event delivered twice,
//! which is what makes a best-effort push safe to send more than once.
//!
//! # The topic is per recipient, and the tenant is not optional
//!
//! [`inbox_topic`] names one recipient's inbox. On its own that is **not**
//! isolation: two tenants whose user ids happen to collide would land on one
//! topic. The tenant has to come from the hub's own filing, which is why
//! `HubPublisher::new` takes a tenant-scoped hub and a product that runs one
//! shared hub has to say so, by name, with `HubPublisher::single_tenant`. A
//! tenant-scoped notification arriving at a single-tenant publisher is refused
//! loudly, never filed under a shared topic.
//!
//! Those three are named in prose, not linked: they live behind the `realtime`
//! feature, and `cargo doc` without it — which is the form CI runs — cannot
//! resolve a link to an item that is not compiled.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use seiva_core::ports::Id;

use crate::notifications::{Notification, NotificationResult};

/// The fixed first segment of an inbox topic.
pub const INBOX_TOPIC_PREFIX: &str = "notifications";

/// The realtime topic one recipient's inbox is published on.
///
/// `notifications:{recipient}`. The recipient is the **last** segment and the
/// only variable one, so a recipient id carrying a colon cannot be read as
/// another recipient's topic.
///
/// This is the *unscoped* label. The tenant is applied by the hub — see the
/// module documentation.
#[must_use]
pub fn inbox_topic(recipient: &str) -> String {
    format!("{INBOX_TOPIC_PREFIX}:{recipient}")
}

/// What a live push puts on the socket: the envelope and the id, never `data`.
///
/// Deliberately not `Notification`'s `Serialize`: this type exists so that the
/// cut is made in the type system rather than in a call site that could forget.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveNotice {
    /// The stored notification's id, as the same thirty-two hex digits a
    /// delivery job carries. A client upserts on it.
    #[serde(with = "crate::notifications::fanout::id_hex")]
    pub id: Id,
    /// The product-defined type, so a client can route or group it.
    pub kind: String,
    /// The one-line summary a list shows.
    pub subject: String,
    /// Who caused it, when somebody did.
    pub actor: Option<String>,
    /// Whether it still counts towards the unread badge. Always true for a
    /// notice published by the fan-out, and carried so a client does not have to
    /// assume it.
    pub unread: bool,
}

impl LiveNotice {
    /// The notice for a stored notification.
    #[must_use]
    pub fn of(notification: &Notification) -> Self {
        Self {
            id: notification.id(),
            kind: notification.kind().to_owned(),
            subject: notification.subject().to_owned(),
            actor: notification.actor().map(ToOwned::to_owned),
            unread: notification.is_unread(),
        }
    }
}

/// The port the fan-out pushes a live notice through.
///
/// Object-safe, and it takes the whole [`Notification`]: the tenant and the
/// recipient are **read off the notification**, never passed alongside it, so no
/// call site can push one user's notice onto another's topic by getting an
/// argument wrong.
#[async_trait]
pub trait InAppPublisher: Send + Sync {
    /// Push `notification` to whoever is listening on its recipient's inbox.
    ///
    /// # Errors
    ///
    /// Whatever the transport refused. The notification is **already stored**
    /// when this is called, so an error here loses nothing: it reports that the
    /// open sockets did not hear about it.
    async fn publish(&self, notification: &Notification) -> NotificationResult<()>;
}

#[async_trait]
impl<T: InAppPublisher + ?Sized> InAppPublisher for std::sync::Arc<T> {
    async fn publish(&self, notification: &Notification) -> NotificationResult<()> {
        (**self).publish(notification).await
    }
}

/// A publisher that drops every notice.
///
/// What [`fan_out`](crate::notifications::fan_out) composes, so the function that takes no
/// publisher and the one that takes one are the same code path: a route nobody
/// exercises is a route nobody has tested.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoLivePush;

#[async_trait]
impl InAppPublisher for NoLivePush {
    async fn publish(&self, _notification: &Notification) -> NotificationResult<()> {
        Ok(())
    }
}

#[cfg(feature = "realtime")]
mod hub {
    use super::{inbox_topic, InAppPublisher, LiveNotice};
    use crate::notifications::{Notification, NotificationError, NotificationResult};
    use crate::realtime::{Frame, Hub};
    use async_trait::async_trait;
    use seiva_core::ports::Scope;

    /// The ADR 0031 adapter: publishes a [`LiveNotice`] onto the recipient's
    /// topic on a `seiva::realtime` [`Hub`].
    ///
    /// Built one of two ways, on purpose:
    ///
    /// * [`new`](HubPublisher::new) — a **tenant-scoped** hub, which files every
    ///   topic under the publishing scope's tenant. The only shape that isolates
    ///   two tenants whose user ids collide.
    /// * [`single_tenant`](HubPublisher::single_tenant) — one shared hub, for a
    ///   product that has no tenants. A notification carrying a tenant is then
    ///   **refused**, because filing it on the shared topic is the leak this
    ///   constructor exists to make impossible to reach by accident.
    #[derive(Clone)]
    pub struct HubPublisher {
        hub: Hub,
        single_tenant: bool,
    }

    impl HubPublisher {
        /// A publisher over a tenant-scoped hub.
        ///
        /// # Errors
        ///
        /// [`NotificationError::UnscopedHub`] if `hub` is not tenant-scoped.
        /// Refused at construction rather than at the first push, so a
        /// misconfigured deployment fails where somebody is looking.
        pub fn new(hub: Hub) -> NotificationResult<Self> {
            if !hub.is_tenant_scoped() {
                return Err(NotificationError::UnscopedHub);
            }
            Ok(Self {
                hub,
                single_tenant: false,
            })
        }

        /// A publisher over one shared hub, for a product with no tenants.
        #[must_use]
        pub fn single_tenant(hub: Hub) -> Self {
            Self {
                hub,
                single_tenant: true,
            }
        }

        /// The hub it publishes on.
        #[must_use]
        pub fn hub(&self) -> &Hub {
            &self.hub
        }
    }

    impl std::fmt::Debug for HubPublisher {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("HubPublisher")
                .field("single_tenant", &self.single_tenant)
                .finish_non_exhaustive()
        }
    }

    #[async_trait]
    impl InAppPublisher for HubPublisher {
        async fn publish(&self, notification: &Notification) -> NotificationResult<()> {
            let scope = notification.scope();
            if self.single_tenant && matches!(scope, Scope::Tenant(_)) {
                // A tenant's notice on a hub that does not file by tenant would
                // reach every connection subscribed to the same recipient id,
                // whatever tenant they signed in to.
                return Err(NotificationError::UnscopedHub);
            }
            let notice = LiveNotice::of(notification);
            let body = serde_json::to_string(&notice)
                .map_err(|e| NotificationError::Backend(Box::new(e)))?;
            self.hub
                .publish_to(
                    scope,
                    inbox_topic(notification.recipient()),
                    Frame::text(body),
                )
                .await
                .map_err(|e| NotificationError::Backend(Box::new(e)))?;
            Ok(())
        }
    }
}

#[cfg(feature = "realtime")]
pub use hub::HubPublisher;
