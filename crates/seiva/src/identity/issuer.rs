//! Minting the short-lived access token that goes with a refresh token (ADR 0035):
//! the issuing half, for a product that is its own identity provider.
//!
//! Tokens are signed with **ES256**. The private key stays in the service that logs
//! users in; every other service verifies with the public [`jwks`](AccessTokenIssuer::jwks).

use std::time::{SystemTime, UNIX_EPOCH};

use jsonwebtoken::jwk::{Jwk, JwkSet, PublicKeyUse, ThumbprintHash};
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use serde_json::json;

use crate::identity::jwt::{DEFAULT_PERMISSION_CLAIM, DEFAULT_TENANT_CLAIM};
use crate::identity::{IssuedPair, JwtAuthenticator};

/// Why a key was refused or a token could not be signed. The message never carries
/// key material.
#[derive(Debug)]
pub struct IssuerError(String);

impl std::fmt::Display for IssuerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "access token issuer: {}", self.0)
    }
}

impl std::error::Error for IssuerError {}

/// Signs access tokens that [`JwtAuthenticator`] accepts.
///
/// ```no_run
/// # use seiva::identity::{AccessTokenIssuer, IssuedPair};
/// # fn login(pair: IssuedPair) -> Result<(), Box<dyn std::error::Error>> {
/// // openssl ecparam -name prime256v1 -genkey -noout | openssl pkcs8 -topk8 -nocrypt
/// let pem = std::fs::read("signing-key.pem")?;
/// let issuer = AccessTokenIssuer::from_ec_pem(&pem, "https://id.example.com", "my-api")?;
/// let access_token = issuer.mint(&pair, &["videos.publish".to_owned()])?;
/// # let _ = access_token; Ok(()) }
/// ```
pub struct AccessTokenIssuer {
    key: EncodingKey,
    public: Jwk,
    kid: String,
    issuer: String,
    audience: String,
}

impl std::fmt::Debug for AccessTokenIssuer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccessTokenIssuer")
            .field("kid", &self.kid)
            .field("issuer", &self.issuer)
            .field("audience", &self.audience)
            .finish_non_exhaustive()
    }
}

impl AccessTokenIssuer {
    /// From a P-256 private key in PKCS#8 PEM. The key id is the key's RFC 7638
    /// thumbprint, so it changes with the key and needs no configuration.
    ///
    /// # Errors
    ///
    /// [`IssuerError`] if the PEM is not a P-256 private key.
    pub fn from_ec_pem(
        pem: &[u8],
        issuer: impl Into<String>,
        audience: impl Into<String>,
    ) -> Result<Self, IssuerError> {
        let refused = |_| IssuerError("the key is not a P-256 PKCS#8 PEM".to_owned());
        let key = EncodingKey::from_ec_pem(pem).map_err(refused)?;
        let mut public = Jwk::from_encoding_key(&key, Algorithm::ES256).map_err(refused)?;
        let kid = public.thumbprint(ThumbprintHash::SHA256);
        public.common.key_id = Some(kid.clone());
        public.common.public_key_use = Some(PublicKeyUse::Signature);
        Ok(Self {
            key,
            public,
            kid,
            issuer: issuer.into(),
            audience: audience.into(),
        })
    }

    /// The access token of a session just issued or rotated: its subject and tenant,
    /// valid until `pair.access_expires_at`.
    ///
    /// Read `permissions` again at every rotation instead of keeping them with the
    /// session: that is what makes a withdrawn permission take effect within one
    /// access-token lifetime.
    ///
    /// # Errors
    ///
    /// [`IssuerError`] if signing fails.
    pub fn mint(&self, pair: &IssuedPair, permissions: &[String]) -> Result<String, IssuerError> {
        let tenant = pair.tenant.as_deref();
        let until = pair.access_expires_at;
        self.sign(&pair.subject, tenant, permissions, until, &[])
    }

