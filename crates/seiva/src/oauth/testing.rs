//! In-memory doubles, behind the `testing` feature.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use seiva_core::ports::{Id, PortResult};

use crate::oauth::{
    AuthorizationCodeRecord, AuthorizationCodeStore, Client, ClientStore, RefreshGrant,
    RefreshGrantStore,
};

/// An in-memory [`ClientStore`].
#[derive(Clone, Default)]
pub struct InMemoryClientStore {
    clients: Arc<Mutex<BTreeMap<String, Client>>>,
}

impl InMemoryClientStore {
    /// A new, empty registry. With no client registered it refuses every
    /// request, which is the right default for an authorization server.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a client.
    #[must_use]
    pub fn with(self, client: Client) -> Self {
        self.clients
            .lock()
            .expect("client store poisoned")
            .insert(client.client_id.clone(), client);
        self
    }
}

#[async_trait]
impl ClientStore for InMemoryClientStore {
    async fn find(&self, client_id: &str) -> PortResult<Option<Client>> {
        Ok(self
            .clients
            .lock()
            .expect("client store poisoned")
            .get(client_id)
            .cloned())
    }
}

/// An in-memory [`AuthorizationCodeStore`].
///
/// `mark_redeemed` takes the lock for the whole read-modify-write, so two
/// concurrent redemptions of one live code cannot both succeed — the property
/// the port's documentation demands of an adapter, held here by the mutex rather
/// than by a conditional `UPDATE`.
#[derive(Clone, Default)]
pub struct InMemoryCodeStore {
    codes: Arc<Mutex<Vec<AuthorizationCodeRecord>>>,
}

impl InMemoryCodeStore {
    /// A new, empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many codes it holds, spent ones included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.codes.lock().expect("code store poisoned").len()
    }

    /// Whether it holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A copy of every record, for assertions a test cannot make through the
    /// port — that the plaintext code never reached the store, for instance.
    #[must_use]
    pub fn records(&self) -> Vec<AuthorizationCodeRecord> {
        self.codes.lock().expect("code store poisoned").clone()
    }
}

#[async_trait]
impl AuthorizationCodeStore for InMemoryCodeStore {
    async fn insert(&self, record: &AuthorizationCodeRecord) -> PortResult<()> {
        let mut codes = self.codes.lock().expect("code store poisoned");
        if codes.iter().any(|c| c.code_hash == record.code_hash) {
            return Err("authorization code hash already present".into());
        }
        codes.push(record.clone());
        Ok(())
    }

    async fn find_by_hash(&self, code_hash: &str) -> PortResult<Option<AuthorizationCodeRecord>> {
        Ok(self
            .codes
            .lock()
            .expect("code store poisoned")
            .iter()
            .find(|c| c.code_hash == code_hash)
            .cloned())
    }

    async fn mark_redeemed(&self, id: Id) -> PortResult<bool> {
        let mut codes = self.codes.lock().expect("code store poisoned");
        let Some(record) = codes.iter_mut().find(|c| c.id == id) else {
            return Err("no such authorization code".into());
        };
        if record.redeemed {
            return Ok(false);
        }
        record.redeemed = true;
        Ok(true)
    }
}

/// An in-memory [`RefreshGrantStore`].
#[derive(Clone, Default)]
pub struct InMemoryRefreshGrantStore {
    grants: Arc<Mutex<Vec<RefreshGrant>>>,
}

impl InMemoryRefreshGrantStore {
    fn first(&self, wanted: impl Fn(&RefreshGrant) -> bool) -> Option<RefreshGrant> {
        let grants = self.grants.lock().expect("grant store poisoned");
        grants.iter().find(|grant| wanted(grant)).cloned()
    }
}

#[async_trait]
impl RefreshGrantStore for InMemoryRefreshGrantStore {
    async fn insert(&self, grant: &RefreshGrant) -> PortResult<()> {
        let mut grants = self.grants.lock().expect("grant store poisoned");
        grants.push(grant.clone());
        Ok(())
    }
    async fn find(&self, family_id: Id) -> PortResult<Option<RefreshGrant>> {
        Ok(self.first(|grant| grant.family_id == family_id))
    }
    async fn find_by_code(&self, code_hash: &str) -> PortResult<Option<RefreshGrant>> {
        Ok(self.first(|grant| grant.code_hash == code_hash))
    }
}
