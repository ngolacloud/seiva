//! The notification itself, and the inbox it is read from.
//!
//! ADR 0042's reason for existing is the user who is **not** connected. Realtime
//! (ADR 0031) delivers to a socket that is open right now; this is the stored
//! thing that survives the session, so `created_at`, `read_at` and the tenant
//! that may read it are part of the model rather than of a channel.

use core::fmt;

use async_trait::async_trait;
use seiva_core::ports::{Id, PortResult, Scope};
use serde::{Deserialize, Serialize};

/// Why a notification or a fan-out was refused.
#[derive(Debug)]
#[non_exhaustive]
pub enum NotificationError {
    /// The notification type was empty. A type nothing can be preferred by, or
    /// templated from, is refused at the door rather than stored forever.
    MissingKind,
    /// The recipient was empty.
    MissingRecipient,
    /// The fan-out was asked for a channel it has no adapter for. **Not** a
    /// silent skip: a product that configured Web Push and got nothing would
    /// believe its users were reachable.
    UnsupportedChannel(Channel),
    /// A live in-app push was asked to file a **tenant's** notice on a realtime
    /// hub that does not file topics by tenant. Refused, not filed: two tenants
    /// whose recipient ids collide would otherwise share one inbox topic.
    UnscopedHub,
    /// The store or the queue failed.
    Backend(seiva_core::ports::BoxError),
}

impl fmt::Display for NotificationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotificationError::MissingKind => {
                f.write_str("a notification must carry a non-empty type")
            }
            NotificationError::MissingRecipient => {
                f.write_str("a notification must name a recipient")
            }
            NotificationError::UnsupportedChannel(channel) => write!(
                f,
                "no adapter is composed for the `{channel}` channel, so nothing would be delivered"
            ),
            NotificationError::UnscopedHub => f.write_str(
                "a tenant's live notice needs a tenant-scoped realtime hub; \
                 a shared hub would put two tenants on one inbox topic",
            ),
            NotificationError::Backend(error) => {
                write!(f, "the notification backend failed: {error}")
            }
        }
    }
}

impl std::error::Error for NotificationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            NotificationError::Backend(error) => Some(&**error),
            _ => None,
        }
    }
}

impl From<seiva_core::ports::BoxError> for NotificationError {
    fn from(error: seiva_core::ports::BoxError) -> Self {
        NotificationError::Backend(error)
    }
}

/// What a notification operation returns.
pub type NotificationResult<T> = Result<T, NotificationError>;

/// A delivery route.
///
/// `#[non_exhaustive]`: a consumer matches with a `_` arm, so a future channel
/// (SMS, a chat webhook) is a non-breaking addition.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum Channel {
    /// The stored inbox itself, which every notification reaches.
    InApp,
    /// A browser push endpoint (RFC 8030). **No adapter yet** — see the crate
    /// documentation.
    WebPush,
    /// Transactional email, over `seiva::mail` (ADR 0041).
    Email,
}

impl Channel {
    /// Every channel this version knows about, in a stable order.
    #[must_use]
    pub const fn all() -> &'static [Channel] {
        &[Channel::InApp, Channel::WebPush, Channel::Email]
    }

    /// The wire name, which a preference row and a job payload both key on.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Channel::InApp => "in-app",
            Channel::WebPush => "web-push",
            Channel::Email => "email",
        }
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A notification to be stored and routed.
///
/// Built through [`NewNotification`], which refuses the two shapes that would
/// otherwise be stored forever and never read.
#[derive(Clone, PartialEq, Eq)]
pub struct Notification {
    id: Id,
    scope: Scope,
    recipient: String,
    kind: String,
    actor: Option<String>,
    subject: String,
    data: serde_json::Value,
    created_at: std::time::SystemTime,
    read_at: Option<std::time::SystemTime>,
    dedupe_key: Option<String>,
}

impl Notification {
    /// The id the inbox addresses it by.
    #[must_use]
    pub fn id(&self) -> Id {
        self.id
    }