    /// Signs a token, with the claims of `more` that have a value.
    pub(crate) fn sign(
        &self,
        subject: &str,
        tenant: Option<&str>,
        permissions: &[String],
        expires_at: SystemTime,
        more: &[(&str, Option<&str>)],
    ) -> Result<String, IssuerError> {
        let seconds = |at: SystemTime| {
            at.duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .map_err(|_| IssuerError("an expiry before 1970".to_owned()))
        };
        let mut claims = json!({
            "iss": self.issuer,
            "aud": self.audience,
            "sub": subject,
            "exp": seconds(expires_at)?,
        });
        claims[DEFAULT_PERMISSION_CLAIM] = json!(permissions);
        for (name, value) in more.iter().chain(&[(DEFAULT_TENANT_CLAIM, tenant)]) {
            if let Some(value) = value {
                claims[*name] = json!(value);
            }
        }
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.kid.clone());
        encode(&header, &claims, &self.key).map_err(|_| IssuerError("signing failed".to_owned()))
    }

    /// The `iss` of its tokens.
    #[cfg(feature = "oauth-server")]
    pub(crate) fn issuer(&self) -> &str {
        &self.issuer
    }

    /// The `aud` of its tokens.
    #[cfg(feature = "oauth-server")]
    pub(crate) fn audience(&self) -> &str {
        &self.audience
    }

    /// The public key set, to serve at `/.well-known/jwks.json` or to give the other
    /// services as `SEIVA_OIDC_JWKS_FILE`.
    #[must_use]
    pub fn jwks(&self) -> JwkSet {
        JwkSet {
            keys: vec![self.public.clone()],
        }
    }

    /// An authenticator for this issuer's own tokens, for the service that both logs
    /// users in and serves them.
    #[must_use]
    pub fn authenticator(&self) -> JwtAuthenticator {
        JwtAuthenticator::new(self.jwks(), self.issuer.clone(), self.audience.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{AuthError, Authenticator};
    use seiva_core::ports::Id;
    use std::time::Duration;

    const EC_PEM: &[u8] = include_bytes!("../../tests/fixtures/identity/ec_private_key.pem");
    const RSA_PEM: &[u8] = include_bytes!("../../tests/fixtures/identity/private_key.pem");

    fn issuer(audience: &str) -> AccessTokenIssuer {
        AccessTokenIssuer::from_ec_pem(EC_PEM, "https://id.example.com", audience).unwrap()
    }

    fn pair(tenant: Option<&str>, access_expires_at: SystemTime) -> IssuedPair {
        IssuedPair {
            refresh_token: "never-in-the-token".to_owned(),
            refresh_id: Id([1; 16]),
            family_id: Id([2; 16]),
            refresh_expires_at: access_expires_at,
            access_expires_at,
            subject: "alice".to_owned(),
            tenant: tenant.map(ToOwned::to_owned),
            retried: false,
        }
    }

    fn soon() -> SystemTime {
        SystemTime::now() + Duration::from_secs(600)
    }

    #[test]
    fn a_minted_token_authenticates_as_the_session_it_was_minted_for() {
        let issuer = issuer("api");
        let granted = ["videos.publish".to_owned()];
        let token = issuer.mint(&pair(Some("acme"), soon()), &granted).unwrap();
        // Verified through the published JSON, which is all another service has.
        let published = serde_json::to_string(&issuer.jwks()).unwrap();
        assert!(!published.contains("\"d\""), "the private half leaked");
        let verifier =
            JwtAuthenticator::from_jwks_json(&published, "https://id.example.com", "api").unwrap();
        let principal = verifier.authenticate(&token).unwrap();
        assert_eq!(principal.subject, "alice");
        assert_eq!(principal.tenant.as_deref(), Some("acme"));
        assert_eq!(principal.permissions, granted.into());
        assert!(issuer.authenticator().authenticate(&token).is_ok());
    }

    #[test]
    fn an_expired_token_or_one_for_another_audience_is_refused() {
        let past = SystemTime::now() - Duration::from_secs(3600);
        let expired = issuer("api").mint(&pair(None, past), &[]).unwrap();
        let elsewhere = issuer("other").mint(&pair(None, soon()), &[]).unwrap();
        for token in [expired, elsewhere] {
            assert_eq!(
                issuer("api").authenticator().authenticate(&token),
                Err(AuthError::InvalidToken)
            );
        }
    }

    #[test]
    fn a_key_of_another_kind_is_refused_when_loaded() {
        for pem in [RSA_PEM, b"not a key"] {
            assert!(AccessTokenIssuer::from_ec_pem(pem, "i", "a").is_err());
        }
    }
}
