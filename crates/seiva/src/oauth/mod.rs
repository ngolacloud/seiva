//! An OAuth 2.1 authorization server for Delonix Seiva (ADR 0038).
//!
//! This slice is the part an authorization server gets wrong: the client
//! registry, PKCE, and the single-use authorization code. It is transport-free,
//! so the same logic serves an HTTP endpoint, a test or a job.
//!
//! # The two rules a caller cannot break
//!
//! **An unknown `client_id` or a redirect URI that is not registered never
//! redirects.** The match is exact, except for the port of a native client's loopback
//! address ([`Client::allows_redirect`]). [`AuthorizeError::redirectable`] says so for every error, and it
//! is `false` for exactly those two. Redirecting an error to an unvalidated URI
//! makes the authorization server an open redirector, and hands it the `state`
//! and any code of a legitimate client.
//!
//! **A code is spent once.** A second redemption is reported as
//! [`RedeemError::CodeReused`], not as a plain failure, because a second
//! presentation means the code leaked.
//!
//! ```
//! use seiva::oauth::{challenge_for, PkceChallenge};
//!
//! let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
//! let challenge = PkceChallenge::new(&challenge_for(verifier), Some("S256")).unwrap();
//! assert!(challenge.verify(verifier).unwrap());
//! assert!(!challenge.verify("a".repeat(43).as_str()).unwrap());
//!
//! // `plain` is not supported: OAuth 2.1 removed it.
//! assert!(PkceChallenge::new(verifier, Some("plain")).is_err());
//! ```
//!
//! # What this slice does not do
//!
//! No HTTP endpoint, no consent screen, no JWT minting, no JWKS, no
//! introspection or revocation, and no `client_credentials` or `refresh_token`
//! grant. The ADR's implementation status lists them.

#![deny(missing_docs)]

use std::collections::BTreeSet;
use std::time::Duration;

use seiva_core::ports::{Clock, Id};
use sha2::{Digest, Sha256};

mod client;
mod client_credentials;
mod code;
mod pkce;
mod refresh;
#[cfg(feature = "oauth-server")]
mod server;
#[cfg(feature = "oauth-server")]
mod sessions;
#[cfg(feature = "oauth-server")]
mod workload;

#[cfg(feature = "testing")]
pub mod testing;

pub use client::{new_client_secret, secret_digest, Client, ClientKind, ClientStore};
pub use client_credentials::{
    client_credentials, parse_scope, ClientCredentialsError, ClientGrant,
};
pub use code::{AuthorizationCodeRecord, AuthorizationCodeStore};
pub use pkce::{challenge_for, PkceChallenge, PkceError, VERIFIER_MAX, VERIFIER_MIN};
pub use refresh::{RefreshGrant, RefreshGrantStore};
#[cfg(feature = "oauth-server")]
pub use server::{Accounts, ConsentPage, OAuthServer, OAuthStores, Owner};
#[cfg(feature = "oauth-server")]
pub use workload::{TrustedWorkloads, Workload, WorkloadTrust};

/// The operating system's entropy source failed.
#[derive(Debug)]
pub struct EntropyError;

impl std::fmt::Display for EntropyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the operating system's entropy source failed")
    }
}

impl std::error::Error for EntropyError {}

/// An authorization request, as a transport parsed it from the query string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizationRequest {
    /// The `client_id` parameter.
    pub client_id: String,
    /// The `redirect_uri` parameter.
    pub redirect_uri: String,
    /// The `scope` parameter, already split on spaces.
    pub scopes: BTreeSet<String>,
    /// The `state` parameter. Carried back to the client unchanged; the client
    /// compares it, which is the only place the comparison means anything.
    pub state: Option<String>,
    /// The `code_challenge` parameter.
    pub code_challenge: String,
    /// The `code_challenge_method` parameter.
    pub code_challenge_method: Option<String>,
    /// The OIDC `nonce` parameter, carried through to the id token (ADR 0040).
    pub nonce: Option<String>,
}

