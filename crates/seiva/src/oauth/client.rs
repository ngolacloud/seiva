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
    ///
    /// One exception, for a public client: the port of `http://127.0.0.1` and `http://[::1]`
    /// (see [`allows_redirect`](Self::allows_redirect)).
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
    ///
    /// A native client listens on a free port the system picks at that moment, so for a
    /// [`Public`](ClientKind::Public) client the port of a loopback address may differ
    /// ([RFC 8252, section 7.3](https://www.rfc-editor.org/rfc/rfc8252#section-7.3)). Both
    /// URIs must be `http` on the same literal, `127.0.0.1` or `[::1]`, with the same path
    /// and query. `localhost` is compared exactly: it can resolve to another address.
    #[must_use]
    pub fn allows_redirect(&self, uri: &str) -> bool {
        let native = matches!(self.kind, ClientKind::Public);
        self.redirect_uris.iter().any(|registered| {
            registered == uri
                || native && loopback(registered).is_some_and(|parts| Some(parts) == loopback(uri))
        })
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

/// `uri` without its port, as `(host, path and query)`, when it is `http` on a loopback
/// literal. What follows the host must be a port, a path, a query or nothing, so neither
/// `127.0.0.1.attacker.test` nor `127.0.0.1:1@attacker.test` is one.
fn loopback(uri: &str) -> Option<(&str, &str)> {
    let rest = uri.strip_prefix("http://")?;
    let host = ["127.0.0.1", "[::1]"]
        .into_iter()
        .find(|host| rest.starts_with(host))?;
    let mut rest = &rest[host.len()..];
    if let Some(after) = rest.strip_prefix(':') {
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        after[..digits].parse::<u16>().ok().filter(|p| *p != 0)?;
        rest = &after[digits..];
    }
    let ends_host = rest.is_empty() || rest.starts_with(['/', '?']);
    (ends_host && !rest.contains('#')).then_some((host, rest))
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

#[async_trait]
impl<T: ClientStore + ?Sized> ClientStore for std::sync::Arc<T> {
    async fn find(&self, client_id: &str) -> PortResult<Option<Client>> {
        (**self).find(client_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_native_client_may_use_any_loopback_port_and_change_nothing_else() {
        let client = Client::public("cli", "cli")
            .with_redirect_uri("http://127.0.0.1/callback")
            .with_redirect_uri("http://[::1]:8080/callback?a=1")
            .with_redirect_uri("http://localhost/callback")
            .with_redirect_uri("https://127.0.0.1/tls")
            .with_redirect_uri("https://app.example.com/callback");
        for allowed in [
            "http://127.0.0.1/callback",
            "http://127.0.0.1:51234/callback",
            "http://[::1]/callback?a=1",
            "http://[::1]:51234/callback?a=1",
            "https://app.example.com/callback",
        ] {
            assert!(client.allows_redirect(allowed), "{allowed}");
        }
        for refused in [
            "http://127.0.0.1:51234/other",
            "http://127.0.0.1:51234/callback?a=1",
            "http://127.0.0.1:51234/callback#a",
            "http://127.0.0.1:51234",
            "http://127.0.0.1:0/callback",
            "http://127.0.0.1:/callback",
            "http://127.0.0.1:65536/callback",
            "http://127.0.0.1:+80/callback",
            "http://127.0.0.1:1@attacker.test/callback",
            "http://127.0.0.1.attacker.test/callback",
            "http://user@127.0.0.1:51234/callback",
            "http://127.0.0.2:51234/callback",
            "http://[::1]:51234/callback",
            "http://localhost:51234/callback",
            "https://127.0.0.1:51234/tls",
            "https://127.0.0.1:51234/callback",
            "https://app.example.com:51234/callback",
        ] {
            assert!(!client.allows_redirect(refused), "{refused}");
        }
    }

    #[test]
    fn a_confidential_client_keeps_the_exact_match() {
        let client = Client::confidential("web", "web", "secret")
            .with_redirect_uri("http://127.0.0.1/callback");
        assert!(client.allows_redirect("http://127.0.0.1/callback"));
        assert!(!client.allows_redirect("http://127.0.0.1:51234/callback"));
    }
}
