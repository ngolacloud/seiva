//! Google Cloud KMS (feature `kms-gcp`): the data key is made here and encrypted by
//! a symmetric `ENCRYPT_DECRYPT` key (`:encrypt` / `:decrypt`) with additional
//! authenticated data, so a wrapped data key opens only for the purpose it was
//! wrapped for. The wrapped form, `gcp:v<version>:<ciphertext>`, records the key
//! version that encrypted it: after the primary version changes, the next
//! [`RingKeeper::load`](crate::kms::RingKeeper::load) re-wraps the ring with it.
//!
//! Access tokens: a token file (re-read at every call), a service-account key
//! (an RS256 JWT exchanged at its `token_uri`) or the metadata server (GKE
//! Workload Identity, Compute Engine, Cloud Run). A token is kept until a minute
//! before it expires, and dropped (one new token, one retry) on a 401.
//!
//! The minimum role on the key: `roles/cloudkms.cryptoKeyEncrypterDecrypter`.
//! [`KeyWrapper::health`] encrypts a fixed probe, so it is one billable call.
//!
//! The wrapped form is dxstorage's: set [`GcpConfig::with_aad`] to
//! `b"dxstorage-data-key"` to open the data keys of a dxstorage ring.

use std::path::PathBuf;
use std::time::Duration;

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::kms::http::{
    access_token, bearer, check_url, client, read_secret_file, send_json, CallError, Plain,
    TokenCache,
};
use crate::kms::keeper::retry_until;
use crate::kms::{DataKey, GeneratedKey, KeyWrapper, KmsError};

/// The public Cloud KMS endpoint.
pub const GCP_KMS_ENDPOINT: &str = "https://cloudkms.googleapis.com";
/// The metadata server's host name inside Google Cloud.
pub const GCE_METADATA_HOST: &str = "metadata.google.internal";
/// The associated data a data key is encrypted with, unless configured.
pub const GCP_DATA_KEY_AAD: &[u8] = b"seiva-kms-data-key";

const SCOPE: &str = "https://www.googleapis.com/auth/cloudkms";
const GOOGLE_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
const HEALTH_AAD: &[u8] = b"seiva-kms-health";

/// How this process gets an access token for Cloud KMS.
#[derive(Clone)]
#[non_exhaustive]
pub enum GcpAuth {
    /// A token kept fresh by something else (a sidecar, a test), read from this
    /// file at every call.
    TokenFile(PathBuf),
    /// A service-account key file (the JSON Google issues; `type` must be
    /// `service_account`). Prefer the metadata server where there is one.
    ServiceAccount(PathBuf),
    /// The metadata server at `host` (GKE Workload Identity, Compute Engine,
    /// Cloud Run). Plain HTTP, as the metadata server only speaks it.
    Metadata {
        /// `metadata.google.internal`, or `host:port` for an emulator.
        host: String,
    },
}

impl GcpAuth {
    /// The metadata server at [`GCE_METADATA_HOST`].
    pub fn metadata() -> Self {
        GcpAuth::Metadata {
            host: GCE_METADATA_HOST.into(),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            GcpAuth::TokenFile(_) => "token-file",
            GcpAuth::ServiceAccount(_) => "service-account",
            GcpAuth::Metadata { .. } => "metadata",
        }
    }
}

impl std::fmt::Debug for GcpAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Google Cloud KMS settings.
#[derive(Clone, Debug)]
pub struct GcpConfig {
    /// The key:
    /// `projects/<p>/locations/<l>/keyRings/<r>/cryptoKeys/<k>` (no version).
    pub key: String,
    /// The API endpoint ([`GCP_KMS_ENDPOINT`]; `http` only on loopback).
    pub endpoint: String,
    /// How to get a token.
    pub auth: GcpAuth,
    /// The associated data data keys are encrypted with ([`GCP_DATA_KEY_AAD`]).
    pub aad: Vec<u8>,
    /// An extra CA (PEM bundle) trusted for the endpoint and token URI.
    pub ca_file: Option<PathBuf>,
    /// The timeout of one call.
    pub request_timeout: Duration,
}

