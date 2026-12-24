//! Azure Key Vault or Managed HSM (feature `kms-azure`): the data key is made here
//! and wrapped by the newest version of the key (`GET keys/<name>`, then
//! `wrapkey`; `RSA-OAEP-256` by default). The wrapped form,
//! `azure:<algorithm>:<version>:<value>`, records the algorithm and the key
//! version: after a new key version, the next
//! [`RingKeeper::load`](crate::kms::RingKeeper::load) re-wraps the ring with it.
//!
//! Access tokens (Microsoft Entra ID): a token file (re-read at every call), AKS
//! **workload identity** (the federated token), a service principal's **client
//! secret**, or a **managed identity** (IMDS). A token is kept until a minute
//! before it expires, and dropped (one new token, one retry) on a 401.
//!
//! The minimum role on the key: *Key Vault Crypto Service Encryption User*
//! (get, wrap key, unwrap key). [`KeyWrapper::health`] reads the key.
//!
//! The bearer token goes only to the configured key URL: a ring entry naming
//! another key URL is refused, so a row written by somebody else cannot send
//! the token to their host. The wrapped form is dxstorage's.

use std::path::PathBuf;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::kms::http::{
    access_token, bearer, check_url, client, read_secret_file, send_json, CallError, Plain,
    TokenCache,
};
use crate::kms::keeper::retry_until;
use crate::kms::{DataKey, GeneratedKey, KeyWrapper, KmsError};

/// Microsoft Entra ID in the public cloud.
pub const AZURE_AUTHORITY: &str = "https://login.microsoftonline.com";
/// The Azure Instance Metadata Service.
pub const AZURE_IMDS: &str = "http://169.254.169.254";
/// The key-wrap algorithms accepted: RSA-OAEP(-256) for RSA keys, AES key wrap
/// for Managed HSM `oct-HSM` keys, and the RSA-AES wraps of Managed HSM.
pub const AZURE_ALGORITHMS: &[&str] = &[
    "RSA-OAEP-256",
    "RSA-OAEP",
    "A256KW",
    "A192KW",
    "A128KW",
    "RSA_AES_KEY_WRAP_256",
    "RSA_AES_KEY_WRAP_384",
    "CKM_RSA_AES_KEY_WRAP",
];

const API: (&str, &str) = ("api-version", "7.4");

/// How this process gets a Microsoft Entra token for Key Vault.
#[derive(Clone)]
#[non_exhaustive]
pub enum AzureAuth {
    /// A token kept fresh by something else, read from this file at every call.
    TokenFile(PathBuf),
    /// AKS workload identity: the federated service-account token, exchanged
    /// for an Entra token of the app `client_id`.
    WorkloadIdentity {
        /// `https://login.microsoftonline.com` (or a sovereign cloud's).
        authority: String,
        /// The directory (tenant) id.
        tenant: String,
        /// The application (client) id.
        client_id: String,
        /// The federated token file (`AZURE_FEDERATED_TOKEN_FILE`), read at
        /// every exchange.
        token_file: PathBuf,
    },
    /// A service principal with a client secret.
    ClientSecret {
        /// `https://login.microsoftonline.com` (or a sovereign cloud's).
        authority: String,
        /// The directory (tenant) id.
        tenant: String,
        /// The application (client) id.
        client_id: String,
        /// The client secret (wiped on drop, never printed).
        secret: Zeroizing<String>,
    },
    /// A managed identity, from IMDS.
    ManagedIdentity {
        /// [`AZURE_IMDS`] (plain HTTP, link-local).
        endpoint: String,
        /// A user-assigned identity's client id; `None` for the system one.
        client_id: Option<String>,
    },
}