    /// The tenant that may read it. Every store method is scoped by this.
    #[must_use]
    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// Who it is for.
    #[must_use]
    pub fn recipient(&self) -> &str {
        &self.recipient
    }

    /// The product-defined type, which preferences and templates key on.
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// Who caused it, when somebody did.
    #[must_use]
    pub fn actor(&self) -> Option<&str> {
        self.actor.as_deref()
    }

    /// The one-line summary a list shows.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// The product's own payload.
    #[must_use]
    pub fn data(&self) -> &serde_json::Value {
        &self.data
    }

    /// When it was created, by the injected clock.
    #[must_use]
    pub fn created_at(&self) -> std::time::SystemTime {
        self.created_at
    }

    /// When it was read, if it was.
    #[must_use]
    pub fn read_at(&self) -> Option<std::time::SystemTime> {
        self.read_at
    }

    /// The producer's own key for the event that caused it, when it gave one.
    ///
    /// What makes a replay detectable: an event bus promises **at least once**,
    /// so the same `orders.placed` reaches the mapper twice as a matter of
    /// course, not as an exotic failure.
    #[must_use]
    pub fn dedupe_key(&self) -> Option<&str> {
        self.dedupe_key.as_deref()
    }

    /// Whether it still counts towards the unread badge.
    #[must_use]
    pub fn is_unread(&self) -> bool {
        self.read_at.is_none()
    }

    /// Marks it read at `now`, and reports whether this call was the one that
    /// did it.
    ///
    /// Idempotent on purpose: two tabs pressing "mark read" must not move the
    /// timestamp, or an audit of when a user saw a notice reports the second tab.
    pub fn mark_read(&mut self, now: std::time::SystemTime) -> bool {
        if self.read_at.is_some() {
            return false;
        }
        self.read_at = Some(now);
        true
    }
}

impl fmt::Debug for Notification {
    /// Renders the envelope, never `data`.
    ///
    /// The payload is the product's: an invitation token, an invoice total, a
    /// document title. A `Debug` that printed it would put all three in every log
    /// line that printed a notification.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Notification")
            .field("id", &self.id)
            .field("scope", &self.scope)
            .field("recipient", &self.recipient)
            .field("kind", &self.kind)
            .field("actor", &self.actor)
            .field("subject", &self.subject)
            .field(
                "data",
                &format_args!("<{} bytes>", self.data.to_string().len()),
            )
            .field("created_at", &self.created_at)
            .field("read_at", &self.read_at)
            .field("dedupe_key", &self.dedupe_key)
            .finish()
    }
}

/// A notification before it has an id or a timestamp.
#[derive(Clone, Debug)]
pub struct NewNotification {
    scope: Scope,
    recipient: String,
    kind: String,
    actor: Option<String>,
    subject: String,
    data: serde_json::Value,
    dedupe_key: Option<String>,
}

