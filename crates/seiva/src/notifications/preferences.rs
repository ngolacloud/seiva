//! Preferences: per user, per type, per channel.
//!
//! ADR 0042 puts the *defaults* with the product and the *mechanism* here. The
//! fan-out consults this before enqueuing, and an unsubscribed channel is simply
//! not enqueued — there is no "enqueue and let the channel drop it", because a
//! job that exists is a job that can be retried.

use async_trait::async_trait;
use seiva_core::ports::{PortResult, Scope};

use crate::notifications::Channel;

/// Which channels a product uses when a user has expressed no preference.
///
/// Policy the product keeps: the framework cannot know whether a "mentioned you"
/// should mail by default. What it can do is make the default **explicit**, so a
/// channel is never on by accident.
#[derive(Clone, Debug)]
pub struct ChannelDefaults {
    enabled: Vec<Channel>,
}

impl ChannelDefaults {
    /// The channels on by default for every type with no override.
    #[must_use]
    pub fn new(enabled: impl IntoIterator<Item = Channel>) -> Self {
        let mut enabled: Vec<Channel> = enabled.into_iter().collect();
        enabled.sort_unstable();
        enabled.dedup();
        Self { enabled }
    }

    /// In-app only: the conservative default, and the one a product gets if it
    /// says nothing. Nobody is mailed by accident.
    #[must_use]
    pub fn in_app_only() -> Self {
        Self::new([Channel::InApp])
    }

    /// Whether `channel` is on by default.
    #[must_use]
    pub fn allows(&self, channel: Channel) -> bool {
        self.enabled.contains(&channel)
    }

    /// The channels, in a stable order.
    #[must_use]
    pub fn channels(&self) -> &[Channel] {
        &self.enabled
    }
}

impl Default for ChannelDefaults {
    fn default() -> Self {
        Self::in_app_only()
    }
}

/// A user's stored overrides.
///
/// **Returns an override or nothing, never a decision.** Resolving an absent
/// override against the product's defaults is [`resolve_channels`]'s job, in one
/// place, so two backends cannot disagree about what "no row" means.
#[async_trait]
pub trait NotificationPreferences: Send + Sync {
    /// Whether `recipient` has overridden `channel` for `kind` within `scope`.
    ///
    /// # Errors
    ///
    /// The backend's failure.
    async fn override_for(
        &self,
        scope: &Scope,
        recipient: &str,
        kind: &str,
        channel: Channel,
    ) -> PortResult<Option<bool>>;

    /// Sets or clears an override.
    ///
    /// # Errors
    ///
    /// The backend's failure.
    async fn set_override(
        &self,
        scope: &Scope,
        recipient: &str,
        kind: &str,
        channel: Channel,
        enabled: Option<bool>,
    ) -> PortResult<()>;
}

/// The channels a notification should actually go out on.
///
/// The resolution order, and the reason for each step:
///
/// 1. **A user's explicit override wins**, in either direction. An unsubscribe
///    that a new product default could silently undo is not an unsubscribe.
/// 2. Otherwise the product's default for the type decides.
/// 3. [`Channel::InApp`] is **always** included, override or not: the inbox is
///    where a notification is stored, and "do not store it" is not a preference,
///    it is deletion. A user who wants no mail still has an inbox.
///
/// # Errors
///
/// The preference backend's failure. Note this does **not** fail open: a
/// fan-out whose preference lookup fails returns the error rather than mailing
/// everybody, because a transient store failure must not become a send to a
/// user who unsubscribed.
pub async fn resolve_channels(
    preferences: &dyn NotificationPreferences,
    defaults: &ChannelDefaults,
    scope: &Scope,
    recipient: &str,
    kind: &str,
) -> PortResult<Vec<Channel>> {
    let mut resolved = Vec::new();
    for &channel in Channel::all() {
        if channel == Channel::InApp {
            resolved.push(channel);
            continue;
        }
        let allowed = match preferences
            .override_for(scope, recipient, kind, channel)
            .await?
        {
            Some(explicit) => explicit,
            None => defaults.allows(channel),
        };
        if allowed {
            resolved.push(channel);
        }
    }
    Ok(resolved)
}