impl AzureAuth {
    /// Workload identity from the variables AKS injects: `AZURE_TENANT_ID`,
    /// `AZURE_CLIENT_ID`, `AZURE_FEDERATED_TOKEN_FILE` and, if set,
    /// `AZURE_AUTHORITY_HOST`.
    pub fn workload_identity_from_env() -> Result<Self, KmsError> {
        let var = |n: &str| {
            std::env::var(n)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| KmsError::Config(format!("{n} is not set (workload identity)")))
        };
        Ok(AzureAuth::WorkloadIdentity {
            authority: std::env::var("AZURE_AUTHORITY_HOST")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| AZURE_AUTHORITY.into()),
            tenant: var("AZURE_TENANT_ID")?,
            client_id: var("AZURE_CLIENT_ID")?,
            token_file: var("AZURE_FEDERATED_TOKEN_FILE")?.into(),
        })
    }

    /// A service principal's client secret, in the public cloud.
    pub fn client_secret(
        tenant: impl Into<String>,
        client_id: impl Into<String>,
        secret: impl Into<String>,
    ) -> Self {
        AzureAuth::ClientSecret {
            authority: AZURE_AUTHORITY.into(),
            tenant: tenant.into(),
            client_id: client_id.into(),
            secret: Zeroizing::new(secret.into()),
        }
    }

    /// A managed identity at [`AZURE_IMDS`] (`client_id` for a user-assigned
    /// one).
    pub fn managed_identity(client_id: Option<String>) -> Self {
        AzureAuth::ManagedIdentity {
            endpoint: AZURE_IMDS.into(),
            client_id,
        }
    }

    fn name(&self) -> &'static str {
        match self {
            AzureAuth::TokenFile(_) => "token-file",
            AzureAuth::WorkloadIdentity { .. } => "workload-identity",
            AzureAuth::ClientSecret { .. } => "client-secret",
            AzureAuth::ManagedIdentity { .. } => "managed-identity",
        }
    }
}

impl std::fmt::Debug for AzureAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Azure Key Vault / Managed HSM settings.
#[derive(Clone, Debug)]
pub struct AzureConfig {
    /// The key, without a version: `https://<vault>.vault.azure.net/keys/<name>`
    /// or `https://<hsm>.managedhsm.azure.net/keys/<name>` (`http` only on
    /// loopback).
    pub key_url: String,
    /// The wrap algorithm, one of [`AZURE_ALGORITHMS`] (`RSA-OAEP-256`).
    pub algorithm: String,
    /// How to get a token.
    pub auth: AzureAuth,
    /// An extra CA (PEM bundle) trusted for the vault and the authority.
    pub ca_file: Option<PathBuf>,
    /// The timeout of one call.
    pub request_timeout: Duration,
}

impl AzureConfig {
    /// `key_url` with `RSA-OAEP-256` and 15 s calls.
    pub fn new(key_url: impl Into<String>, auth: AzureAuth) -> Self {
        Self {
            key_url: key_url.into(),
            algorithm: "RSA-OAEP-256".into(),
            auth,
            ca_file: None,
            request_timeout: Duration::from_secs(15),
        }
    }

    /// Another wrap algorithm (one of [`AZURE_ALGORITHMS`]).
    pub fn with_algorithm(mut self, algorithm: impl Into<String>) -> Self {
        self.algorithm = algorithm.into();
        self
    }

    /// Trust this CA bundle (PEM) too.
    pub fn with_ca_file(mut self, ca: impl Into<PathBuf>) -> Self {
        self.ca_file = Some(ca.into());
        self
    }
}

/// A tenant or client id: letters, digits, `-` and `.` (a GUID or a domain).
fn id_ok(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
}

/// A key version as Key Vault names them (32 hex digits; any alphanumerics).
fn version_ok(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// `azure:<alg>:<version>:<value>`, each part checked.
fn parse_wrapped(w: &str) -> Result<(&str, &str, &str), KmsError> {
    let mut it = w.splitn(4, ':');
    match (it.next(), it.next(), it.next(), it.next()) {
        (Some("azure"), Some(alg), Some(version), Some(value))
            if AZURE_ALGORITHMS.contains(&alg)
                && version_ok(version)
                && !value.is_empty()
                && URL_SAFE_NO_PAD.decode(value.trim_end_matches('=')).is_ok() =>
        {
            Ok((alg, version, value))
        }
        _ => Err(KmsError::BadSealed(
            "not an Azure Key Vault wrapped key".into(),
        )),
    }
}

/// The resource a token is asked for, from the vault's host.
fn resource_of(host: &str) -> &'static str {
    if host.ends_with(".managedhsm.azure.net") {
        "https://managedhsm.azure.net"
    } else if host.ends_with(".vault.azure.cn") {
        "https://vault.azure.cn"
    } else if host.ends_with(".vault.usgovcloudapi.net") {
        "https://vault.usgovcloudapi.net"
    } else {
        "https://vault.azure.net"
    }
}

/// The Azure Key Vault / Managed HSM [`KeyWrapper`].
pub struct AzureKms {
    cfg: AzureConfig,
    /// The checked key URL, no trailing slash.
    key_url: String,
    /// The key's name (the last path segment).
    key_name: String,
    resource: &'static str,
    http: reqwest::Client,
    tokens: TokenCache,
}

impl std::fmt::Debug for AzureKms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AzureKms")
            .field("key_url", &self.key_url)
            .field("algorithm", &self.cfg.algorithm)
            .field("auth", &self.cfg.auth)
            .finish_non_exhaustive()
    }
}