/// Why an authorization request was refused.
///
/// The OAuth error code each one maps to is [`code`](Self::code); whether it may
/// be delivered by redirecting is [`redirectable`](Self::redirectable).
///
/// No `PartialEq`: the `Store` variant carries a boxed error, which has none.
/// Match with `matches!` instead.
#[derive(Debug)]
pub enum AuthorizeError {
    /// No client is registered with that `client_id`.
    UnknownClient,
    /// The `redirect_uri` is not an exact match for one this client registered.
    RedirectUriMismatch,
    /// The requested scopes are not a subset of what this client may request.
    /// The offending scopes are named so an operator can fix the registration;
    /// the client is told only `invalid_scope`.
    ScopeNotAllowed(BTreeSet<String>),
    /// A PKCE parameter was absent or malformed.
    Pkce(PkceError),
    /// The operating system's entropy source failed while minting the code.
    Entropy,
    /// The store failed.
    Store(Box<dyn std::error::Error + Send + Sync>),
}

impl AuthorizeError {
    /// The OAuth 2.1 `error` code for this refusal.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownClient => "unauthorized_client",
            Self::RedirectUriMismatch => "invalid_request",
            Self::ScopeNotAllowed(_) => "invalid_scope",
            Self::Pkce(_) => "invalid_request",
            Self::Entropy | Self::Store(_) => "server_error",
        }
    }

    /// Whether this refusal may be delivered by redirecting to the request's
    /// `redirect_uri`.
    ///
    /// `false` for exactly the two refusals that mean the URI itself is not
    /// trustworthy. Everything else is delivered the normal way, because the URI
    /// has been proved to belong to the registered client.
    #[must_use]
    pub fn redirectable(&self) -> bool {
        !matches!(self, Self::UnknownClient | Self::RedirectUriMismatch)
    }
}

impl std::fmt::Display for AuthorizeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownClient => write!(f, "no such client"),
            Self::RedirectUriMismatch => {
                write!(f, "redirect_uri is not registered for this client")
            }
            Self::ScopeNotAllowed(s) => write!(
                f,
                "scopes not registered for this client: {}",
                s.iter().cloned().collect::<Vec<_>>().join(" ")
            ),
            Self::Pkce(e) => write!(f, "{e}"),
            Self::Entropy => write!(f, "the operating system's entropy source failed"),
            Self::Store(e) => write!(f, "the authorization code store failed: {e}"),
        }
    }
}

impl std::error::Error for AuthorizeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Pkce(e) => Some(e),
            Self::Store(e) => Some(&**e),
            _ => None,
        }
    }
}

/// A request that passed validation, ready for the consent screen.
///
/// Holding one proves the client is registered, the redirect URI is an exact
/// match, the scopes are within the client's allowlist and PKCE is present and
/// well-formed. The consent screen renders [`client_name`](Self::client_name)
/// and [`scopes`](Self::scopes); approval turns it into a code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedRequest {
    /// The validated client.
    pub client_id: String,
    /// The client's human-readable name, for the consent screen.
    pub client_name: String,
    /// The validated redirect URI.
    pub redirect_uri: String,
    /// The granted scopes: what was asked for, intersected with the allowlist.
    pub scopes: BTreeSet<String>,
    /// The `state` to carry back.
    pub state: Option<String>,
    /// The validated PKCE challenge.
    pub challenge: PkceChallenge,
    /// The OIDC `nonce`, if any.
    pub nonce: Option<String>,
}

/// Why a code redemption was refused.
///
/// No `PartialEq`, as for [`AuthorizeError`]: match with `matches!`.
#[derive(Debug)]
pub enum RedeemError {
    /// No record hashes to the presented code.
    UnknownCode,
    /// The code is past its (short) expiry.
    CodeExpired,
    /// The code was already spent. **This is a leak signal**, not a retry: the
    /// legitimate client has its tokens already.
    ///
    /// `OAuthServer` (feature `oauth-server`) also ends the session the code opened, as
    /// OAuth 2.1 asks. A caller of its own does it with
    /// [`RefreshGrantStore::find_by_code`].
    CodeReused,
    /// A different client presented the code than the one it was issued to.
    ClientMismatch,
    /// The `redirect_uri` does not match the one the code was issued for.
    RedirectUriMismatch,
    /// The client is confidential and did not authenticate, or a public client
    /// presented a secret.
    ClientAuthFailed,
    /// The `code_verifier` is malformed.
    Pkce(PkceError),
    /// The `code_verifier` is well-formed but is not the challenge's pre-image.
    PkceMismatch,
    /// The store failed.
    Store(Box<dyn std::error::Error + Send + Sync>),
}

impl RedeemError {
    /// The OAuth 2.1 `error` code for this refusal.
    ///
    /// Every client-facing refusal collapses to `invalid_grant` or
    /// `invalid_client`: the client is never told *why* a code failed, because
    /// the difference between "unknown" and "already spent" is exactly what an
    /// attacker probing stolen codes would like to learn.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::ClientAuthFailed => "invalid_client",
            Self::Store(_) => "server_error",
            _ => "invalid_grant",
        }
    }
}

