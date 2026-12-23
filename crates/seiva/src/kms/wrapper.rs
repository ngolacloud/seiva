//! The `KeyWrapper` port: the guardian of the key-encryption key.

use crate::kms::{DataKey, KmsError};

/// A data key fresh from the guardian: the key itself (kept in memory only) and
/// its wrapped form (the only thing ever stored).
#[derive(Debug)]
pub struct GeneratedKey {
    /// The plain data key.
    pub plain: DataKey,
    /// The guardian's wrapped form (`vault:v1:…`, `local:<kek-fp>:…`).
    pub wrapped: String,
}

/// The guardian of a key-encryption key (KEK): it makes data keys and wraps and
/// unwraps them, and the KEK never leaves it.
///
/// Adapters: [`LocalKek`](crate::kms::LocalKek) (always there with `kms`) and
/// `VaultTransit` (feature `kms-vault`). AWS KMS, Google Cloud
/// KMS and Azure Key Vault come later behind the same port (ADR 0049).
///
/// Every method fails with [`KmsError::Unavailable`] when the guardian cannot
/// be reached (worth retrying) and [`KmsError::Refused`] when it says no.
#[async_trait::async_trait]
pub trait KeyWrapper: Send + Sync {
    /// The adapter: `local`, `vault`.
    fn provider(&self) -> &'static str;

    /// The KEK as configured: the transit key's name, the local key file's
    /// name. Recorded with every wrapped data key; a ring wrapped by another KEK
    /// is refused rather than silently mixed.
    fn kek_id(&self) -> &str;

    /// A new random data key and its wrapped form.
    async fn generate(&self) -> Result<GeneratedKey, KmsError>;

    /// Opens a data key that KEK `kek_id` wrapped.
    async fn unwrap(&self, kek_id: &str, wrapped: &str) -> Result<DataKey, KmsError>;

    /// The data key wrapped with the newest version of the KEK, when `wrapped`
    /// used an older one; `None` when it is already current. Called after the
    /// guardian rotated the KEK, so old versions can later be retired there.
    async fn rewrap(
        &self,
        kek_id: &str,
        wrapped: &str,
        plain: &DataKey,
    ) -> Result<Option<String>, KmsError>;

    /// The guardian is reachable and this process is allowed to use it.
    async fn health(&self) -> Result<(), KmsError>;
}

/// Refuses an endpoint that would carry tokens and plaintext data keys in the
/// clear: `https` is required, plain `http` only to this machine (`localhost`
/// or a loopback IP literal — never a name that merely starts with `127.`).
/// ADR 0049: "the cloud endpoints and token URIs must be `https`".
#[cfg(any(feature = "kms-vault", feature = "kms-aws"))]
pub(crate) fn require_https_or_loopback(url: &str, what: &str) -> Result<(), KmsError> {
    let refuse = || {
        KmsError::Config(format!(
            "{what} {url:?} must be https (plain http only to localhost or a loopback IP)"
        ))
    };
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") {
        return Ok(());
    }
    let rest = lower.strip_prefix("http://").ok_or_else(refuse)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return Err(refuse());
    }
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => authority.split(':').next().unwrap_or(""),
    };
    let loopback = host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if loopback {
        Ok(())
    } else {
        Err(refuse())
    }
}

#[cfg(all(test, any(feature = "kms-vault", feature = "kms-aws")))]
mod tests {
    use super::require_https_or_loopback as check;

    #[test]
    fn plain_http_only_to_this_machine() {
        assert!(check("https://vault.prod.internal:8200", "x").is_ok());
        assert!(check("HTTPS://kms.eu-west-1.amazonaws.com", "x").is_ok());
        assert!(check("http://127.0.0.1:8200", "x").is_ok());
        assert!(check("http://localhost:4566", "x").is_ok());
        assert!(check("http://[::1]:8200", "x").is_ok());
        assert!(check("http://vault.prod.internal:8200", "x").is_err());
        assert!(check("http://127.attacker.example:8200", "x").is_err());
        assert!(check("http://localhost.attacker.example", "x").is_err());
        assert!(check("http://127.0.0.1@evil.example", "x").is_err());
        assert!(check("ftp://127.0.0.1", "x").is_err());
    }
}

/// Refuses a `kek_id` other than the configured one. Adapters call it before any
/// request that names the KEK, so a tampered ring entry can never make this
/// process ask its guardian (with its own credentials) to open a data key under
/// somebody else's key.
#[cfg(any(feature = "kms-vault", feature = "kms-aws", feature = "kms-gcp"))]
pub(crate) fn require_configured_kek(
    provider: &str,
    configured: &str,
    kek_id: &str,
) -> Result<(), KmsError> {
    if kek_id == configured {
        Ok(())
    } else {
        Err(KmsError::Config(format!(
            "data key wrapped by {provider} KEK {kek_id:?}, but the configured KEK is {configured:?}: only the configured KEK is used"
        )))
    }
}
