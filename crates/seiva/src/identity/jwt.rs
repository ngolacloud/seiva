//! An [`Authenticator`] that verifies an OIDC/JWT bearer against a JWKS.
//!
//! It verifies with the audited [`jsonwebtoken`] crate, on **AWS-LC** (the
//! `aws_lc_rs` backend; from 10.x the crate no longer bundles `ring` and the
//! backend is a required choice — the pure-Rust one is `rsa 0.9`, which carries
//! RUSTSEC-2023-0071 and RUSTSEC-2026-0387, both timing attacks against exactly
//! the RSA path this allowlist uses). The signing
//! algorithm is an allowlist of **RS256 and ES256 only** — never a shared-secret
//! `HS*`, never `alg: none` — and `iss`, `aud`, `exp` and `nbf` are all checked.
//! A token that fails any step yields no [`Principal`] (ADR 0006).
//!
//! Key material is **injected**, not fetched here: the authenticator holds the
//! [`JwkSet`] by value, so this stays network-free and
//! deterministically testable. Fetching/rotating the JWKS from the issuer's
//! `jwks_uri` (and the issuer allowlist that guards against SSRF) belongs to the
//! wiring layer, not here.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde_json::Value;

use crate::identity::jwks::JwksCache;

use crate::identity::{AuthError, Authenticator, Principal};

/// The default claim carrying the caller's tenant.
pub const DEFAULT_TENANT_CLAIM: &str = "tenant";
/// The default claim carrying the caller's permissions (a JSON array of strings).
/// When absent, a space-delimited `scope` claim is used instead.
pub const DEFAULT_PERMISSION_CLAIM: &str = "permissions";

/// The signing algorithms Seiva will verify — asymmetric only. A token header
/// naming anything else (a shared-secret `HS*`, or `none`) is refused before the
/// signature is checked, closing the algorithm-confusion hole.
const ALLOWED_ALGORITHMS: [Algorithm; 2] = [Algorithm::RS256, Algorithm::ES256];

/// Verifies an OIDC/JWT bearer against an injected JWKS and maps its claims to a
/// [`Principal`].
///
/// Build it from the keys and the expected issuer/audience, then (optionally)
/// point it at the claims that carry the tenant and permissions:
///
/// ```no_run
/// use jsonwebtoken::jwk::JwkSet;
/// use seiva::identity::JwtAuthenticator;
///
/// # fn demo(jwks: JwkSet) {
/// let auth = JwtAuthenticator::new(jwks, "https://id.example.com/", "seiva-api")
///     .with_tenant_claim("org_id");
/// # let _ = auth;
/// # }
/// ```
pub struct JwtAuthenticator {
    keys: Keys,
    validation: Validation,
    tenant_claim: String,
    permission_claim: String,
}

/// Where this verifier reads its signing keys.
enum Keys {
    /// The set handed to [`JwtAuthenticator::new`]: exactly these keys, forever.
    Fixed(JwkSet),
    /// A set that a refresh can replace while requests are in flight
    /// (ADR 0040), so a key rollover at the identity provider is picked up
    /// without a restart.
    Cached(Arc<JwksCache>),
}

impl JwtAuthenticator {
    /// A verifier for tokens minted by `issuer` for `audience`, trusting the keys
    /// in `jwks`. Algorithms are fixed to RS256 and ES256; `exp` and `nbf` are
    /// validated.
    #[must_use]
    pub fn new(jwks: JwkSet, issuer: impl Into<String>, audience: impl Into<String>) -> Self {
        let mut validation = Validation::new(Algorithm::RS256);
        // A placeholder; the real algorithm is pinned per request to the (allowlisted)
        // one named in the token header — jsonwebtoken refuses a `from_jwk` key against
        // a multi-family algorithm list, so the single-alg pin both works and is tighter.
        validation.algorithms = ALLOWED_ALGORITHMS.to_vec();
        validation.set_issuer(&[issuer.into()]);
        validation.set_audience(&[audience.into()]);
        // jsonwebtoken checks `iss`/`aud` only when the token carries them: a token
        // the same IdP signed for another purpose without them would pass. Require
        // them (and `sub`, which becomes the principal) to be present.
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.validate_nbf = true;
        Self {
            keys: Keys::Fixed(jwks),
            validation,
            tenant_claim: DEFAULT_TENANT_CLAIM.to_string(),
            permission_claim: DEFAULT_PERMISSION_CLAIM.to_string(),
        }
    }