impl AzureKms {
    /// Checks the settings and builds the HTTPS client (no call yet: see
    /// [`Self::wait_ready`]).
    pub fn new(cfg: AzureConfig) -> Result<Self, KmsError> {
        let u = check_url(&cfg.key_url, "Azure key URL", Plain::LoopbackOnly)?;
        let segs: Vec<&str> = u.path().trim_end_matches('/').split('/').collect();
        let key_name = match segs.as_slice() {
            ["", "keys", name]
                if !name.is_empty()
                    && name.len() <= 127
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') =>
            {
                name.to_string()
            }
            _ => {
                return Err(KmsError::Config(format!(
                    "Azure key URL {:?} must be https://<vault>/keys/<name>, without a version",
                    cfg.key_url
                )))
            }
        };
        if !AZURE_ALGORITHMS.contains(&cfg.algorithm.as_str()) {
            return Err(KmsError::Config(format!(
                "Azure wrap algorithm {:?} is not one of {AZURE_ALGORITHMS:?}",
                cfg.algorithm
            )));
        }
        match &cfg.auth {
            AzureAuth::WorkloadIdentity {
                authority,
                tenant,
                client_id,
                ..
            }
            | AzureAuth::ClientSecret {
                authority,
                tenant,
                client_id,
                ..
            } => {
                check_url(authority, "Entra authority", Plain::LoopbackOnly)?;
                if !id_ok(tenant) || !id_ok(client_id) {
                    return Err(KmsError::Config(
                        "the Azure tenant and client ids must be GUIDs or domain names".into(),
                    ));
                }
            }
            AzureAuth::ManagedIdentity {
                endpoint,
                client_id,
            } => {
                check_url(endpoint, "IMDS endpoint", Plain::Allowed)?;
                if client_id.as_deref().is_some_and(|c| !id_ok(c)) {
                    return Err(KmsError::Config(
                        "the managed identity's client id must be a GUID".into(),
                    ));
                }
            }
            AzureAuth::TokenFile(_) => {}
        }
        let key_url = format!(
            "{}://{}{}",
            u.scheme(),
            u.host_str().unwrap_or_default(),
            u.port().map(|p| format!(":{p}")).unwrap_or_default()
        ) + &format!("/keys/{key_name}");
        Ok(Self {
            resource: resource_of(u.host_str().unwrap_or_default()),
            http: client(
                cfg.ca_file.as_deref(),
                cfg.request_timeout,
                "Azure Key Vault",
            )?,
            key_url,
            key_name,
            cfg,
            tokens: TokenCache::default(),
        })
    }

    /// Waits until Key Vault is reachable and this process may use the key
    /// ([`KeyWrapper::health`]), retrying until `timeout`. Fails closed.
    pub async fn wait_ready(&self, timeout: Duration) -> Result<(), KmsError> {
        retry_until(timeout, || self.health()).await
    }

    /// An access token: from the file, the cache, or a new one (`fresh` skips
    /// the cache).
    async fn token(&self, fresh: bool) -> Result<Zeroizing<String>, KmsError> {
        if let AzureAuth::TokenFile(f) = &self.cfg.auth {
            return read_secret_file(f, "Azure access token file");
        }
        if fresh {
            self.tokens.clear();
        } else if let Some(t) = self.tokens.get() {
            return Ok(t);
        }
        let scope = format!("{}/.default", self.resource);
        let entra = |authority: &str, tenant: &str| {
            format!(
                "{}/{tenant}/oauth2/v2.0/token",
                authority.trim_end_matches('/')
            )
        };
        let v = match &self.cfg.auth {
            AzureAuth::TokenFile(_) => unreachable!("handled above"),
            AzureAuth::WorkloadIdentity {
                authority,
                tenant,
                client_id,
                token_file,
            } => {
                let assertion = read_secret_file(token_file, "federated token file")?;
                send_json(
                    self.http.post(entra(authority, tenant)).form(&[
                        ("grant_type", "client_credentials"),
                        ("client_id", client_id.as_str()),
                        ("scope", scope.as_str()),
                        (
                            "client_assertion_type",
                            "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
                        ),
                        ("client_assertion", assertion.as_str()),
                    ]),
                    "Microsoft Entra token (workload identity)",
                )
                .await
            }
            AzureAuth::ClientSecret {
                authority,
                tenant,
                client_id,
                secret,
            } => {
                send_json(
                    self.http.post(entra(authority, tenant)).form(&[
                        ("grant_type", "client_credentials"),
                        ("client_id", client_id.as_str()),
                        ("scope", scope.as_str()),
                        ("client_secret", secret.as_str()),
                    ]),
                    "Microsoft Entra token (client secret)",
                )
                .await
            }
            AzureAuth::ManagedIdentity {
                endpoint,
                client_id,
            } => {
                let mut q = vec![("api-version", "2018-02-01"), ("resource", self.resource)];
                if let Some(c) = client_id {
                    q.push(("client_id", c.as_str()));
                }
                send_json(
                    self.http
                        .get(format!(
                            "{}/metadata/identity/oauth2/token",
                            endpoint.trim_end_matches('/')
                        ))
                        .query(&q)
                        .header("Metadata", "true"),
                    "Azure managed identity token",
                )
                .await
            }
        }
        .map_err(|e| e.err)?;
        access_token(&v, &self.tokens, "Microsoft Entra")
    }

