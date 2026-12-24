//! AWS KMS (feature `kms-aws`): the data key comes from `GenerateDataKey`
//! (AES-256) and is opened with `Decrypt`, both bound to an **encryption
//! context** (`{"service": "seiva-kms"}` unless configured), so a wrapped data
//! key opens only for the purpose it was made for. KMS keeps every backing key
//! of a rotated KMS key, so a stored data key never needs re-wrapping. The
//! wrapped form is `aws:<base64 ciphertext blob>`.
//!
//! Credentials and region come from the AWS SDK's chain (environment, IRSA web
//! identity, EKS Pod Identity, ECS, IMDS, profiles) over rustls with the `ring`
//! provider, or from an `aws_sdk_kms::Client` the caller built.
//!
//! The minimum policy on the key: `kms:GenerateDataKey` and `kms:Decrypt`, which
//! an `kms:EncryptionContext:service` condition can pin.
//! [`KeyWrapper::health`] calls `GenerateDataKey` and discards the key, so it is
//! one billable call.
//!
//! The wrapped form is dxstorage's: set the context to
//! `{"service": "dxstorage"}` to open the data keys of a dxstorage ring.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use aws_sdk_kms::error::{DisplayErrorContext, ProvideErrorMetadata, SdkError};
use aws_sdk_kms::primitives::Blob;
use aws_sdk_kms::types::DataKeySpec;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use zeroize::Zeroizing;

use crate::kms::keeper::retry_until;
use crate::kms::{DataKey, GeneratedKey, KeyWrapper, KmsError};

/// The encryption context's key and value, unless configured.
/// The value keeps the name of the retired crate: AWS refuses to unwrap a data key whose
/// context differs from the one it was wrapped with, so changing it strands every key.
pub const AWS_DEFAULT_CONTEXT: (&str, &str) = ("service", "seiva-kms");

/// AWS KMS settings for [`AwsKms::new`].
#[derive(Clone, Debug)]
pub struct AwsKmsConfig {
    /// The KMS key: a key id, a key ARN, an alias name or an alias ARN.
    pub key_id: String,
    /// The region; `None` reads it from the SDK's chain (`AWS_REGION`, the
    /// profile, IMDS).
    pub region: Option<String>,
    /// Another endpoint (a VPC endpoint, LocalStack); `None` for the region's.
    pub endpoint: Option<String>,
    /// An extra CA (PEM bundle) trusted besides the system roots.
    pub ca_file: Option<PathBuf>,
    /// The encryption context every data key is bound to
    /// ([`AWS_DEFAULT_CONTEXT`]).
    pub encryption_context: BTreeMap<String, String>,
}

impl AwsKmsConfig {
    /// `key_id`, the region from the chain, the default context.
    pub fn new(key_id: impl Into<String>) -> Self {
        Self {
            key_id: key_id.into(),
            region: None,
            endpoint: None,
            ca_file: None,
            encryption_context: default_context(),
        }
    }

    /// A region.
    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.region = Some(region.into());
        self
    }

    /// Another endpoint.
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = Some(endpoint.into());
        self
    }

    /// Trust this CA bundle (PEM) too.
    pub fn with_ca_file(mut self, ca: impl Into<PathBuf>) -> Self {
        self.ca_file = Some(ca.into());
        self
    }

    /// Another encryption context (dxstorage's is `{"service": "dxstorage"}`).
    pub fn with_encryption_context<K, V>(mut self, ctx: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: Into<String>,
        V: Into<String>,
    {
        self.encryption_context = ctx.into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        self
    }
}

fn default_context() -> BTreeMap<String, String> {
    BTreeMap::from([(
        AWS_DEFAULT_CONTEXT.0.to_string(),
        AWS_DEFAULT_CONTEXT.1.to_string(),
    )])
}