    /// Builds a verifier from the JWKS as a JSON string (the body of a
    /// `jwks_uri`, or a file a deployment ships), so a caller need not depend on
    /// `jsonwebtoken` to parse the key set.
    ///
    /// # Errors
    ///
    /// Returns the [`serde_json::Error`] if `jwks_json` is not a valid JWKS.
    pub fn from_jwks_json(
        jwks_json: &str,
        issuer: impl Into<String>,
        audience: impl Into<String>,
    ) -> Result<Self, serde_json::Error> {
        let jwks: JwkSet = serde_json::from_str(jwks_json)?;
        Ok(Self::new(jwks, issuer, audience))
    }

    /// Read the signing keys from a [`JwksCache`] instead of the fixed set this
    /// verifier was built with, so a refresh replaces them under a running
    /// service (ADR 0040).
    ///
    /// The set passed to [`new`](Self::new) is dropped: the cache is now the only
    /// answer to "which keys does this service trust". Seed the cache with that
    /// same set if the boot keys are meant to stay valid until the first refresh.
    ///
    /// A token naming a `kid` the cache does not hold is still **refused** — the
    /// cache is nudged ([`JwksCache::note_unknown_kid`]) and the next refresh
    /// picks the key up, so the client's retry succeeds. Verification never waits
    /// on a fetch; see that module's documentation for why.
    #[must_use]
    pub fn with_jwks_cache(mut self, cache: Arc<JwksCache>) -> Self {
        self.keys = Keys::Cached(cache);
        self
    }

    /// Read the tenant from a different claim (default [`DEFAULT_TENANT_CLAIM`]).
    #[must_use]
    pub fn with_tenant_claim(mut self, claim: impl Into<String>) -> Self {
        self.tenant_claim = claim.into();
        self
    }

    /// Read the permissions from a different claim (default
    /// [`DEFAULT_PERMISSION_CLAIM`]); a space-delimited `scope` is the fallback.
    #[must_use]
    pub fn with_permission_claim(mut self, claim: impl Into<String>) -> Self {
        self.permission_claim = claim.into();
        self
    }

    fn permissions_from(&self, claims: &Value) -> std::collections::BTreeSet<String> {
        if let Some(array) = claims.get(&self.permission_claim).and_then(Value::as_array) {
            return array
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
        }
        // OIDC convention: a space-delimited `scope` string.
        if let Some(scope) = claims.get("scope").and_then(Value::as_str) {
            return scope.split_whitespace().map(str::to_string).collect();
        }
        std::collections::BTreeSet::new()
    }
}

impl Authenticator for JwtAuthenticator {
    fn authenticate(&self, bearer: &str) -> Result<Principal, AuthError> {
        self.authenticate_until(bearer)
            .map(|(principal, _)| principal)
    }
}

