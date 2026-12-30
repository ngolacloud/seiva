//! Whose tokens are exchanged for ours (RFC 8693): a CI job that has no secret of ours.

use std::sync::Arc;
use std::time::SystemTime;

use async_trait::async_trait;
use seiva_core::ports::PortResult;

use crate::identity::{JwtAuthenticator, Principal};

/// A token of another issuer that the application accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workload {
    /// Who it is here, and everything it may do.
    pub principal: Principal,
    /// When the presented token expires. Ours does not live longer.
    pub expires_at: SystemTime,
}

/// Decides which tokens of other issuers are exchanged. [`TrustedWorkloads`] is a fixed list;
/// implement it to read the trust from a database.
#[async_trait]
pub trait WorkloadTrust: Send + Sync {
    /// Verifies `token`: its signature, issuer, audience, expiry and **exact** subject. `None`
    /// refuses it. An issuer such as a public CI signs tokens for everybody, so its signature
    /// alone says nothing.
    ///
    /// # Errors
    ///
    /// When the trust cannot be read.
    async fn verify(&self, token: &str) -> PortResult<Option<Workload>>;
}

/// A fixed list of trusted workloads.
///
/// ```
/// # use std::sync::Arc;
/// # use seiva::identity::{JwtAuthenticator, Principal};
/// # use seiva::oauth::TrustedWorkloads;
/// # fn build(ci: JwtAuthenticator) -> TrustedWorkloads {
/// // `ci` checks the issuer and the audience.
/// TrustedWorkloads::default().trust(
///     Arc::new(ci),
///     "repo:acme/shop:ref:refs/heads/main",
///     Principal::in_tenant("ci:shop", "acme", ["releases.create"]),
/// )
/// # }
/// ```
#[derive(Clone, Default)]
pub struct TrustedWorkloads(Vec<(Arc<JwtAuthenticator>, String, Principal)>);

impl TrustedWorkloads {
    /// Trusts the tokens that `issuer` accepts and whose `sub` is exactly `subject`, as
    /// `principal`.
    #[must_use]
    pub fn trust(
        mut self,
        issuer: Arc<JwtAuthenticator>,
        subject: impl Into<String>,
        principal: Principal,
    ) -> Self {
        self.0.push((issuer, subject.into(), principal));
        self
    }
}

#[async_trait]
impl WorkloadTrust for TrustedWorkloads {
    async fn verify(&self, token: &str) -> PortResult<Option<Workload>> {
        let found = self.0.iter().find_map(|(issuer, subject, principal)| {
            let (presented, expires_at) = issuer.authenticate_until(token).ok()?;
            (presented.subject == *subject).then(|| Workload {
                principal: principal.clone(),
                expires_at,
            })
        });
        Ok(found)
    }
}
