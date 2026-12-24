//! The `client_credentials` grant (RFC 6749 §4.4): one service proving it is
//! itself, with no resource owner anywhere in the story.
//!
//! ADR 0048's gateway is what this is for. ADR 0038 named it and did not build
//! it; this is that item.
//!
//! # Why it does not return a [`Grant`](crate::oauth::Grant)
//!
//! A [`Grant`](crate::oauth::Grant) carries a `subject`: the person who approved the
//! request at a consent screen. A client-credentials grant has **no person**.
//! Reusing the type would mean putting the `client_id` in `subject`, and then
//! every authorization check downstream — every audit line, every "who did
//! this" — would read a machine as a user, which is exactly the confusion that
//! makes a service account's blast radius invisible. [`ClientGrant`] is a
//! different type for a different thing, and the compiler keeps them apart.
//!
//! # Confidential clients only
//!
//! RFC 6749 §4.4 restricts this grant to clients that can keep a secret. A
//! public client has no secret to prove, so "the public client asked" and "the
//! secret was wrong" must be the **same** refusal: a grant that answered them
//! differently would tell an attacker which `client_id`s are public, and a public
//! client id is a client id worth attacking.

use std::collections::BTreeSet;

use crate::oauth::{Client, ClientKind, ClientStore};

/// What a `client_credentials` grant hands back: a client, and what it may do.
///
/// No `subject` and no `nonce`: see the module documentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientGrant {
    /// The client that authenticated.
    pub client_id: String,
    /// The granted scopes: what was asked for, or the whole registration when
    /// nothing was asked for, in both cases within the allowlist.
    pub scopes: BTreeSet<String>,
}

/// Why a `client_credentials` request was refused.
///
/// No `PartialEq`, as for the other two error types in this module: the `Store`
/// variant carries a boxed error. Match with `matches!`.
#[derive(Debug)]
#[non_exhaustive]
pub enum ClientCredentialsError {
    /// The client is unknown, is public, or did not prove its secret. **One
    /// variant for all three on purpose** — see the module documentation.
    ClientAuthFailed,
    /// The requested scopes are not a subset of what this client may request.
    /// The offending scopes are named so an operator can fix the registration;
    /// the client is told only `invalid_scope`.
    ScopeNotAllowed(BTreeSet<String>),
    /// The client authenticated but its registration grants nothing, and the
    /// request named no scopes either. Refused rather than answered with an
    /// empty grant: a token that permits nothing is a token a caller will spend
    /// an afternoon debugging.
    NothingGranted,
    /// The store failed.
    Store(Box<dyn std::error::Error + Send + Sync>),
}

impl ClientCredentialsError {
    /// The OAuth 2.1 `error` code for this refusal.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::ClientAuthFailed => "invalid_client",
            Self::ScopeNotAllowed(_) | Self::NothingGranted => "invalid_scope",
            Self::Store(_) => "server_error",
        }
    }
}

impl std::fmt::Display for ClientCredentialsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ClientAuthFailed => write!(f, "client authentication failed"),
            Self::ScopeNotAllowed(s) => write!(
                f,
                "scopes not registered for this client: {}",
                s.iter().cloned().collect::<Vec<_>>().join(" ")
            ),
            Self::NothingGranted => {
                write!(f, "this client's registration grants no scopes")
            }
            Self::Store(e) => write!(f, "the client store failed: {e}"),
        }
    }
}

impl std::error::Error for ClientCredentialsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(e) => Some(&**e),
            _ => None,
        }
    }
}

/// Parses an RFC 6749 `scope` parameter: space-delimited, and an empty or
/// whitespace-only value means "none asked for".
///
/// Splitting on ASCII whitespace rather than on a single space, because a client
/// that sends `a%20%20b` is sending two scopes and one empty string, and the
/// empty string is not a scope anybody registered.
#[must_use]
pub fn parse_scope(scope: &str) -> BTreeSet<String> {
    scope
        .split_ascii_whitespace()
        .map(ToOwned::to_owned)
        .collect()
}

/// The grant itself, over a client registry.
///
/// Free-standing rather than a method on `AuthorizationServer`, because this
/// grant touches neither the code store nor the clock: it needs the registry and
/// nothing else, and a gateway composing only this should not have to build a
/// code store to get it.
///
/// # Errors
///
/// Any [`ClientCredentialsError`]; see that type.
pub async fn client_credentials<C: ClientStore>(
    clients: &C,
    client_id: &str,
    client_secret: &str,
    scope: &str,
) -> Result<ClientGrant, ClientCredentialsError> {
    let client: Client = clients
        .find(client_id)
        .await
        .map_err(ClientCredentialsError::Store)?
        .ok_or(ClientCredentialsError::ClientAuthFailed)?;

    match &client.kind {
        ClientKind::Confidential { .. } if client.authenticates_with(client_secret) => {}
        // A public client, and a confidential client with the wrong secret,
        // leave by the same door.
        _ => return Err(ClientCredentialsError::ClientAuthFailed),
    }

    let requested = parse_scope(scope);
    let granted = if requested.is_empty() {
        // RFC 6749 §3.3: with no `scope` the server may issue the scope it has
        // registered for the client.
        client.scopes.clone()
    } else {
        let refused: BTreeSet<String> = requested.difference(&client.scopes).cloned().collect();
        if !refused.is_empty() {
            // Deny by default, and never a silent narrowing: a client that asked
            // for `admin` and got `read` would discover it at the worst moment.
            return Err(ClientCredentialsError::ScopeNotAllowed(refused));
        }
        requested
    };

    if granted.is_empty() {
        return Err(ClientCredentialsError::NothingGranted);
    }

    Ok(ClientGrant {
        client_id: client.client_id,
        scopes: granted,
    })
}