    /// A call to the vault (`body` → POST, none → GET); a 401 with a cached
    /// token gets a new token and retries once.
    async fn call(&self, url: &str, body: Option<&Value>, what: &str) -> Result<Value, KmsError> {
        let send = |token: Zeroizing<String>| async move {
            let rb = match body {
                Some(b) => self.http.post(url).json(b),
                None => self.http.get(url),
            };
            send_json(
                rb.query(&[API]).header("authorization", bearer(&token)?),
                what,
            )
            .await
        };
        match send(self.token(false).await?).await {
            Ok(v) => Ok(v),
            Err(CallError {
                status: Some(401), ..
            }) if !matches!(self.cfg.auth, AzureAuth::TokenFile(_)) => {
                send(self.token(true).await?).await.map_err(|e| e.err)
            }
            Err(e) => Err(e.err),
        }
    }

    /// The newest version of the key (`GET keys/<name>`).
    async fn current_version(&self) -> Result<String, KmsError> {
        let v = self
            .call(&self.key_url, None, "Azure Key Vault get key")
            .await?;
        let kid = v["key"]["kid"].as_str().unwrap_or("");
        let (path, version) = kid.rsplit_once('/').unwrap_or(("", ""));
        if !path.ends_with(&format!("/keys/{}", self.key_name)) || !version_ok(version) {
            return Err(KmsError::Malformed(format!(
                "Azure Key Vault returned no version of key {} (kid {kid:?})",
                self.key_name
            )));
        }
        Ok(version.to_string())
    }

    /// Wraps with the newest version of the key.
    async fn wrap(&self, plain: &DataKey) -> Result<String, KmsError> {
        let version = self.current_version().await?;
        let b64 = Zeroizing::new(URL_SAFE_NO_PAD.encode(plain.expose()));
        let v = self
            .call(
                &format!("{}/{version}/wrapkey", self.key_url),
                Some(&json!({ "alg": self.cfg.algorithm, "value": b64.as_str() })),
                "Azure Key Vault wrapkey",
            )
            .await?;
        let value = v["value"]
            .as_str()
            .map(|s| s.trim_end_matches('='))
            .filter(|s| !s.is_empty() && URL_SAFE_NO_PAD.decode(s).is_ok())
            .ok_or_else(|| KmsError::Malformed("Azure Key Vault returned no wrapped key".into()))?;
        Ok(format!("azure:{}:{version}:{value}", self.cfg.algorithm))
    }

    /// The token goes only to the configured key.
    fn check_kek(&self, kek_id: &str) -> Result<(), KmsError> {
        if kek_id.trim_end_matches('/') == self.key_url {
            Ok(())
        } else {
            Err(KmsError::Config(format!(
                "data key wrapped by Azure key {kek_id:?}, but the configured key is {:?}: the token is only sent to the configured key",
                self.key_url
            )))
        }
    }
}