/// SDK failures: no answer, throttling and KMS-side unavailability are worth
/// retrying; a request that could not be built is configuration; the rest
/// (denied, disabled key, wrong key or context) are refusals.
fn kms_error<E, R>(what: &str, e: SdkError<E, R>) -> KmsError
where
    E: ProvideErrorMetadata + std::error::Error + Send + Sync + 'static,
    R: std::fmt::Debug,
{
    let detail = match &e {
        SdkError::ServiceError(s) => format!(
            "{}: {}",
            s.err().code().unwrap_or("error"),
            s.err().message().unwrap_or("")
        ),
        _ => DisplayErrorContext(&e).to_string(),
    };
    let msg = format!("AWS KMS {what}: {detail}");
    let msg = msg.split_whitespace().collect::<Vec<_>>().join(" ");
    match &e {
        SdkError::DispatchFailure(_) | SdkError::TimeoutError(_) | SdkError::ResponseError(_) => {
            KmsError::Unavailable(msg)
        }
        SdkError::ConstructionFailure(_) => KmsError::Config(msg),
        SdkError::ServiceError(s) => match s.err().code() {
            Some(
                "ThrottlingException"
                | "KMSInternalException"
                | "DependencyTimeoutException"
                | "KeyUnavailableException"
                | "ServiceUnavailableException",
            ) => KmsError::Unavailable(msg),
            _ => KmsError::Refused(msg),
        },
        _ => KmsError::Refused(msg),
    }
}

/// `aws:<base64>` → the ciphertext blob.
fn parse_wrapped(w: &str) -> Result<Vec<u8>, KmsError> {
    w.strip_prefix("aws:")
        .and_then(|b| STANDARD.decode(b).ok())
        .filter(|b| !b.is_empty())
        .ok_or_else(|| KmsError::BadSealed("not an AWS KMS wrapped key".into()))
}

/// The AWS KMS [`KeyWrapper`].
pub struct AwsKms {
    client: aws_sdk_kms::Client,
    key_id: String,
    context: BTreeMap<String, String>,
}

impl std::fmt::Debug for AwsKms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsKms")
            .field("key_id", &self.key_id)
            .field("encryption_context", &self.context)
            .finish_non_exhaustive()
    }
}

impl AwsKms {
    /// Loads the SDK's configuration (credentials and region from its chain)
    /// over rustls + ring, trusting `cfg.ca_file` too. No call to KMS yet: see
    /// [`Self::wait_ready`].
    pub async fn new(cfg: AwsKmsConfig) -> Result<Self, KmsError> {
        use aws_smithy_http_client::tls;
        let mut tls = tls::TlsContext::builder();
        if let Some(p) = &cfg.ca_file {
            let pem = std::fs::read(p).map_err(|e| {
                KmsError::Config(format!("reading the AWS KMS CA {}: {e}", p.display()))
            })?;
            tls = tls.with_trust_store(tls::TrustStore::default().with_pem_certificate(pem));
        }
        let http = aws_smithy_http_client::Builder::new()
            .tls_provider(tls::Provider::Rustls(
                tls::rustls_provider::CryptoMode::Ring,
            ))
            .tls_context(
                tls.build()
                    .map_err(|e| KmsError::Config(format!("the AWS KMS CA: {e}")))?,
            )
            .build_https();
        let mut loader =
            aws_config::defaults(aws_config::BehaviorVersion::latest()).http_client(http);
        if let Some(r) = &cfg.region {
            loader = loader.region(aws_config::Region::new(r.clone()));
        }
        if let Some(e) = &cfg.endpoint {
            // Session credentials and plaintext data keys cross it.
            crate::kms::wrapper::require_https_or_loopback(e, "AWS KMS endpoint")?;
            loader = loader.endpoint_url(e);
        }
        let conf = loader.load().await;
        if conf.region().is_none() {
            return Err(KmsError::Config(
                "AWS KMS needs a region: configure one, or set AWS_REGION or a profile".into(),
            ));
        }
        Self::from_client(aws_sdk_kms::Client::new(&conf), cfg.key_id)?
            .with_encryption_context(cfg.encryption_context)
    }

    /// Over a client the caller configured (its own credentials, retries,
    /// HTTP client), with the default encryption context.
    pub fn from_client(
        client: aws_sdk_kms::Client,
        key_id: impl Into<String>,
    ) -> Result<Self, KmsError> {
        let key_id = key_id.into();
        if key_id.trim().is_empty() || key_id.chars().any(char::is_whitespace) {
            return Err(KmsError::Config(format!(
                "invalid AWS KMS key id {key_id:?}"
            )));
        }
        Ok(Self {
            client,
            key_id,
            context: default_context(),
        })
    }