impl GcpConfig {
    /// `key` on the public endpoint, with the default associated data and 15 s
    /// calls.
    pub fn new(key: impl Into<String>, auth: GcpAuth) -> Self {
        Self {
            key: key.into(),
            endpoint: GCP_KMS_ENDPOINT.into(),
            auth,
            aad: GCP_DATA_KEY_AAD.to_vec(),
            ca_file: None,
            request_timeout: Duration::from_secs(15),
        }
    }

    /// Another endpoint (a regional or private one, an emulator).
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = endpoint.into();
        self
    }

    /// Other associated data for the data keys (dxstorage's is
    /// `b"dxstorage-data-key"`).
    pub fn with_aad(mut self, aad: impl Into<Vec<u8>>) -> Self {
        self.aad = aad.into();
        self
    }

    /// Trust this CA bundle (PEM) too.
    pub fn with_ca_file(mut self, ca: impl Into<PathBuf>) -> Self {
        self.ca_file = Some(ca.into());
        self
    }
}

/// A segment of a Cloud KMS resource name: letters, digits, `-`, `_`, and (for
/// a domain-scoped project) `.` and `:`, never a `.`/`..` segment.
fn name_segment_ok(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// `projects/<p>/locations/<l>/keyRings/<r>/cryptoKeys/<k>`, every segment safe.
fn key_name_ok(key: &str) -> bool {
    let parts: Vec<&str> = key.split('/').collect();
    parts.len() == 8
        && parts[0] == "projects"
        && parts[2] == "locations"
        && parts[4] == "keyRings"
        && parts[6] == "cryptoKeys"
        && [1, 3, 5, 7].iter().all(|&i| name_segment_ok(parts[i]))
}

/// `gcp:v3:<ciphertext>` → (3, ciphertext).
fn parse_wrapped(w: &str) -> Result<(u64, &str), KmsError> {
    let bad = || KmsError::BadSealed("not a Google Cloud KMS wrapped key".into());
    let (v, ct) = w
        .strip_prefix("gcp:v")
        .and_then(|r| r.split_once(':'))
        .ok_or_else(bad)?;
    let v = v.parse().map_err(|_| bad())?;
    if ct.is_empty() || STANDARD.decode(ct).is_err() {
        return Err(bad());
    }
    Ok((v, ct))
}

/// `<key>/cryptoKeyVersions/3` → 3, for the key that was asked.
fn version_of(name: &str, key: &str) -> Result<u64, KmsError> {
    name.strip_prefix(key)
        .and_then(|r| r.strip_prefix("/cryptoKeyVersions/"))
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| {
            KmsError::Malformed(format!(
                "Google Cloud KMS answered for {name:?}, not a version of the key asked"
            ))
        })
}

/// An RS256-signed JWT asking `token_uri` for a Cloud KMS token of the service
/// account `sa` (its key file, parsed).
fn service_account_jwt(sa: &Value, token_uri: &str, now: u64) -> Result<String, KmsError> {
    let email = sa["client_email"]
        .as_str()
        .ok_or_else(|| KmsError::Config("the service-account key has no client_email".into()))?;
    let pem = sa["private_key"]
        .as_str()
        .ok_or_else(|| KmsError::Config("the service-account key has no private_key".into()))?;
    let b64: Zeroizing<String> = Zeroizing::new(
        pem.lines()
            .filter(|l| !l.starts_with("-----"))
            .collect::<Vec<_>>()
            .concat(),
    );
    let der = Zeroizing::new(STANDARD.decode(b64.trim()).map_err(|_| {
        KmsError::Config("the service-account private_key is not a PEM key".into())
    })?);
    let pair = ring::signature::RsaKeyPair::from_pkcs8(&der)
        .map_err(|e| KmsError::Config(format!("the service-account private_key: {e}")))?;
    let mut header = json!({ "alg": "RS256", "typ": "JWT" });
    if let Some(kid) = sa["private_key_id"].as_str() {
        header["kid"] = json!(kid);
    }
    let claims = json!({
        "iss": email,
        "scope": SCOPE,
        "aud": token_uri,
        "iat": now,
        "exp": now + 3600,
    });
    let signing = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let mut sig = vec![0u8; pair.public().modulus_len()];
    pair.sign(
        &ring::signature::RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        signing.as_bytes(),
        &mut sig,
    )
    .map_err(|_| KmsError::Config("signing the service-account JWT failed".into()))?;
    Ok(format!("{signing}.{}", URL_SAFE_NO_PAD.encode(sig)))
}