#[async_trait::async_trait]
impl KeyWrapper for AzureKms {
    fn provider(&self) -> &'static str {
        "azure"
    }

    fn kek_id(&self) -> &str {
        &self.key_url
    }

    async fn generate(&self) -> Result<GeneratedKey, KmsError> {
        let plain = DataKey::random()?;
        let wrapped = self.wrap(&plain).await?;
        Ok(GeneratedKey { plain, wrapped })
    }

    async fn unwrap(&self, kek_id: &str, wrapped: &str) -> Result<DataKey, KmsError> {
        self.check_kek(kek_id)?;
        let (alg, version, value) = parse_wrapped(wrapped)?;
        let v = self
            .call(
                &format!("{}/{version}/unwrapkey", self.key_url),
                Some(&json!({ "alg": alg, "value": value })),
                "Azure Key Vault unwrapkey",
            )
            .await?;
        let plain = Zeroizing::new(
            v["value"]
                .as_str()
                .and_then(|s| URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok())
                .ok_or_else(|| {
                    KmsError::Malformed("Azure Key Vault returned no valid key".into())
                })?,
        );
        DataKey::from_slice(&plain, "Azure Key Vault")
    }

    /// Wraps again: another key version (or algorithm) than the stored form's
    /// is a re-wrap. A key wrapped by another Azure key is left as it is.
    async fn rewrap(
        &self,
        kek_id: &str,
        wrapped: &str,
        plain: &DataKey,
    ) -> Result<Option<String>, KmsError> {
        if self.check_kek(kek_id).is_err() {
            return Ok(None);
        }
        let (alg, version, _) = parse_wrapped(wrapped)?;
        let fresh = self.wrap(plain).await?;
        let (alg2, version2, _) = parse_wrapped(&fresh)?;
        Ok((alg2 != alg || version2 != version).then_some(fresh))
    }

    /// A token is obtained and the key can be read.
    async fn health(&self) -> Result<(), KmsError> {
        self.current_version().await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_forms_and_resources() {
        assert_eq!(
            parse_wrapped("azure:RSA-OAEP-256:0f1e2d:abc_-A").unwrap(),
            ("RSA-OAEP-256", "0f1e2d", "abc_-A")
        );
        assert!(parse_wrapped("azure:RSA-OAEP-256:v").is_err());
        assert!(parse_wrapped("azure:RSA1_5:v1:abc").is_err(), "not allowed");
        assert!(parse_wrapped("azure:A256KW:../x:abc").is_err());
        assert!(parse_wrapped("azure:A256KW:v1:a b").is_err());
        assert!(parse_wrapped("gcp:v1:x").is_err());
        assert_eq!(
            resource_of("dxs.vault.azure.net"),
            "https://vault.azure.net"
        );
        assert_eq!(
            resource_of("h.managedhsm.azure.net"),
            "https://managedhsm.azure.net"
        );
        assert_eq!(resource_of("v.vault.azure.cn"), "https://vault.azure.cn");
        assert_eq!(resource_of("127.0.0.1"), "https://vault.azure.net");
    }

    #[test]
    fn settings_are_checked() {
        let mi = || AzureAuth::managed_identity(None);
        let ok = |url: &str| AzureKms::new(AzureConfig::new(url, mi()));
        let k = ok("https://v.vault.azure.net/keys/data-1/").unwrap();
        assert_eq!(k.kek_id(), "https://v.vault.azure.net/keys/data-1");
        assert_eq!(k.provider(), "azure");
        assert!(ok("http://127.0.0.1:8443/keys/k").is_ok());
        assert!(ok("http://v.vault.azure.net/keys/k").is_err());
        assert!(ok("https://v.vault.azure.net/keys/k/0123abcd").is_err());
        assert!(ok("https://v.vault.azure.net/secrets/k").is_err());
        assert!(ok("https://v.vault.azure.net/keys/k_x").is_err());
        assert!(AzureKms::new(
            AzureConfig::new("https://v.vault.azure.net/keys/k", mi()).with_algorithm("RSA1_5")
        )
        .is_err());
        assert!(AzureKms::new(AzureConfig::new(
            "https://v.vault.azure.net/keys/k",
            AzureAuth::client_secret("t/../x", "c", "s")
        ))
        .is_err());
        let s = AzureKms::new(AzureConfig::new(
            "https://v.vault.azure.net/keys/k",
            AzureAuth::client_secret("tenant", "client", "SUPERSECRET"),
        ))
        .unwrap();
        assert!(!format!("{s:?}").contains("SUPERSECRET"));
        assert!(!format!("{:?}", s.cfg).contains("SUPERSECRET"));
    }

    #[tokio::test]
    async fn the_token_goes_only_to_the_configured_key() {
        let k = AzureKms::new(AzureConfig::new(
            "http://127.0.0.1:1/keys/k",
            AzureAuth::TokenFile("/nonexistent".into()),
        ))
        .unwrap();
        let e = k
            .unwrap("https://evil.example.com/keys/k", "azure:A256KW:v1:abc")
            .await
            .unwrap_err();
        assert!(matches!(e, KmsError::Config(_)), "{e}");
        assert_eq!(
            k.rewrap(
                "https://evil.example.com/keys/k",
                "azure:A256KW:v1:abc",
                &DataKey::from_bytes([1; 32])
            )
            .await
            .unwrap(),
            None
        );
    }
}
