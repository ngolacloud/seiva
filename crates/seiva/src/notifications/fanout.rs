//! The fan-out: one domain event becomes one stored notification and one job per
//! opted-in channel.
//!
//! ADR 0042: "Producers stay ignorant of channels." The producer publishes an
//! event; a product-registered mapper turns it into a [`NewNotification`]; this
//! stores it, consults the preferences, and enqueues. Nothing in the producer's
//! transaction waits on a push service.

use crate::jobs::{JobQueue, NewJob};
use seiva_core::ports::{Id, Scope};
use serde::{Deserialize, Serialize};

use crate::notifications::{
    resolve_channels, Channel, ChannelDefaults, InAppPublisher, NewNotification, NoLivePush,
    Notification, NotificationError, NotificationPreferences, NotificationResult,
    NotificationStore,
};

/// The job kind one channel delivery is dispatched by.
///
/// One kind for every channel, with the channel inside the payload, so a product
/// registers one handler and a new channel is not a new kind nobody claims.
pub const DELIVERY_JOB_KIND: &str = "seiva.notifications.deliver";

/// What a delivery job carries.
///
/// The notification's **id**, not its contents: the inbox is the record, and a
/// payload that duplicated the body would be a second copy to keep in step. A
/// handler loads it from the store, under the same scope.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeliveryJob {
    /// Which stored notification to deliver.
    #[serde(with = "id_hex")]
    pub notification: Id,
    /// Which route to deliver it on.
    pub channel: Channel,
    /// Who it is for, so a handler reads the inbox without a second lookup.
    pub recipient: String,
}

/// What one fan-out did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FanoutReport {
    /// The notification that was stored.
    pub notification: Id,
    /// The channels a job was enqueued for, excluding [`Channel::InApp`], which
    /// the store itself satisfies.
    pub enqueued: Vec<Channel>,
    /// The channels a preference turned off.
    pub skipped: Vec<Channel>,
}

/// Stores a notification and enqueues one job per opted-in channel.
///
/// [`Channel::InApp`] is **never** enqueued: storing it *is* delivering it, and a
/// job that re-delivered it would show the user a duplicate.
///
/// # Errors
///
/// - [`NotificationError::MissingKind`] / [`NotificationError::MissingRecipient`]
///   from the store's own validation.
/// - [`NotificationError::UnsupportedChannel`] when a resolved channel has no
///   adapter composed — see [`SupportedChannels`]. The notification is **already
///   stored** at that point, so the user still sees it in the inbox; what the
///   error prevents is a product believing a channel it never wired is working.
/// - [`NotificationError::Backend`] from the store or the queue.
pub async fn fan_out(
    store: &dyn NotificationStore,
    preferences: &dyn NotificationPreferences,
    queue: &dyn JobQueue,
    defaults: &ChannelDefaults,
    supported: SupportedChannels,
    new: NewNotification,
) -> NotificationResult<FanoutReport> {
    fan_out_live(
        store,
        preferences,
        queue,
        &NoLivePush,
        defaults,
        supported,
        new,
    )
    .await
}