/// The Google Cloud KMS [`KeyWrapper`].
pub struct GcpKms {
    cfg: GcpConfig,
    endpoint: String,
    http: reqwest::Client,
    tokens: TokenCache,
}

impl std::fmt::Debug for GcpKms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GcpKms")
            .field("endpoint", &self.endpoint)
            .field("key", &self.cfg.key)
            .field("auth", &self.cfg.auth)
            .finish_non_exhaustive()
    }
}

impl GcpKms {
    /// Checks the settings and builds the HTTPS client (no call yet: see
    /// [`Self::wait_ready`]).
    pub fn new(cfg: GcpConfig) -> Result<Self, KmsError> {
        if !key_name_ok(&cfg.key) {
            return Err(KmsError::Config(format!(
                "Google Cloud KMS key {:?} must be projects/<p>/locations/<l>/keyRings/<r>/cryptoKeys/<k>",
                cfg.key
            )));
        }
        let u = check_url(
            &cfg.endpoint,
            "Google Cloud KMS endpoint",
            Plain::LoopbackOnly,
        )?;
        if !u.path().trim_end_matches('/').is_empty() {
            return Err(KmsError::Config(format!(
                "Google Cloud KMS endpoint {:?} must have no path",
                cfg.endpoint
            )));
        }
        if cfg.aad.is_empty() {
            return Err(KmsError::Config(
                "the associated data of the data keys may not be empty".into(),
            ));
        }
        if let GcpAuth::Metadata { host } = &cfg.auth {
            let u = check_url(&format!("http://{host}"), "metadata host", Plain::Allowed)?;
            if u.path() != "/" {
                return Err(KmsError::Config(format!(
                    "metadata host {host:?} must be a host[:port]"
                )));
            }
        }
        Ok(Self {
            endpoint: cfg.endpoint.trim_end_matches('/').to_string(),
            http: client(
                cfg.ca_file.as_deref(),
                cfg.request_timeout,
                "Google Cloud KMS",
            )?,
            cfg,
            tokens: TokenCache::default(),
        })
    }

    /// Waits until Cloud KMS is reachable and this process may use the key
    /// ([`KeyWrapper::health`]), retrying until `timeout`. Fails closed.
    pub async fn wait_ready(&self, timeout: Duration) -> Result<(), KmsError> {
        retry_until(timeout, || self.health()).await
    }

    /// An access token: from the file, the cache, or a new one (`fresh` skips
    /// the cache).
    async fn token(&self, fresh: bool) -> Result<Zeroizing<String>, KmsError> {
        if let GcpAuth::TokenFile(f) = &self.cfg.auth {
            return read_secret_file(f, "Google access token file");
        }
        if fresh {
            self.tokens.clear();
        } else if let Some(t) = self.tokens.get() {
            return Ok(t);
        }
        let v = match &self.cfg.auth {
            GcpAuth::TokenFile(_) => unreachable!("handled above"),
            GcpAuth::ServiceAccount(f) => {
                let raw = read_secret_file(f, "service-account key")?;
                let sa: Value = serde_json::from_str(&raw).map_err(|e| {
                    KmsError::Config(format!(
                        "the service-account key {} is not JSON: {e}",
                        f.display()
                    ))
                })?;
                if sa["type"] != "service_account" {
                    return Err(KmsError::Config(format!(
                        "{} is not a service-account key (with Workload Identity use the metadata server)",
                        f.display()
                    )));
                }
                let token_uri = sa["token_uri"].as_str().unwrap_or(GOOGLE_TOKEN_URI);
                check_url(token_uri, "service-account token_uri", Plain::LoopbackOnly)?;
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let jwt = Zeroizing::new(service_account_jwt(&sa, token_uri, now)?);
                send_json(
                    self.http.post(token_uri).form(&[
                        ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                        ("assertion", jwt.as_str()),
                    ]),
                    "Google token",
                )
                .await
                .map_err(|e| e.err)?
            }
            GcpAuth::Metadata { host } => send_json(
                self.http
                    .get(format!(
                        "http://{host}/computeMetadata/v1/instance/service-accounts/default/token"
                    ))
                    .header("Metadata-Flavor", "Google"),
                "Google metadata server token",
            )
            .await
            .map_err(|e| e.err)?,
        };
        access_token(&v, &self.tokens, "Google")
    }

