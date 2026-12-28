//! What a refresh token was granted to (ADR 0038).
//!
//! ADR 0035's store keeps the session: its subject, its expiries and its reuse detection. It
//! knows no client and no scopes, so they are here, keyed on the family of the session.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::SystemTime;

use async_trait::async_trait;
use seiva_core::ports::{Id, PortResult, RefreshTokenRecord, RefreshTokenStore};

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

/// A [`RefreshTokenStore`] that the application's own login may share.
///
/// Its digests are other digests. Without that, a client could present its token where the
/// application refreshes a login, and get everything the person may do instead of its scopes.
#[cfg_attr(not(feature = "oauth-server"), allow(dead_code))]
pub(crate) struct OwnDigests(pub(crate) Arc<dyn RefreshTokenStore>);

fn own(token_hash: &str) -> String {
    crate::oauth::digest(&format!("seiva-oauth-refresh:{token_hash}"))
}

fn owned(record: &RefreshTokenRecord) -> RefreshTokenRecord {
    RefreshTokenRecord {
        token_hash: own(&record.token_hash),
        ..record.clone()
    }
}

#[async_trait]
impl RefreshTokenStore for OwnDigests {
    async fn insert(&self, record: &RefreshTokenRecord) -> PortResult<()> {
        self.0.insert(&owned(record)).await
    }
    async fn find_by_hash(&self, token_hash: &str) -> PortResult<Option<RefreshTokenRecord>> {
        self.0.find_by_hash(&own(token_hash)).await
    }
    async fn rotate(&self, id: Id, successor: &RefreshTokenRecord) -> PortResult<bool> {
        self.0.rotate(id, &owned(successor)).await
    }
    async fn replace_unused(
        &self,
        id: Id,
        replacement: &RefreshTokenRecord,
        not_before: SystemTime,
    ) -> PortResult<bool> {
        let replacement = owned(replacement);
        self.0.replace_unused(id, &replacement, not_before).await
    }
    async fn revoke_family(&self, family_id: Id) -> PortResult<u64> {
        self.0.revoke_family(family_id).await
    }
    async fn revoke_all_for_subject(&self, subject: &str) -> PortResult<u64> {
        self.0.revoke_all_for_subject(subject).await
    }
}