impl NewNotification {
    /// Starts one.
    #[must_use]
    pub fn new(scope: Scope, recipient: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            scope,
            recipient: recipient.into(),
            kind: kind.into(),
            actor: None,
            subject: String::new(),
            data: serde_json::Value::Null,
            dedupe_key: None,
        }
    }

    /// Names the event that caused this, so a replay is detectable.
    ///
    /// Give the producer's event id. A [`NotificationStore`] that is handed the
    /// same `(scope, recipient, dedupe_key)` twice returns the **first**
    /// notification instead of storing a second, so a mapper that runs twice for
    /// one event does not put two rows in the inbox — and, because the id is then
    /// the same, [`fan_out`](crate::notifications::fan_out)'s job key is the same too and the
    /// queue reports a duplicate.
    #[must_use]
    pub fn dedupe_key(mut self, key: impl Into<String>) -> Self {
        self.dedupe_key = Some(key.into());
        self
    }

    /// The key, if one was given.
    #[must_use]
    pub fn key(&self) -> Option<&str> {
        self.dedupe_key.as_deref()
    }

    /// Names who caused it.
    #[must_use]
    pub fn actor(mut self, actor: impl Into<String>) -> Self {
        self.actor = Some(actor.into());
        self
    }

    /// Sets the one-line summary.
    #[must_use]
    pub fn subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = subject.into();
        self
    }

    /// Sets the product's payload.
    #[must_use]
    pub fn data(mut self, data: serde_json::Value) -> Self {
        self.data = data;
        self
    }

    /// The tenant it will be stored under.
    #[must_use]
    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    /// Who it is for.
    #[must_use]
    pub fn recipient(&self) -> &str {
        &self.recipient
    }

    /// Its type.
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// Turns it into a stored notification.
    ///
    /// A backend calls this; it is the one place an `id` and a `created_at` are
    /// attached, so no adapter invents either.
    ///
    /// # Errors
    ///
    /// [`NotificationError::MissingKind`] or
    /// [`NotificationError::MissingRecipient`].
    pub fn into_notification(
        self,
        id: Id,
        created_at: std::time::SystemTime,
    ) -> NotificationResult<Notification> {
        if self.kind.trim().is_empty() {
            return Err(NotificationError::MissingKind);
        }
        if self.recipient.trim().is_empty() {
            return Err(NotificationError::MissingRecipient);
        }
        Ok(Notification {
            id,
            scope: self.scope,
            recipient: self.recipient,
            kind: self.kind,
            actor: self.actor,
            subject: self.subject,
            data: self.data,
            created_at,
            read_at: None,
            dedupe_key: self.dedupe_key,
        })
    }
}

/// How an inbox is read.
///
/// Deliberately small: a page and an unread filter. Sorting is the store's —
/// newest first — because a product that had to ask would get it wrong once.
#[derive(Clone, Copy, Debug)]
pub struct InboxQuery {
    unread_only: bool,
    limit: usize,
    before: Option<Id>,
}

/// The most notifications one page may return. A page nobody bounded is a page
/// that loads a tenant's whole history into a response.
pub const MAX_PAGE: usize = 100;

impl InboxQuery {
    /// A page of `limit` notifications, newest first. Clamped to [`MAX_PAGE`]
    /// and to at least one.
    #[must_use]
    pub fn page(limit: usize) -> Self {
        Self {
            unread_only: false,
            limit: limit.clamp(1, MAX_PAGE),
            before: None,
        }
    }

    /// Only the ones older than the notification `id`: the last of a page asks for
    /// the page after it. An `id` that is not in this inbox gives an empty page, the
    /// answer a reader at the end gets too.
    #[must_use]
    pub fn before(mut self, id: Id) -> Self {
        self.before = Some(id);
        self
    }

    /// Where the page starts, when it is not the newest.
    #[must_use]
    pub fn starts_before(self) -> Option<Id> {
        self.before
    }

    /// Only the unread ones.
    #[must_use]
    pub fn unread_only(mut self) -> Self {
        self.unread_only = true;
        self
    }

    /// Whether the read ones are filtered out.
    #[must_use]
    pub fn is_unread_only(self) -> bool {
        self.unread_only
    }

    /// How many to return.
    #[must_use]
    pub fn limit(self) -> usize {
        self.limit
    }
}

impl Default for InboxQuery {
    fn default() -> Self {
        Self::page(20)
    }
}

/// The inbox: where a notification is stored and read.
///
/// **Every method takes a `Scope`, and a backend must apply it.** A store that
/// resolved an id without the tenant would let one tenant read another's inbox by
/// guessing an id, so `mark_read` and `get` return "not found" rather than the
/// row when the scope does not match — the same answer a missing row gives, so
/// the refusal is not an oracle either.
#[async_trait]
pub trait NotificationStore: Send + Sync {
    /// Stores `new` and returns it with its id and timestamp.
    ///
    /// **Idempotent on [`NewNotification::dedupe_key`].** When `new` carries a
    /// key and a notification with the same `(scope, recipient, key)` is already
    /// stored, a backend returns **that** one and stores nothing: an event bus
    /// promises at least once, so a mapper runs twice as a matter of course, and
    /// a second row is a duplicate the user sees. With no key, every call stores.
    ///
    /// # Errors
    ///
    /// The backend's failure.
    async fn store(&self, new: NewNotification) -> PortResult<Notification>;

