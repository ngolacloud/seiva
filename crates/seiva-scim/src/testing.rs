//! An in-memory [`DirectorySink`], behind the `testing` feature.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use seiva_ports::{Id, PortResult};

use crate::{DirectorySink, ScimGroup, ScimUser, SyncOutcome};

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