/// Stores a notification, enqueues one job per opted-in channel, and **pushes a
/// live notice** to whoever has the recipient's inbox open.
///
/// The same code path as [`fan_out`], which composes a [`NoLivePush`]: a route
/// nobody exercises is a route nobody has tested.
///
/// The push happens **last**, after the store and after every channel job is on
/// the queue. That order is the whole of its failure story: the inbox already
/// has the notification and email is already enqueued, so a realtime hub that
/// refuses costs a reader the *arrival*, never the notification. The error is
/// still returned rather than swallowed, for the reason the fan-out refuses an
/// unsupported channel: a product that wired a hub and reaches no socket would
/// otherwise believe its pages were live.
///
/// # Errors
///
/// Everything [`fan_out`] returns, plus whatever the publisher refused —
/// [`NotificationError::UnscopedHub`] when a tenant's notice met a hub that does
/// not file topics by tenant.
pub async fn fan_out_live(
    store: &dyn NotificationStore,
    preferences: &dyn NotificationPreferences,
    queue: &dyn JobQueue,
    publisher: &dyn InAppPublisher,
    defaults: &ChannelDefaults,
    supported: SupportedChannels,
    new: NewNotification,
) -> NotificationResult<FanoutReport> {
    let scope: Scope = new.scope().clone();
    let recipient = new.recipient().to_owned();
    let kind = new.kind().to_owned();

    let stored: Notification = store.store(new).await?;
    let resolved = resolve_channels(preferences, defaults, &scope, &recipient, &kind).await?;

    let mut enqueued = Vec::new();
    let mut skipped: Vec<Channel> = Channel::all()
        .iter()
        .copied()
        .filter(|c| *c != Channel::InApp && !resolved.contains(c))
        .collect();
    skipped.sort_unstable();

    for channel in resolved {
        if channel == Channel::InApp {
            continue;
        }
        if !supported.contains(channel) {
            return Err(NotificationError::UnsupportedChannel(channel));
        }
        let payload = DeliveryJob {
            notification: stored.id(),
            channel,
            recipient: recipient.clone(),
        };
        let bytes =
            serde_json::to_vec(&payload).map_err(|e| NotificationError::Backend(Box::new(e)))?;
        // The key makes the fan-out safe to replay — but only because the
        // notification's id is itself stable across a replay, which is what
        // `NewNotification::dedupe_key` buys: the store returns the FIRST
        // notification, so the second fan-out keys on the same id and the queue
        // reports a duplicate. Without a dedupe key the second fan-out stores a
        // second notification, gets a second id, and enqueues a second job —
        // correctly, because without a key nothing says the two are the same
        // event.
        let job = NewJob::new(DELIVERY_JOB_KIND, bytes, scope.clone()).idempotency_key(format!(
            "{:?}:{}",
            stored.id(),
            channel
        ));
        queue
            .enqueue(job)
            .await
            .map_err(|e| NotificationError::Backend(Box::new(e)))?;
        enqueued.push(channel);
    }

    publisher.publish(&stored).await?;

    Ok(FanoutReport {
        notification: stored.id(),
        enqueued,
        skipped,
    })
}

/// Which channels the composition root actually wired an adapter for.
///
/// This exists so a channel without an adapter **fails loudly**. The alternative
/// — skipping it — is the failure mode that is impossible to notice: a product
/// turns Web Push on for its users, every preference says yes, no job is ever
/// enqueued, and nothing anywhere says so.
#[derive(Clone, Copy, Debug, Default)]
pub struct SupportedChannels {
    web_push: bool,
    email: bool,
}

impl SupportedChannels {
    /// Nothing but the inbox.
    #[must_use]
    pub const fn in_app_only() -> Self {
        Self {
            web_push: false,
            email: false,
        }
    }

    /// Declares an email adapter composed.
    #[must_use]
    pub const fn with_email(mut self) -> Self {
        self.email = true;
        self
    }

    /// Declares a Web Push adapter composed.
    ///
    /// There is no such adapter in this module yet (RFC 8291 encryption and
    /// RFC 8292 VAPID are a later slice); this exists so a product that writes
    /// its own can declare it.
    #[must_use]
    pub const fn with_web_push(mut self) -> Self {
        self.web_push = true;
        self
    }

    /// Whether `channel` has an adapter.
    #[must_use]
    pub const fn contains(self, channel: Channel) -> bool {
        match channel {
            Channel::InApp => true,
            Channel::WebPush => self.web_push,
            Channel::Email => self.email,
        }
    }
}

/// `seiva_core::ports::Id` on the wire, as lowercase hex.
///
/// `Id` carries no serde impl, and the two obvious workarounds are both worse:
/// a `[u8; 16]` renders as sixteen numbers, and a second id type would be a
/// second id type. Hex is what `Id`'s own `Debug` prints, so a dead-lettered
/// payload can be grepped for the id an operator is holding.
pub(crate) mod id_hex {
    use seiva_core::ports::Id;
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serializer};

    /// Writes the sixteen bytes as thirty-two hex digits.
    pub fn serialize<S: Serializer>(id: &Id, serializer: S) -> Result<S::Ok, S::Error> {
        let mut text = String::with_capacity(32);
        for byte in id.0 {
            use std::fmt::Write as _;
            // Cannot fail: writing to a String.
            let _ = write!(text, "{byte:02x}");
        }
        serializer.serialize_str(&text)
    }

    /// Reads them back, refusing anything that is not exactly thirty-two hex
    /// digits rather than silently zero-filling a short id.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Id, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text.len() != 32 {
            return Err(D::Error::custom(format!(
                "an id is 32 hex digits, not {}",
                text.len()
            )));
        }
        let mut bytes = [0_u8; 16];
        for (i, byte) in bytes.iter_mut().enumerate() {
            let pair = text
                .get(i * 2..i * 2 + 2)
                .ok_or_else(|| D::Error::custom("an id is 32 ASCII hex digits"))?;
            *byte = u8::from_str_radix(pair, 16).map_err(D::Error::custom)?;
        }
        Ok(Id(bytes))
    }
}
