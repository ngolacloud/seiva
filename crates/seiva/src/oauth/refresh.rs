//! What a refresh token was granted to (ADR 0038).
//!
//! ADR 0035's store keeps the session: its subject, its expiries and its reuse detection. It
//! knows no client and no scopes, so they are here, keyed on the family of the session.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::SystemTime;

use async_trait::async_trait;
use seiva_core::ports::{Id, PortResult};

/// The client and the scopes of one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshGrant {
    /// The session, as the refresh token store calls it.
    pub family_id: Id,
    /// The only client that may present its tokens.
    pub client_id: String,
    /// What the person approved. A refresh may ask for less, never for more.
    pub scopes: BTreeSet<String>,
    /// The digest of the authorization code that opened the session: a second use of the code
    /// ends it.
    pub code_hash: String,
    /// When the session ends, however often it is refreshed.
    pub expires_at: SystemTime,
}

/// Where the grants live.
#[async_trait]
pub trait RefreshGrantStore: Send + Sync {
    /// Persists the grant of a new session.
    async fn insert(&self, grant: &RefreshGrant) -> PortResult<()>;

    /// The grant of a session. `None` for a session that OAuth did not open.
    async fn find(&self, family_id: Id) -> PortResult<Option<RefreshGrant>>;

    /// The grant that the code with this digest opened.
    async fn find_by_code(&self, code_hash: &str) -> PortResult<Option<RefreshGrant>>;
}

#[async_trait]
impl<T: RefreshGrantStore + ?Sized> RefreshGrantStore for Arc<T> {
    async fn insert(&self, grant: &RefreshGrant) -> PortResult<()> {
        (**self).insert(grant).await
    }
    async fn find(&self, family_id: Id) -> PortResult<Option<RefreshGrant>> {
        (**self).find(family_id).await
    }
    async fn find_by_code(&self, code_hash: &str) -> PortResult<Option<RefreshGrant>> {
        (**self).find_by_code(code_hash).await
    }
}
