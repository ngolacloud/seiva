//! Multi-channel notifications as a framework primitive (ADR 0042).
//!
//! The thing this exists for is the user who is **not** connected. Realtime
//! (ADR 0031) delivers to a socket that is open right now; a notification is
//! stored, survives the session, and is routed to whatever channels the user
//! actually wants.
//!
//! Four pieces:
//!
//! 1. [`Notification`] and [`NotificationStore`] — the tenant-scoped inbox:
//!    list, unread count, mark-read. Every method takes a [`Scope`] and a
//!    backend must apply it; `mark_read` on another tenant's id returns the same
//!    "nothing to mark" a missing id does, so the refusal is not an oracle.
//! 2. [`NotificationPreferences`] and [`ChannelDefaults`] — per user, per type,
//!    per channel. The defaults are the product's policy; the resolution is
//!    [`resolve_channels`], in one place, so two backends cannot disagree about
//!    what "no row" means.
//! 3. [`fan_out`] — store once, then enqueue one job per opted-in channel on the
//!    ADR 0034 queue. The producer's transaction never waits on a push service.
//! 4. The **email channel** (`email` feature), over `seiva-mail` (ADR 0041): a
//!    [`JobHandler`](seiva::jobs::JobHandler) that loads the notification and
//!    enqueues a message the product's own `MailRenderer` rendered. (Behind the
//!    feature, so this is not a link: with `email` off the item does not exist.)
//!
//! # What this slice is not
//!
//! **There is no Web Push adapter.** RFC 8291 `aes128gcm` payload encryption and
//! RFC 8292 VAPID are security-critical and get their own slice, with the RFCs'
//! own test vectors; so is the `PushSubscriptionStore` and the `410 Gone` purge.
//! Until then [`SupportedChannels`] has no `web_push`, and [`fan_out`] **refuses**
//! a Web Push delivery rather than skipping it — a product that turned Web Push
//! on, saw every preference say yes and had nothing enqueued would have no way to
//! notice. There is also no in-app publish onto a realtime `Topic` yet: storing
//! covers the offline reader, and the live one is the next slice.
//!
//! # Example
//!
//! ```
//! # #[cfg(all(feature = "testing", feature = "email"))] {
//! use seiva_notifications::{Channel, ChannelDefaults, NewNotification};
//! use seiva_core::ports::Scope;
//!
//! let defaults = ChannelDefaults::new([Channel::InApp, Channel::Email]);
//! assert!(defaults.allows(Channel::Email));
//! // Nobody is mailed by accident: the conservative default is in-app only.
//! assert!(!ChannelDefaults::default().allows(Channel::Email));
//!
//! let new = NewNotification::new(
//!     Scope::tenant("acme").expect("a valid tenant"),
//!     "user-7",
//!     "invitation.accepted",
//! )
//! .subject("Ana accepted your invitation");
//! assert_eq!(new.kind(), "invitation.accepted");
//! # }
//! ```

#![forbid(unsafe_code)]
#![warn(clippy::pedantic)]

mod fanout;
mod live;
mod notification;
mod preferences;

#[cfg(feature = "email")]
mod email;

#[cfg(feature = "testing")]
pub mod testing;

#[cfg(feature = "email")]
pub use email::{EmailChannel, MailRenderer};
pub use fanout::{
    fan_out, fan_out_live, DeliveryJob, FanoutReport, SupportedChannels, DELIVERY_JOB_KIND,
};
#[cfg(feature = "realtime")]
pub use live::HubPublisher;
pub use live::{inbox_topic, InAppPublisher, LiveNotice, NoLivePush, INBOX_TOPIC_PREFIX};
pub use notification::{
    Channel, InboxQuery, NewNotification, Notification, NotificationError, NotificationResult,
    NotificationStore, MAX_PAGE,
};
pub use preferences::{resolve_channels, ChannelDefaults, NotificationPreferences};

#[doc(no_inline)]
pub use seiva_core::ports::Scope;