    /// A page of `recipient`'s inbox within `scope`, newest first.
    ///
    /// # Errors
    ///
    /// The backend's failure.
    async fn list(
        &self,
        scope: &Scope,
        recipient: &str,
        query: InboxQuery,
    ) -> PortResult<Vec<Notification>>;

    /// One notification of `recipient`'s inbox within `scope`, however old, or
    /// `None` — also when it is another tenant's or another recipient's.
    ///
    /// The provided body only looks at the newest [`MAX_PAGE`]; a real backend
    /// overrides it with a lookup by id.
    ///
    /// # Errors
    ///
    /// The backend's failure.
    async fn get(
        &self,
        scope: &Scope,
        recipient: &str,
        id: Id,
    ) -> PortResult<Option<Notification>> {
        let page = self.list(scope, recipient, InboxQuery::page(MAX_PAGE));
        Ok(page.await?.into_iter().find(|n| n.id() == id))
    }

    /// How many of `recipient`'s notifications are unread within `scope`.
    ///
    /// # Errors
    ///
    /// The backend's failure.
    async fn unread_count(&self, scope: &Scope, recipient: &str) -> PortResult<u64>;

    /// Marks one read, returning `false` when there was nothing to mark — a
    /// missing id, another tenant's id, or one already read.
    ///
    /// # Errors
    ///
    /// The backend's failure.
    async fn mark_read(
        &self,
        scope: &Scope,
        recipient: &str,
        id: Id,
        now: std::time::SystemTime,
    ) -> PortResult<bool>;

    /// Marks every unread one read and returns how many there were.
    ///
    /// The provided body does it one by one; a backend that can does it at once.
    ///
    /// # Errors
    ///
    /// The backend's failure.
    async fn mark_all_read(
        &self,
        scope: &Scope,
        recipient: &str,
        now: std::time::SystemTime,
    ) -> PortResult<u64> {
        let mut marked = 0;
        loop {
            let query = InboxQuery::page(MAX_PAGE).unread_only();
            let before = marked;
            for unread in self.list(scope, recipient, query).await? {
                marked += u64::from(self.mark_read(scope, recipient, unread.id(), now).await?);
            }
            if marked == before {
                return Ok(marked);
            }
        }
    }
}

/// An inbox behind an `Arc` is an inbox.
///
/// A composition root holds `Arc<dyn NotificationStore>` and hands the same
/// handle to the HTTP surface and to the worker's channel handlers. The same
/// blanket impl `seiva::mail` gives its `Mailer`.
#[async_trait]
impl<T: NotificationStore + ?Sized> NotificationStore for std::sync::Arc<T> {
    async fn store(&self, new: NewNotification) -> PortResult<Notification> {
        (**self).store(new).await
    }

    async fn list(
        &self,
        scope: &Scope,
        recipient: &str,
        query: InboxQuery,
    ) -> PortResult<Vec<Notification>> {
        (**self).list(scope, recipient, query).await
    }

    async fn get(
        &self,
        scope: &Scope,
        recipient: &str,
        id: Id,
    ) -> PortResult<Option<Notification>> {
        (**self).get(scope, recipient, id).await
    }

    async fn mark_all_read(
        &self,
        scope: &Scope,
        recipient: &str,
        now: std::time::SystemTime,
    ) -> PortResult<u64> {
        (**self).mark_all_read(scope, recipient, now).await
    }

    async fn unread_count(&self, scope: &Scope, recipient: &str) -> PortResult<u64> {
        (**self).unread_count(scope, recipient).await
    }

    async fn mark_read(
        &self,
        scope: &Scope,
        recipient: &str,
        id: Id,
        now: std::time::SystemTime,
    ) -> PortResult<bool> {
        (**self).mark_read(scope, recipient, id, now).await
    }
}