impl JwtAuthenticator {
    /// Authenticates `bearer` and says when it expires, for what outlives a request:
    /// a live connection must end when the token it was opened with does.
    ///
    /// # Errors
    ///
    /// As [`authenticate`](Authenticator::authenticate).
    pub fn authenticate_until(&self, bearer: &str) -> Result<(Principal, SystemTime), AuthError> {
        if bearer.is_empty() {
            return Err(AuthError::MissingCredentials);
        }
        // The header names the key (`kid`) and the algorithm; both are checked
        // against the allowlist and the JWKS before the signature is trusted.
        let header = decode_header(bearer).map_err(|_| AuthError::InvalidToken)?;
        if !ALLOWED_ALGORITHMS.contains(&header.alg) {
            return Err(AuthError::InvalidToken);
        }
        let kid = header.kid.ok_or(AuthError::InvalidToken)?;
        // The key is built inside the lookup, so neither path clones a `Jwk` on
        // the request path to read one entry out of it.
        let key = match &self.keys {
            Keys::Fixed(jwks) => jwks.find(&kid).map(DecodingKey::from_jwk),
            Keys::Cached(cache) => {
                cache.with_keys(|jwks| jwks.find(&kid).map(DecodingKey::from_jwk))
            }
        };
        let Some(key) = key else {
            // Fail closed, then recover: refusing is the answer to this request,
            // and the nudge is what makes the *next* one work if the provider has
            // rotated its keys.
            if let Keys::Cached(cache) = &self.keys {
                cache.note_unknown_kid();
            }
            return Err(AuthError::InvalidToken);
        };
        let key = key.map_err(|_| AuthError::InvalidToken)?;

        // Pin verification to the single (allowlisted) algorithm the header names.
        // A mismatch between it and the JWK's key family (RS/ES confusion) makes
        // `decode` fail here, so the pin is a tightening, not a trust of the header.
        let mut validation = self.validation.clone();
        validation.algorithms = vec![header.alg];
        let data =
            decode::<Value>(bearer, &key, &validation).map_err(|_| AuthError::InvalidToken)?;
        let claims = data.claims;

        let subject = claims
            .get("sub")
            .and_then(Value::as_str)
            .ok_or(AuthError::InvalidToken)?
            .to_string();
        let tenant = claims
            .get(&self.tenant_claim)
            .and_then(Value::as_str)
            .map(str::to_string);
        let permissions = self.permissions_from(&claims);

        // `exp` was required and checked above; it may be fractional (RFC 7519).
        let expires_at = claims
            .get("exp")
            .and_then(Value::as_f64)
            .and_then(|exp| Duration::try_from_secs_f64(exp).ok())
            .and_then(|exp| UNIX_EPOCH.checked_add(exp))
            .ok_or(AuthError::InvalidToken)?;

        let principal = Principal {
            subject,
            tenant,
            permissions,
        };
        Ok((principal, expires_at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{encode, get_current_timestamp, EncodingKey, Header};
    use serde_json::json;

    const PRIVATE_KEY_PEM: &[u8] = include_bytes!("../../tests/fixtures/identity/private_key.pem");
    const JWKS_JSON: &str = include_str!("../../tests/fixtures/identity/jwks.json");

    const ISSUER: &str = "https://id.example.com/";
    const AUDIENCE: &str = "seiva-api";

    fn jwks() -> JwkSet {
        serde_json::from_str(JWKS_JSON).expect("the fixture JWKS parses")
    }

    fn authenticator() -> JwtAuthenticator {
        JwtAuthenticator::new(jwks(), ISSUER, AUDIENCE)
    }

    /// Signs `claims` with the fixture RSA key under the matching `kid`.
    fn sign(alg: Algorithm, kid: Option<&str>, claims: &Value) -> String {
        let mut header = Header::new(alg);
        header.kid = kid.map(str::to_string);
        let key = EncodingKey::from_rsa_pem(PRIVATE_KEY_PEM).expect("fixture key loads");
        encode(&header, claims, &key).expect("signing succeeds")
    }

    #[test]
    fn the_expiry_comes_back_with_the_principal() {
        let claims = valid_claims();
        let token = sign(Algorithm::RS256, Some("test-key-1"), &claims);
        let (principal, until) = authenticator().authenticate_until(&token).unwrap();
        assert_eq!(principal.subject, "alice");
        let exp = Duration::from_secs(claims["exp"].as_u64().unwrap());
        assert_eq!(until, UNIX_EPOCH + exp);
    }

    fn valid_claims() -> Value {
        json!({
            "sub": "alice",
            "iss": ISSUER,
            "aud": AUDIENCE,
            "exp": get_current_timestamp() + 3600,
            "tenant": "acme",
            "permissions": ["notes.read", "notes.create"],
        })
    }

    fn empty_jwks() -> JwkSet {
        serde_json::from_str(r#"{"keys":[]}"#).expect("an empty JWKS parses")
    }

    #[test]
    fn a_cached_set_replaces_the_keys_the_verifier_was_built_with() {
        // The deployment booted with a set that does not hold the signing key —
        // which is what a key rollover at the identity provider looks like from
        // here: a `kid` nobody has ever heard of.
        let cache = Arc::new(crate::identity::jwks::JwksCache::new(
            empty_jwks(),
            crate::identity::jwks::JwksPolicy::default(),
        ));
        let auth =
            JwtAuthenticator::new(jwks(), ISSUER, AUDIENCE).with_jwks_cache(Arc::clone(&cache));
        let token = sign(Algorithm::RS256, Some("test-key-1"), &valid_claims());

        assert_eq!(
            auth.authenticate(&token),
            Err(AuthError::InvalidToken),
            "the cache is now the only answer to which keys this service trusts, \
             so the set passed to `new` no longer verifies anything"
        );
        assert!(
            !cache.note_unknown_kid(),
            "and the refused request nudged the cache, so this is not the first"
        );

        // The refresh lands.
        cache.install(jwks(), std::time::SystemTime::UNIX_EPOCH);

        let principal = auth
            .authenticate(&token)
            .expect("the same token, against the refreshed set");
        assert_eq!(principal.subject, "alice");
        assert!(
            cache.note_unknown_kid(),
            "a successful verification leaves no nudge behind"
        );
    }

    #[test]
    fn an_unknown_kid_against_a_fixed_set_nudges_nothing() {
        // The control: the fixed path must not have grown a dependency on a
        // cache, and a verifier built the old way behaves exactly as it did.
        let auth = authenticator();
        let token = sign(Algorithm::RS256, Some("rotated-key-2"), &valid_claims());
        assert_eq!(auth.authenticate(&token), Err(AuthError::InvalidToken));
    }

    #[test]
    fn a_valid_token_maps_claims_to_a_principal() {
        let token = sign(Algorithm::RS256, Some("test-key-1"), &valid_claims());
        let p = authenticator().authenticate(&token).expect("valid token");
        assert_eq!(p.subject, "alice");
        assert_eq!(p.tenant.as_deref(), Some("acme"));
        assert!(p.has("notes.read") && p.has("notes.create"));
    }

    #[test]
    fn a_tampered_signature_is_rejected() {
        let token = sign(Algorithm::RS256, Some("test-key-1"), &valid_claims());
        // Flip the last character of the signature segment.
        let mut bytes = token.into_bytes();
        let last = bytes.last_mut().unwrap();
        *last = if *last == b'A' { b'B' } else { b'A' };
        let tampered = String::from_utf8(bytes).unwrap();
        assert_eq!(
            authenticator().authenticate(&tampered),
            Err(AuthError::InvalidToken)
        );
    }

    #[test]
    fn the_wrong_audience_is_rejected() {
        let mut claims = valid_claims();
        claims["aud"] = json!("someone-else");
        let token = sign(Algorithm::RS256, Some("test-key-1"), &claims);
        assert_eq!(
            authenticator().authenticate(&token),
            Err(AuthError::InvalidToken)
        );
    }

    #[test]
    fn the_wrong_issuer_is_rejected() {
        let mut claims = valid_claims();
        claims["iss"] = json!("https://evil.example/");
        let token = sign(Algorithm::RS256, Some("test-key-1"), &claims);
        assert_eq!(
            authenticator().authenticate(&token),
            Err(AuthError::InvalidToken)
        );
    }

    #[test]
    fn a_token_without_iss_aud_or_sub_is_rejected() {
        // jsonwebtoken skips `iss`/`aud` when the claim is absent; a token the same
        // IdP signed for another purpose must not pass for lacking them.
        for missing in ["iss", "aud", "sub"] {
            let mut claims = valid_claims();
            claims.as_object_mut().unwrap().remove(missing);
            let token = sign(Algorithm::RS256, Some("test-key-1"), &claims);
            assert_eq!(
                authenticator().authenticate(&token),
                Err(AuthError::InvalidToken),
                "a token without `{missing}` was accepted"
            );
        }
    }

    #[test]
    fn an_expired_token_is_rejected() {
        let mut claims = valid_claims();
        // Well past the default 60s leeway, so it is unambiguously expired.
        claims["exp"] = json!(get_current_timestamp() - 3600);
        let token = sign(Algorithm::RS256, Some("test-key-1"), &claims);
        assert_eq!(
            authenticator().authenticate(&token),
            Err(AuthError::InvalidToken)
        );
    }

    #[test]
    fn an_unknown_key_id_is_rejected() {
        let token = sign(Algorithm::RS256, Some("some-other-kid"), &valid_claims());
        assert_eq!(
            authenticator().authenticate(&token),
            Err(AuthError::InvalidToken)
        );
    }

    #[test]
    fn a_disallowed_algorithm_is_rejected() {
        // An HS256 token (shared-secret) must be refused: the allowlist is
        // RS256/ES256, so algorithm confusion never reaches signature checking.
        let mut header = Header::new(Algorithm::HS256);
        header.kid = Some("test-key-1".to_string());
        let token = encode(
            &header,
            &valid_claims(),
            &EncodingKey::from_secret(b"attacker-chosen-secret"),
        )
        .unwrap();
        assert_eq!(
            authenticator().authenticate(&token),
            Err(AuthError::InvalidToken)
        );
    }

    #[test]
    fn an_empty_bearer_is_missing_credentials() {
        assert_eq!(
            authenticator().authenticate(""),
            Err(AuthError::MissingCredentials)
        );
    }

    #[test]
    fn permissions_fall_back_to_the_scope_claim() {
        let mut claims = valid_claims();
        claims.as_object_mut().unwrap().remove("permissions");
        claims["scope"] = json!("notes.read notes.delete");
        let token = sign(Algorithm::RS256, Some("test-key-1"), &claims);
        let p = authenticator().authenticate(&token).expect("valid");
        assert!(p.has("notes.read") && p.has("notes.delete"));
    }

    /// The token library is pinned at or above the version that fixed
    /// GHSA-h395-gr6q-cpjc (type confusion → authorization bypass), and the
    /// crypto backend is named explicitly.
    ///
    /// Neither half is caught by anything else. `cargo deny` reads RustSec, which
    /// has no entry for that advisory, so a requirement loosened back to `"10"`
    /// would resolve 10.0–10.2 — still vulnerable — with every gate green. And a
    /// requirement that drops the backend feature COMPILES: the panic
    /// ("Could not automatically determine the process-level CryptoProvider")
    /// only happens at the first verification, in production.
    #[test]
    fn the_token_library_is_pinned_above_the_advisory_and_names_its_backend() {
        let manifest = include_str!("../../Cargo.toml");
        let line = manifest
            .lines()
            .find(|l| l.starts_with("jsonwebtoken = "))
            .expect("`seiva` depends on jsonwebtoken");

        // Either form: `jsonwebtoken = "10.4"` or
        // `jsonwebtoken = { version = "10.4", … }`.
        let after = line
            .split("version = \"")
            .nth(1)
            .or_else(|| line.split("= \"").nth(1));
        let req = after
            .and_then(|rest| rest.split('"').next())
            .expect("the dependency carries an explicit version requirement");
        let mut parts = req.split('.');
        let major: u32 = parts.next().unwrap_or("0").parse().unwrap_or(0);
        let minor: u32 = parts.next().unwrap_or("0").parse().unwrap_or(0);
        assert!(
            (major, minor) >= (10, 3),
            "jsonwebtoken {req} is below 10.3, which fixed GHSA-h395-gr6q-cpjc \
             (type confusion → authorization bypass): {line}"
        );

        assert!(
            line.contains("aws_lc_rs") || line.contains("rust_crypto"),
            "from 10.x the crypto backend is a required choice; without one this \
             crate compiles and panics at the first verification: {line}"
        );
    }
}
