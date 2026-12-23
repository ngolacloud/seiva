//! In-memory doubles of the two stores (feature `testing`): one process, nothing
//! durable. A multi-pod deployment needs a shared [`ChallengeStore`].

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use seiva_core::ports::BoxError;
use uuid::Uuid;

use crate::{counter_of, ChallengeStore, CredentialStore, StoredCredential};

/// A [`ChallengeStore`] in a map; an entry older than its TTL is gone.
#[derive(Default)]
pub struct InMemoryChallengeStore {
    entries: Mutex<HashMap<String, (Vec<u8>, Instant)>>,
}

impl InMemoryChallengeStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many ceremonies it holds (expired ones included until taken).
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.lock().expect("lock").len()
    }

    /// Whether it holds none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[async_trait]
impl ChallengeStore for InMemoryChallengeStore {
    async fn put(&self, ceremony: &str, state: Vec<u8>, ttl: Duration) -> Result<(), BoxError> {
        let deadline = Instant::now() + ttl;
        self.entries
            .lock()
            .expect("lock")
            .insert(ceremony.to_owned(), (state, deadline));
        Ok(())
    }

    async fn take(&self, ceremony: &str) -> Result<Option<Vec<u8>>, BoxError> {
        let entry = self.entries.lock().expect("lock").remove(ceremony);
        Ok(entry.and_then(|(state, deadline)| (Instant::now() <= deadline).then_some(state)))
    }
}

/// A [`CredentialStore`] in a map keyed by credential id.
#[derive(Default)]
pub struct InMemoryCredentialStore {
    credentials: Mutex<HashMap<String, StoredCredential>>,
}

impl InMemoryCredentialStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl CredentialStore for InMemoryCredentialStore {
    async fn of_subject(&self, subject: Uuid) -> Result<Vec<StoredCredential>, BoxError> {
        let mut found: Vec<StoredCredential> = self
            .credentials
            .lock()
            .expect("lock")
            .values()
            .filter(|c| c.subject == subject)
            .cloned()
            .collect();
        found.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(found)
    }

    async fn insert(&self, credential: &StoredCredential) -> Result<(), BoxError> {
        let mut all = self.credentials.lock().expect("lock");
        if all.contains_key(&credential.id) {
            return Err("this passkey is already registered".into());
        }
        all.insert(credential.id.clone(), credential.clone());
        Ok(())
    }

    async fn update(&self, credential: &StoredCredential) -> Result<(), BoxError> {
        let mut all = self.credentials.lock().expect("lock");
        match all.get_mut(&credential.id) {
            Some(kept) if kept.subject == credential.subject => {
                // The same fence the durable store holds, so a product that
                // tested against this double meets no surprise in production:
                // state no newer than what is kept is accepted and ignored, and
                // the kept signature counter never goes backwards.
                if counter_of(&kept.passkey)? <= counter_of(&credential.passkey)? {
                    *kept = credential.clone();
                }
                Ok(())
            }
            _ => Err("no such passkey to update".into()),
        }
    }

    async fn remove(&self, subject: Uuid, id: &str) -> Result<bool, BoxError> {
        let mut all = self.credentials.lock().expect("lock");
        if all.get(id).is_some_and(|c| c.subject == subject) {
            all.remove(id);
            return Ok(true);
        }
        Ok(false)
    }
}
