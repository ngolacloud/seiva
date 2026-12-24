//! The client registry (ADR 0038).

use std::collections::BTreeSet;

use async_trait::async_trait;
use seiva_core::ports::PortResult;
use sha2::{Digest, Sha256};

/// How a client authenticates itself at the token endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientKind {
    /// A server-side client that holds a secret. Only the SHA-256 digest is
    /// stored, and the lookup keys on the digest, so no secret sits in memory
    /// and a timing side-channel over the comparison leaks only digest bytes.
    ///
    /// SHA-256 and not Argon2id, deliberately: the secret is minted by
    /// [`new_client_secret`] with 256 bits of OS entropy, so there is no
    /// dictionary to slow down. Argon2id is for a credential a human chose —
    /// that is `seiva::auth`'s job (ADR 0017).
    Confidential {
        /// Lowercase-hex SHA-256 of the secret.
        secret_hash: String,
    },
    /// A browser or native client that cannot keep a secret. It authenticates by
    /// PKCE alone — which OAuth 2.1 requires of every client anyway.
    Public,
}

/// A registered OAuth client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    /// The `client_id` the client sends.
    pub client_id: String,
    /// A human-readable name, for the consent screen.
    pub name: String,
    /// Confidential or public.
    pub kind: ClientKind,
    /// The redirect URIs this client may use. Matched **exactly**: no prefix, no
    /// wildcard, no normalization. A registry that matches by prefix lets a
    /// client with `https://app.example.com/` registered redirect to
    /// `https://app.example.com.attacker.test/`, which hands the code away.
    pub redirect_uris: Vec<String>,
    /// The scopes this client may request. Deny-by-default: a scope outside this
    /// set is refused, never silently dropped.
    pub scopes: BTreeSet<String>,
}

impl Client {
    /// A public (PKCE-only) client.
    #[must_use]
    pub fn public(client_id: &str, name: &str) -> Self {
        Self {
            client_id: client_id.to_owned(),
            name: name.to_owned(),
            kind: ClientKind::Public,
            redirect_uris: Vec::new(),
            scopes: BTreeSet::new(),
        }
    }

    /// A confidential client that authenticates with `secret`.
    #[must_use]
    pub fn confidential(client_id: &str, name: &str, secret: &str) -> Self {
        Self {
            client_id: client_id.to_owned(),
            name: name.to_owned(),
            kind: ClientKind::Confidential {
                secret_hash: secret_digest(secret),
            },
            redirect_uris: Vec::new(),
            scopes: BTreeSet::new(),
        }
    }

    /// Register a redirect URI.
    #[must_use]
    pub fn with_redirect_uri(mut self, uri: &str) -> Self {
        self.redirect_uris.push(uri.to_owned());
        self
    }

    /// Allow a scope to be requested.
    #[must_use]
    pub fn with_scope(mut self, scope: &str) -> Self {
        self.scopes.insert(scope.to_owned());
        self
    }

    /// Whether `uri` is one of the registered redirect URIs, compared exactly.
    #[must_use]
    pub fn allows_redirect(&self, uri: &str) -> bool {
        self.redirect_uris.iter().any(|u| u == uri)
    }

    /// Whether `secret` authenticates this client.
    ///
    /// A public client has no secret, so presenting one is a refusal rather than
    /// a pass: a client that was registered without a secret must not become
    /// authenticated by sending an arbitrary string.
    #[must_use]
    pub fn authenticates_with(&self, secret: &str) -> bool {
        match &self.kind {
            ClientKind::Confidential { secret_hash } => secret_digest(secret) == *secret_hash,
            ClientKind::Public => false,
        }
    }
}

/// Lowercase-hex SHA-256 of a client secret.
#[must_use]
pub fn secret_digest(secret: &str) -> String {
    crate::oauth::hex32(&Sha256::digest(secret.as_bytes()).into())
}

/// A fresh client secret: 256 bits of OS entropy as lowercase hex.
///
/// # Errors
///
/// [`EntropyError`](crate::oauth::EntropyError) if the operating system's entropy
/// source fails. Refusing is the only safe answer — a predictable client secret
/// is worse than none.
pub fn new_client_secret() -> Result<String, crate::oauth::EntropyError> {
    crate::oauth::random_hex32()
}

/// Where registered clients live.
///
/// `find` returning `None` is the ordinary "unknown client" answer, not an
/// error. An implementation must key on `client_id` exactly.
#[async_trait]
pub trait ClientStore: Send + Sync {
    /// The client with this `client_id`, if it is registered.
    async fn find(&self, client_id: &str) -> PortResult<Option<Client>>;
}
