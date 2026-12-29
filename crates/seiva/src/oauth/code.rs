//! The single-use authorization code (ADR 0038).

use std::collections::BTreeSet;
use std::time::SystemTime;

use async_trait::async_trait;
use seiva_core::ports::{Id, PortResult};

use crate::oauth::PkceChallenge;

/// An authorization code as the store holds it.
///
/// The code itself is never here: the record carries `code_hash`, the
/// lowercase-hex SHA-256 of the code the client received. A dump of this table
/// therefore hands an attacker nothing redeemable.
///
/// Everything the token endpoint must re-check is bound into the record at issue
/// time — the client, the redirect URI and the PKCE challenge — so the exchange
/// cannot be replayed by a different client, to a different URI, or without the
/// verifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizationCodeRecord {
    /// This code's own identifier.
    pub id: Id,
    /// Lowercase-hex SHA-256 of the code. The indexed lookup column.
    pub code_hash: String,
    /// The client the code was issued to.
    pub client_id: String,
    /// The exact redirect URI the code was issued for.
    pub redirect_uri: String,
    /// The PKCE challenge the verifier must match.
    pub challenge: PkceChallenge,
    /// The person who approved the request.
    pub subject: String,
    /// The tenant the session is scoped to, if any.
    pub tenant: Option<String>,
    /// The scopes actually granted — the subset the client asked for **and** was
    /// registered for, never more.
    pub scopes: BTreeSet<String>,
    /// The OIDC `nonce`, carried through to the id token (ADR 0040).
    pub nonce: Option<String>,
    /// When the code was issued.
    pub issued_at: SystemTime,
    /// When the code stops being redeemable. Short by design.
    pub expires_at: SystemTime,
    /// Set by the redemption that spent it. A second attempt is reuse.
    pub redeemed: bool,
}

/// Where authorization codes live.
#[async_trait]
pub trait AuthorizationCodeStore: Send + Sync {
    /// Persist a freshly issued code.
    async fn insert(&self, record: &AuthorizationCodeRecord) -> PortResult<()>;

    /// Find the record whose code hashes to `code_hash`, spent or not.
    ///
    /// The record is returned even when `redeemed` is true: the caller needs to
    /// see a spent code in order to report the reuse, and a store that hid it
    /// would turn a leak into an ordinary "unknown code".
    async fn find_by_hash(&self, code_hash: &str) -> PortResult<Option<AuthorizationCodeRecord>>;

    /// Mark `id` as spent.
    ///
    /// This is the step that makes a code single-use, so an implementation must
    /// apply it atomically against a concurrent `find_by_hash`: two token
    /// requests presenting the same live code must not both see it live. In SQL
    /// that is `UPDATE … SET redeemed = true WHERE id = $1 AND NOT redeemed`
    /// with the affected-row count checked, not a read followed by a write.
    ///
    /// Returns `false` if the code was already spent, which the caller reports as
    /// reuse.
    async fn mark_redeemed(&self, id: Id) -> PortResult<bool>;
}

#[async_trait]
impl<T: AuthorizationCodeStore + ?Sized> AuthorizationCodeStore for std::sync::Arc<T> {
    async fn insert(&self, record: &AuthorizationCodeRecord) -> PortResult<()> {
        (**self).insert(record).await
    }
    async fn find_by_hash(&self, code_hash: &str) -> PortResult<Option<AuthorizationCodeRecord>> {
        (**self).find_by_hash(code_hash).await
    }
    async fn mark_redeemed(&self, id: Id) -> PortResult<bool> {
        (**self).mark_redeemed(id).await
    }
}
