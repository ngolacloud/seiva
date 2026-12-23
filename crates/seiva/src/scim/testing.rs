//! An in-memory [`DirectorySink`], behind the `testing` feature.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use seiva_core::ports::{Id, PortResult};

use crate::scim::query::{paginate, ListQuery, ListResponse};
use crate::scim::{DirectorySink, ScimGroup, ScimUser, SyncOutcome};

/// A [`DirectorySink`] that keeps resources in a map.
///
/// It honours the port's three obligations so a test over it means something: it
/// keys on the derived [`Id`], it compares before writing so an unchanged
/// re-push reports [`SyncOutcome::Unchanged`], and `set_user_active(_, false)`
/// flips the flag instead of removing the entry.
#[derive(Clone, Default)]
pub struct InMemoryDirectorySink {
    users: Arc<Mutex<BTreeMap<[u8; 16], ScimUser>>>,
    groups: Arc<Mutex<BTreeMap<[u8; 16], ScimGroup>>>,
    writes: Arc<Mutex<u64>>,
}

impl InMemoryDirectorySink {
    /// A new, empty directory.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many users it holds, deactivated ones included.
    #[must_use]
    pub fn user_count(&self) -> usize {
        self.users.lock().expect("directory poisoned").len()
    }

    /// How many groups it holds.
    #[must_use]
    pub fn group_count(&self) -> usize {
        self.groups.lock().expect("directory poisoned").len()
    }

    /// How many times a write actually changed something — the number an
    /// hourly directory sync must not grow.
    #[must_use]
    pub fn writes(&self) -> u64 {
        *self.writes.lock().expect("directory poisoned")
    }

    fn record_write(&self, outcome: SyncOutcome) -> SyncOutcome {
        if outcome.changed() {
            *self.writes.lock().expect("directory poisoned") += 1;
        }
        outcome
    }
}

#[async_trait]
impl DirectorySink for InMemoryDirectorySink {
    async fn upsert_user(&self, user: &ScimUser) -> PortResult<SyncOutcome> {
        let mut users = self.users.lock().expect("directory poisoned");
        let outcome = match users.get(&user.id().0) {
            Some(existing) if existing == user => SyncOutcome::Unchanged,
            Some(_) => SyncOutcome::Updated,
            None => SyncOutcome::Created,
        };
        if outcome.changed() {
            users.insert(user.id().0, user.clone());
        }
        drop(users);
        Ok(self.record_write(outcome))
    }

    async fn upsert_group(&self, group: &ScimGroup) -> PortResult<SyncOutcome> {
        let mut groups = self.groups.lock().expect("directory poisoned");
        let outcome = match groups.get(&group.id().0) {
            Some(existing) if existing == group => SyncOutcome::Unchanged,
            Some(_) => SyncOutcome::Updated,
            None => SyncOutcome::Created,
        };
        if outcome.changed() {
            groups.insert(group.id().0, group.clone());
        }
        drop(groups);
        Ok(self.record_write(outcome))
    }

    async fn set_user_active(&self, id: Id, active: bool) -> PortResult<SyncOutcome> {
        let mut users = self.users.lock().expect("directory poisoned");
        let Some(user) = users.get_mut(&id.0) else {
            return Err("no such user in the directory".into());
        };
        let outcome = if user.active == active {
            SyncOutcome::Unchanged
        } else {
            user.active = active;
            SyncOutcome::Updated
        };
        drop(users);
        Ok(self.record_write(outcome))
    }

    async fn find_user(&self, id: Id) -> PortResult<Option<ScimUser>> {
        Ok(self
            .users
            .lock()
            .expect("directory poisoned")
            .get(&id.0)
            .cloned())
    }

    async fn find_group(&self, id: Id) -> PortResult<Option<ScimGroup>> {
        Ok(self
            .groups
            .lock()
            .expect("directory poisoned")
            .get(&id.0)
            .cloned())
    }
}

impl InMemoryDirectorySink {
    /// The users of `tenant` that `query` matches, as one page.
    ///
    /// **`tenant` is not optional thinking.** A directory holds every
    /// organisation's users in one map, and a list that ignores the tenant hands
    /// one customer's provisioning token the whole table — a filter on
    /// `userName` becomes an oracle that answers "is this person a customer of
    /// yours" for any address. ADR 0019's fail-closed rule applies to the read
    /// side exactly as it does to the write side, so the scope is an argument
    /// here rather than something a caller may forget. `None` means the
    /// single-tenant deployment, and matches only resources that carry no
    /// tenant.
    ///
    /// The order is by derived id, which is stable: paging through a directory
    /// cannot show the same person twice or skip one, the way ordering by a
    /// mutable attribute would.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the lock.
    #[must_use]
    pub fn list_users(&self, tenant: Option<&str>, query: &ListQuery) -> ListResponse<ScimUser> {
        let users = self.users.lock().expect("directory poisoned");
        let matching: Vec<ScimUser> = users
            .values()
            .filter(|user| user.tenant.as_deref() == tenant)
            .filter(|user| query.filter().is_none_or(|f| f.matches_user(user)))
            .cloned()
            .collect();
        paginate(&matching, query)
    }

    /// The groups of `tenant` that `query` matches, as one page. The same scope
    /// rule as [`list_users`](Self::list_users).
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the lock.
    #[must_use]
    pub fn list_groups(&self, tenant: Option<&str>, query: &ListQuery) -> ListResponse<ScimGroup> {
        let groups = self.groups.lock().expect("directory poisoned");
        let matching: Vec<ScimGroup> = groups
            .values()
            .filter(|group| group.tenant.as_deref() == tenant)
            .filter(|group| query.filter().is_none_or(|f| f.matches_group(group)))
            .cloned()
            .collect();
        paginate(&matching, query)
    }
}