    /// Binds every data key to this encryption context instead (at least one
    /// pair: a data key is always bound to something).
    pub fn with_encryption_context(
        mut self,
        ctx: BTreeMap<String, String>,
    ) -> Result<Self, KmsError> {
        if ctx.is_empty() || ctx.keys().any(|k| k.is_empty()) {
            return Err(KmsError::Config(
                "the AWS KMS encryption context needs at least one non-empty key".into(),
            ));
        }
        self.context = ctx;
        Ok(self)
    }

    /// Waits until KMS is reachable and this process may use the key
    /// ([`KeyWrapper::health`]), retrying until `timeout`. Fails closed.
    pub async fn wait_ready(&self, timeout: Duration) -> Result<(), KmsError> {
        retry_until(timeout, || self.health()).await
    }

    fn context(&self) -> Option<std::collections::HashMap<String, String>> {
        Some(self.context.clone().into_iter().collect())
    }
}

#[async_trait::async_trait]
impl KeyWrapper for AwsKms {
    fn provider(&self) -> &'static str {
        "aws"
    }

    fn kek_id(&self) -> &str {
        &self.key_id
    }

    async fn generate(&self) -> Result<GeneratedKey, KmsError> {
        let out = self
            .client
            .generate_data_key()
            .key_id(&self.key_id)
            .key_spec(DataKeySpec::Aes256)
            .set_encryption_context(self.context())
            .send()
            .await
            .map_err(|e| kms_error("GenerateDataKey", e))?;
        let plain = out
            .plaintext()
            .ok_or_else(|| KmsError::Malformed("AWS KMS returned no plaintext".into()))?;
        let plain = DataKey::from_slice(&Zeroizing::new(plain.as_ref().to_vec()), "AWS KMS")?;
        let blob = out
            .ciphertext_blob()
            .filter(|b| !b.as_ref().is_empty())
            .ok_or_else(|| KmsError::Malformed("AWS KMS returned no ciphertext".into()))?;
        Ok(GeneratedKey {
            plain,
            wrapped: format!("aws:{}", STANDARD.encode(blob.as_ref())),
        })
    }

    async fn unwrap(&self, kek_id: &str, wrapped: &str) -> Result<DataKey, KmsError> {
        crate::kms::wrapper::require_configured_kek("AWS KMS", &self.key_id, kek_id)?;
        let blob = parse_wrapped(wrapped)?;
        let out = self
            .client
            .decrypt()
            .key_id(kek_id)
            .ciphertext_blob(Blob::new(blob))
            .set_encryption_context(self.context())
            .send()
            .await
            .map_err(|e| kms_error("Decrypt", e))?;
        let plain = out
            .plaintext()
            .ok_or_else(|| KmsError::Malformed("AWS KMS returned no plaintext".into()))?;
        DataKey::from_slice(&Zeroizing::new(plain.as_ref().to_vec()), "AWS KMS")
    }

    /// Never: KMS keeps every backing key of a rotated KMS key, and the blob
    /// names the one that encrypted it.
    async fn rewrap(
        &self,
        _kek_id: &str,
        _wrapped: &str,
        _plain: &DataKey,
    ) -> Result<Option<String>, KmsError> {
        Ok(None)
    }

    /// `GenerateDataKey` succeeds (the key is discarded): the policy for
    /// envelope encryption need not allow `kms:DescribeKey`.
    async fn health(&self) -> Result<(), KmsError> {
        self.generate().await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_forms_and_settings() {
        assert_eq!(parse_wrapped("aws:AQID").unwrap(), vec![1, 2, 3]);
        assert!(parse_wrapped("aws:").is_err());
        assert!(parse_wrapped("aws:!!").is_err());
        assert!(parse_wrapped("gcp:v1:AQID").is_err());
        let c = AwsKmsConfig::new("alias/k").with_encryption_context([("service", "dxstorage")]);
        assert_eq!(c.encryption_context["service"], "dxstorage");
        assert_eq!(
            AwsKmsConfig::new("k").encryption_context["service"],
            "seiva-kms"
        );
    }
}