    /// `POST /v1/<key>:<op>`; a 401 with a cached token gets a new token and
    /// retries once.
    async fn call(&self, key: &str, op: &str, body: Value) -> Result<Value, KmsError> {
        let url = format!("{}/v1/{key}:{op}", self.endpoint);
        let what = format!("Google Cloud KMS {op}");
        let token = self.token(false).await?;
        let rb = self
            .http
            .post(&url)
            .header("authorization", bearer(&token)?);
        match send_json(rb.json(&body), &what).await {
            Ok(v) => Ok(v),
            Err(CallError {
                status: Some(401), ..
            }) if !matches!(self.cfg.auth, GcpAuth::TokenFile(_)) => {
                let token = self.token(true).await?;
                let rb = self
                    .http
                    .post(&url)
                    .header("authorization", bearer(&token)?);
                send_json(rb.json(&body), &what).await.map_err(|e| e.err)
            }
            Err(e) => Err(e.err),
        }
    }

    /// Encrypts `plain` with the configured key: (primary version, ciphertext).
    async fn encrypt(&self, plain: &[u8], aad: &[u8]) -> Result<(u64, String), KmsError> {
        let b64 = Zeroizing::new(STANDARD.encode(plain));
        let v = self
            .call(
                &self.cfg.key,
                "encrypt",
                json!({
                    "plaintext": b64.as_str(),
                    "additionalAuthenticatedData": STANDARD.encode(aad),
                }),
            )
            .await?;
        let version = version_of(v["name"].as_str().unwrap_or(""), &self.cfg.key)?;
        let ct = v["ciphertext"]
            .as_str()
            .filter(|c| !c.is_empty() && STANDARD.decode(c).is_ok())
            .ok_or_else(|| KmsError::Malformed("Google Cloud KMS returned no ciphertext".into()))?;
        Ok((version, ct.to_string()))
    }

    async fn wrap(&self, plain: &DataKey) -> Result<String, KmsError> {
        let (version, ct) = self.encrypt(plain.expose(), &self.cfg.aad).await?;
        Ok(format!("gcp:v{version}:{ct}"))
    }
}