impl std::fmt::Display for RedeemError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownCode => write!(f, "unknown authorization code"),
            Self::CodeExpired => write!(f, "authorization code expired"),
            Self::CodeReused => write!(f, "authorization code reuse detected"),
            Self::ClientMismatch => write!(f, "the code was issued to a different client"),
            Self::RedirectUriMismatch => write!(f, "redirect_uri does not match the code"),
            Self::ClientAuthFailed => write!(f, "client authentication failed"),
            Self::Pkce(e) => write!(f, "{e}"),
            Self::PkceMismatch => write!(f, "code_verifier does not match the challenge"),
            Self::Store(e) => write!(f, "the authorization code store failed: {e}"),
        }
    }
}

impl std::error::Error for RedeemError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Pkce(e) => Some(e),
            Self::Store(e) => Some(&**e),
            _ => None,
        }
    }
}

/// What a redeemed code grants: everything an access token needs, and nothing more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// The person who approved the request.
    pub subject: String,
    /// The tenant the session is scoped to.
    pub tenant: Option<String>,
    /// The granted scopes.
    pub scopes: BTreeSet<String>,
    /// The client the grant belongs to.
    pub client_id: String,
    /// The OIDC `nonce`, for the id token.
    pub nonce: Option<String>,
}

/// How long an authorization code lives. RFC 6749 asks for a maximum of ten
/// minutes and recommends one; OAuth 2.1 keeps that. One minute is plenty for a
/// browser redirect and a token request.
pub const CODE_TTL: Duration = Duration::from_secs(60);

/// Validates authorization requests and issues and redeems codes.
pub struct AuthorizationServer<C, S, K> {
    clients: C,
    codes: S,
    clock: K,
    code_ttl: Duration,
}

impl<C: ClientStore, S: AuthorizationCodeStore, K: Clock> AuthorizationServer<C, S, K> {
    /// Build a server over a client registry, a code store and a clock.
    pub fn new(clients: C, codes: S, clock: K) -> Self {
        Self {
            clients,
            codes,
            clock,
            code_ttl: CODE_TTL,
        }
    }

    /// Override the code lifetime. Capped at ten minutes, the maximum RFC 6749
    /// allows — a caller cannot widen it past the specification.
    #[must_use]
    pub fn with_code_ttl(mut self, ttl: Duration) -> Self {
        self.code_ttl = ttl.min(Duration::from_secs(600));
        self
    }

    /// The code lifetime in force.
    #[must_use]
    pub fn code_ttl(&self) -> Duration {
        self.code_ttl
    }

    /// Validate an authorization request, before any consent screen is shown.
    ///
    /// # Errors
    ///
    /// Any [`AuthorizeError`]. Check
    /// [`redirectable`](AuthorizeError::redirectable) before delivering it: two
    /// of them must not be redirected.
    pub async fn validate(
        &self,
        request: &AuthorizationRequest,
    ) -> Result<ApprovedRequest, AuthorizeError> {
        let client = self
            .clients
            .find(&request.client_id)
            .await
            .map_err(AuthorizeError::Store)?
            .ok_or(AuthorizeError::UnknownClient)?;

        if !client.allows_redirect(&request.redirect_uri) {
            return Err(AuthorizeError::RedirectUriMismatch);
        }

        let refused: BTreeSet<String> =
            request.scopes.difference(&client.scopes).cloned().collect();
        if !refused.is_empty() {
            return Err(AuthorizeError::ScopeNotAllowed(refused));
        }

        let challenge = PkceChallenge::new(
            &request.code_challenge,
            request.code_challenge_method.as_deref(),
        )
        .map_err(AuthorizeError::Pkce)?;

        Ok(ApprovedRequest {
            client_id: client.client_id,
            client_name: client.name,
            redirect_uri: request.redirect_uri.clone(),
            scopes: request.scopes.clone(),
            state: request.state.clone(),
            challenge,
            nonce: request.nonce.clone(),
        })
    }

