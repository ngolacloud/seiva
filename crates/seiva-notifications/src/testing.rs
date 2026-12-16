//! The in-memory inbox and preference store, behind the `testing` feature.
//!
//! Both enforce the **tenant scope** rather than ignoring it, because a double
//! that resolved an id without the scope would make every isolation test in a
//! product pass without the product being isolated.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use seiva_ports::{Clock, Id, PortResult, Scope};

use crate::{
    Channel, InboxQuery, NewNotification, Notification, NotificationPreferences, NotificationStore,
};

/// Keys a preference row: the tenant, the recipient, the type, the channel.
type PreferenceKey = (String, String, String, Channel);

/// An inbox that remembers, ordered newest first.
pub struct InMemoryNotificationStore<C> {
    clock: C,
    state: Arc<Mutex<Vec<Notification>>>,
    next: Arc<Mutex<u128>>,
}

impl<C: Clock> InMemoryNotificationStore<C> {
    /// A new, empty inbox reading `clock` for `created_at` and `read_at`.
    #[must_use]
    pub fn new(clock: C) -> Self {
        Self {
            clock,
            state: Arc::new(Mutex::new(Vec::new())),
            next: Arc::new(Mutex::new(1)),
        }
    }

    /// How many notifications are stored, across every tenant.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the lock.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Whether anything is stored.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the lock.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Notification>> {
        self.state
            .lock()
            .expect("the in-memory notification store is poisoned")
    }

    /// Whether a stored notification belongs to this reader.
    ///
    /// Both halves, every time: the tenant AND the recipient. Checking only the
    /// id is the bug this double exists to refuse to have.
    fn visible(notification: &Notification, scope: &Scope, recipient: &str) -> bool {
        notification.scope() == scope && notification.recipient() == recipient
    }
}

#[async_trait]
impl<C: Clock> NotificationStore for InMemoryNotificationStore<C> {
    async fn store(&self, new: NewNotification) -> PortResult<Notification> {
        if let Some(key) = new.key() {
            let existing = self
                .lock()
                .iter()
                .find(|n| {
                    n.scope() == new.scope()
                        && n.recipient() == new.recipient()
                        && n.dedupe_key() == Some(key)
                })
                .cloned();
            if let Some(existing) = existing {
                return Ok(existing);
            }
        }
        let id = {
            let mut next = self.next.lock().expect("the id counter is poisoned");
            let id = Id(next.to_be_bytes());
            *next += 1;
            id
        };
        let notification = new
            .into_notification(id, self.clock.now())
            .map_err(|e| Box::new(e) as seiva_ports::BoxError)?;
        self.lock().push(notification.clone());
        Ok(notification)
    }

    async fn list(
        &self,
        scope: &Scope,
        recipient: &str,
        query: InboxQuery,
    ) -> PortResult<Vec<Notification>> {
        let state = self.lock();
        let mut found: Vec<Notification> = state
            .iter()
            .filter(|n| Self::visible(n, scope, recipient))
            .filter(|n| !query.is_unread_only() || n.is_unread())
            .cloned()
            .collect();
        // Newest first, and the id breaks a tie: a fixed clock gives every
        // notification in a test the same `created_at`, so sorting on the
        // timestamp alone would leave the order to the sort's stability.
        found.sort_by(|a, b| {
            b.created_at()
                .cmp(&a.created_at())
                .then_with(|| b.id().0.cmp(&a.id().0))
        });
        found.truncate(query.limit());
        Ok(found)
    }

    async fn unread_count(&self, scope: &Scope, recipient: &str) -> PortResult<u64> {
        let state = self.lock();
        Ok(state
            .iter()
            .filter(|n| Self::visible(n, scope, recipient) && n.is_unread())
            .count() as u64)
    }

    async fn mark_read(
        &self,
        scope: &Scope,
        recipient: &str,
        id: Id,
        now: std::time::SystemTime,
    ) -> PortResult<bool> {
        let mut state = self.lock();
        let Some(notification) = state
            .iter_mut()
            .find(|n| n.id() == id && Self::visible(n, scope, recipient))
        else {
            return Ok(false);
        };
        Ok(notification.mark_read(now))
    }
}

/// Preference overrides that remember.
#[derive(Clone, Default)]
pub struct InMemoryPreferences {
    state: Arc<Mutex<HashMap<PreferenceKey, bool>>>,
}

impl InMemoryPreferences {
    /// No overrides at all, so every decision falls to the product's defaults.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many overrides are stored.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the lock.
    #[must_use]
    pub fn len(&self) -> usize {
        self.state
            .lock()
            .expect("the in-memory preferences are poisoned")
            .len()
    }

    /// Whether there are no overrides.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the lock.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn key(scope: &Scope, recipient: &str, kind: &str, channel: Channel) -> PreferenceKey {
        let tenant = scope
            .tenant_id()
            .map_or_else(|| "*global*".to_owned(), |t| t.as_str().to_owned());
        (tenant, recipient.to_owned(), kind.to_owned(), channel)
    }
}

#[async_trait]
impl NotificationPreferences for InMemoryPreferences {
    async fn override_for(
        &self,
        scope: &Scope,
        recipient: &str,
        kind: &str,
        channel: Channel,
    ) -> PortResult<Option<bool>> {
        let state = self
            .state
            .lock()
            .expect("the in-memory preferences are poisoned");
        Ok(state
            .get(&Self::key(scope, recipient, kind, channel))
            .copied())
    }

    async fn set_override(
        &self,
        scope: &Scope,
        recipient: &str,
        kind: &str,
        channel: Channel,
        enabled: Option<bool>,
    ) -> PortResult<()> {
        let mut state = self
            .state
            .lock()
            .expect("the in-memory preferences are poisoned");
        let key = Self::key(scope, recipient, kind, channel);
        match enabled {
            Some(value) => {
                state.insert(key, value);
            }
            None => {
                state.remove(&key);
            }
        }
        Ok(())
    }
}

/// Preferences whose every read fails, so the fail-closed claim can be proved.
#[derive(Clone, Default)]
pub struct FailingPreferences;

#[async_trait]
impl NotificationPreferences for FailingPreferences {
    async fn override_for(
        &self,
        _scope: &Scope,
        _recipient: &str,
        _kind: &str,
        _channel: Channel,
    ) -> PortResult<Option<bool>> {
        Err("the preference store is down".into())
    }

    async fn set_override(
        &self,
        _scope: &Scope,
        _recipient: &str,
        _kind: &str,
        _channel: Channel,
        _enabled: Option<bool>,
    ) -> PortResult<()> {
        Err("the preference store is down".into())
    }
}