#[async_trait::async_trait]
impl KeyWrapper for GcpKms {
    fn provider(&self) -> &'static str {
        "gcp"
    }

    fn kek_id(&self) -> &str {
        &self.cfg.key
    }

    async fn generate(&self) -> Result<GeneratedKey, KmsError> {
        let plain = DataKey::random()?;
        let wrapped = self.wrap(&plain).await?;
        Ok(GeneratedKey { plain, wrapped })
    }

    async fn unwrap(&self, kek_id: &str, wrapped: &str) -> Result<DataKey, KmsError> {
        crate::kms::wrapper::require_configured_kek("Google Cloud KMS", &self.cfg.key, kek_id)?;
        if !key_name_ok(kek_id) {
            return Err(KmsError::Config(format!(
                "invalid Google Cloud KMS key {kek_id:?}"
            )));
        }
        let (_, ct) = parse_wrapped(wrapped)?;
        let v = self
            .call(
                kek_id,
                "decrypt",
                json!({
                    "ciphertext": ct,
                    "additionalAuthenticatedData": STANDARD.encode(&self.cfg.aad),
                }),
            )
            .await?;
        let plain = Zeroizing::new(
            v["plaintext"]
                .as_str()
                .and_then(|p| STANDARD.decode(p).ok())
                .ok_or_else(|| {
                    KmsError::Malformed("Google Cloud KMS returned no valid plaintext".into())
                })?,
        );
        DataKey::from_slice(&plain, "Google Cloud KMS")
    }

    /// Encrypts again with the configured key: a different version than the
    /// stored form's is a re-wrap. A key wrapped by another Cloud KMS key is
    /// left as it is (the ring records which key wrapped it).
    async fn rewrap(
        &self,
        kek_id: &str,
        wrapped: &str,
        plain: &DataKey,
    ) -> Result<Option<String>, KmsError> {
        if kek_id != self.cfg.key {
            return Ok(None);
        }
        let (old, _) = parse_wrapped(wrapped)?;
        let fresh = self.wrap(plain).await?;
        Ok((parse_wrapped(&fresh)?.0 != old).then_some(fresh))
    }

    /// A token is obtained and the key encrypts a fixed probe (the
    /// encrypter/decrypter role cannot read the key's metadata).
    async fn health(&self) -> Result<(), KmsError> {
        self.encrypt(b"seiva-kms-health", HEALTH_AAD)
            .await
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "projects/p-1/locations/europe-west1/keyRings/r/cryptoKeys/k";

    #[test]
    fn names_and_wrapped_forms() {
        assert!(key_name_ok(KEY));
        assert!(key_name_ok(
            "projects/example.com:p/locations/global/keyRings/r_1/cryptoKeys/k-2"
        ));
        assert!(!key_name_ok(&format!("{KEY}/cryptoKeyVersions/1")));
        assert!(!key_name_ok(
            "projects/p/locations/l/keyRings/r/cryptoKeys/.."
        ));
        assert!(!key_name_ok(
            "projects/p/locations/l/keyRings/r/cryptoKeys/k?x"
        ));
        assert!(!key_name_ok("projects/p/locations/l/keyRings/r/secrets/k"));
        assert_eq!(parse_wrapped("gcp:v3:Q2lwaGVy").unwrap(), (3, "Q2lwaGVy"));
        assert!(parse_wrapped("vault:v3:x").is_err());
        assert!(parse_wrapped("gcp:vx:Q2lw").is_err());
        assert!(parse_wrapped("gcp:v1:").is_err());
        assert!(parse_wrapped("gcp:v1:not base64!").is_err());
        assert_eq!(
            version_of(&format!("{KEY}/cryptoKeyVersions/12"), KEY).unwrap(),
            12
        );
        assert!(version_of(KEY, KEY).is_err());
        assert!(version_of("projects/x/cryptoKeyVersions/1", KEY).is_err());
    }

    #[test]
    fn settings_are_checked() {
        let cfg = || GcpConfig::new(KEY, GcpAuth::metadata());
        assert!(GcpKms::new(cfg()).is_ok());
        assert!(GcpKms::new(cfg().with_endpoint("http://127.0.0.1:9")).is_ok());
        assert!(GcpKms::new(cfg().with_endpoint("http://kms.example.com")).is_err());
        assert!(GcpKms::new(cfg().with_endpoint("https://kms.example.com/v1")).is_err());
        assert!(GcpKms::new(cfg().with_aad(Vec::new())).is_err());
        assert!(GcpKms::new(GcpConfig::new("k", GcpAuth::metadata())).is_err());
        let bad_host = GcpConfig::new(
            KEY,
            GcpAuth::Metadata {
                host: "h/x?y".into(),
            },
        );
        assert!(GcpKms::new(bad_host).is_err());
        let g = GcpKms::new(cfg()).unwrap();
        assert_eq!(g.provider(), "gcp");
        assert_eq!(g.kek_id(), KEY);
        assert!(!format!("{g:?}").contains("private"));
    }

    #[tokio::test]
    async fn unreachable_is_transient_and_foreign_keys_are_not_rewrapped() {
        let dir = std::env::temp_dir().join(format!("seiva-kms-gcp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tok = dir.join("token");
        std::fs::write(&tok, "ya29.t\n").unwrap();
        let g = GcpKms::new(
            GcpConfig::new(KEY, GcpAuth::TokenFile(tok)).with_endpoint("http://127.0.0.1:1"),
        )
        .unwrap();
        let e = g.generate().await.unwrap_err();
        assert!(e.is_transient(), "{e}");
        // Another key's entry: no call, no re-wrap.
        let other = "projects/p/locations/l/keyRings/r/cryptoKeys/other";
        assert_eq!(
            g.rewrap(other, "gcp:v1:Q2lw", &DataKey::from_bytes([1; 32]))
                .await
                .unwrap(),
            None
        );
        assert!(matches!(
            g.unwrap("../../x", "gcp:v1:Q2lw").await,
            Err(KmsError::Config(_))
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