    /// Issue a code for a request the person approved.
    ///
    /// Returns the code to put in the redirect. It exists in plaintext only
    /// here: the store keeps its digest.
    ///
    /// # Errors
    ///
    /// [`AuthorizeError::Entropy`] or [`AuthorizeError::Store`].
    pub async fn issue_code(
        &self,
        approved: &ApprovedRequest,
        subject: &str,
        tenant: Option<&str>,
    ) -> Result<String, AuthorizeError> {
        let code = random_hex32().map_err(|_| AuthorizeError::Entropy)?;
        let id = random_id().map_err(|_| AuthorizeError::Entropy)?;
        let now = self.clock.now();
        let record = AuthorizationCodeRecord {
            id,
            code_hash: digest(&code),
            client_id: approved.client_id.clone(),
            redirect_uri: approved.redirect_uri.clone(),
            challenge: approved.challenge.clone(),
            subject: subject.to_owned(),
            tenant: tenant.map(ToOwned::to_owned),
            scopes: approved.scopes.clone(),
            nonce: approved.nonce.clone(),
            issued_at: now,
            expires_at: now + self.code_ttl,
            redeemed: false,
        };
        self.codes
            .insert(&record)
            .await
            .map_err(AuthorizeError::Store)?;
        Ok(code)
    }

    /// Redeem a code at the token endpoint.
    ///
    /// The checks, in order: the code exists; it was issued to this client and for
    /// this redirect URI; the client authenticated as its registration requires;
    /// the `code_verifier` is the challenge's pre-image; the code is not already
    /// spent; and it has not expired. Only then is the code marked
    /// spent — and if that mark finds it already spent, a concurrent request won
    /// the race and this one is reuse.
    ///
    /// # Errors
    ///
    /// Any [`RedeemError`].
    pub async fn redeem(
        &self,
        code: &str,
        client_id: &str,
        client_secret: Option<&str>,
        redirect_uri: &str,
        code_verifier: &str,
    ) -> Result<Grant, RedeemError> {
        let hash = digest(code);
        let record = self
            .codes
            .find_by_hash(&hash)
            .await
            .map_err(RedeemError::Store)?
            .ok_or(RedeemError::UnknownCode)?;

        if record.client_id != client_id {
            return Err(RedeemError::ClientMismatch);
        }
        if record.redirect_uri != redirect_uri {
            return Err(RedeemError::RedirectUriMismatch);
        }

        let client = self
            .clients
            .find(client_id)
            .await
            .map_err(RedeemError::Store)?
            .ok_or(RedeemError::ClientAuthFailed)?;
        match (&client.kind, client_secret) {
            (ClientKind::Confidential { .. }, Some(secret))
                if client.authenticates_with(secret) => {}
            (ClientKind::Public, None) => {}
            _ => return Err(RedeemError::ClientAuthFailed),
        }

        if !record
            .challenge
            .verify(code_verifier)
            .map_err(RedeemError::Pkce)?
        {
            return Err(RedeemError::PkceMismatch);
        }

        // Only now: a reuse ends a session, so it takes everything a valid request takes. It
        // comes before the expiry, because a stolen code may be tried late.
        if record.redeemed {
            return Err(RedeemError::CodeReused);
        }
        if self.clock.now() >= record.expires_at {
            return Err(RedeemError::CodeExpired);
        }

        if !self
            .codes
            .mark_redeemed(record.id)
            .await
            .map_err(RedeemError::Store)?
        {
            // Another request spent it between the read and this write.
            return Err(RedeemError::CodeReused);
        }

        Ok(Grant {
            subject: record.subject,
            tenant: record.tenant,
            scopes: record.scopes,
            client_id: record.client_id,
            nonce: record.nonce,
        })
    }

    /// The client registry, for a transport that needs to read it.
    pub fn clients(&self) -> &C {
        &self.clients
    }

    /// The code store.
    pub fn codes(&self) -> &S {
        &self.codes
    }
}

/// Lowercase-hex SHA-256: how a code and a refresh token are kept.
fn digest(secret: &str) -> String {
    hex32(&Sha256::digest(secret.as_bytes()).into())
}

/// 256 bits of OS entropy as lowercase hex.
fn random_hex32() -> Result<String, EntropyError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| EntropyError)?;
    Ok(hex32(&bytes))
}

fn random_id() -> Result<Id, EntropyError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| EntropyError)?;
    Ok(Id(bytes))
}

/// Lowercase hex of 32 bytes.
fn hex32(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        s.push(char::from_digit(u32::from(b >> 4), 16).expect("nibble is a hex digit"));
        s.push(char::from_digit(u32::from(b & 0x0f), 16).expect("nibble is a hex digit"));
    }
    s
}
