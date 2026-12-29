//! The sessions of OAuth in a store that the application also uses.

use std::sync::Arc;
use std::time::SystemTime;

use async_trait::async_trait;
use seiva_core::ports::{Id, PortResult, RefreshTokenRecord, RefreshTokenStore};

/// A [`RefreshTokenStore`] that the application's own login may share.
///
/// Its digests are other digests. Without that, a client could present its token where the
/// application refreshes a login, and get everything the person may do instead of its scopes.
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
