//! The idempotent sync: validation, tenant scoping and convergence (ADR 0039).

use seiva_ports::Id;

use crate::{DirectorySink, ScimGroup, ScimUser, SyncOutcome};

/// Why a provisioning request was refused.
#[derive(Debug)]
pub enum ProvisionError {
    /// The resource carries no `externalId`. SCIM makes it optional; this crate
    /// does not, because the id derivation **is** the mapping table and an empty
    /// key would collapse every such resource onto one id.
    MissingExternalId,
    /// `userName` is empty. SCIM requires it.
    MissingUserName,
    /// `displayName` is empty on a group. SCIM requires it.
    MissingDisplayName,
    /// The resource names a tenant other than the one the provisioning token is
    /// scoped to. Refused fail-closed: a request never widens its own scope
    /// (ADR 0019).
    TenantMismatch {
        /// The tenant the token is scoped to.
        expected: Option<String>,
        /// The tenant the resource claimed.
        found: Option<String>,
    },
    /// A group names a member whose `externalId` is empty.
    MemberMissingExternalId,
    /// The sink failed.
    Sink(Box<dyn std::error::Error + Send + Sync>),
}

impl std::fmt::Display for ProvisionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingExternalId => write!(f, "the resource carries no externalId"),
            Self::MissingUserName => write!(f, "the user carries no userName"),
            Self::MissingDisplayName => write!(f, "the group carries no displayName"),
            Self::TenantMismatch { expected, found } => write!(
                f,
                "tenant mismatch: the token is scoped to {expected:?}, the resource claims {found:?}"
            ),
            Self::MemberMissingExternalId => write!(f, "a group member carries no externalId"),
            Self::Sink(e) => write!(f, "the directory sink failed: {e}"),
        }
    }
}

impl std::error::Error for ProvisionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sink(e) => Some(&**e),
            _ => None,
        }
    }
}

/// Provisions SCIM resources into a [`DirectorySink`], scoped to one tenant.
///
/// The tenant is fixed at construction and comes from the **provisioning token**,
/// never from a request body: a transport builds one `Provisioner` per
/// authenticated identity provider. A resource that claims a different tenant is
/// refused rather than re-scoped, which is ADR 0019's fail-closed rule applied to
/// provisioning.
pub struct Provisioner<S> {
    sink: S,
    tenant: Option<String>,
}

impl<S: DirectorySink> Provisioner<S> {
    /// A provisioner scoped to `tenant`. `None` is a single-tenant deployment.
    pub fn new(sink: S, tenant: Option<&str>) -> Self {
        Self {
            sink,
            tenant: tenant.map(ToOwned::to_owned),
        }
    }

    /// The tenant every operation is scoped to.
    #[must_use]
    pub fn tenant(&self) -> Option<&str> {
        self.tenant.as_deref()
    }

    /// Create or converge a user.
    ///
    /// Pushing the same unchanged resource twice reports
    /// [`SyncOutcome::Created`] then [`SyncOutcome::Unchanged`]: the id is
    /// derived from `externalId`, so there is nothing to duplicate.
    ///
    /// # Errors
    ///
    /// Any [`ProvisionError`]: a missing `externalId` or `userName`, a tenant the
    /// token is not scoped to, or a sink failure.
    pub async fn provision_user(
        &self,
        user: &ScimUser,
    ) -> Result<(Id, SyncOutcome), ProvisionError> {
        if user.external_id.trim().is_empty() {
            return Err(ProvisionError::MissingExternalId);
        }
        if user.user_name.trim().is_empty() {
            return Err(ProvisionError::MissingUserName);
        }
        let scoped = self.scope(user.tenant.as_deref())?;
        let mut user = user.clone();
        user.tenant = scoped;
        let id = user.id();
        let outcome = self
            .sink
            .upsert_user(&user)
            .await
            .map_err(ProvisionError::Sink)?;
        Ok((id, outcome))
    }

    /// Create or converge a group.
    ///
    /// # Errors
    ///
    /// Any [`ProvisionError`]; a member with an empty `externalId` is refused
    /// before anything is written, so a half-synced group is not possible here.
    pub async fn provision_group(
        &self,
        group: &ScimGroup,
    ) -> Result<(Id, SyncOutcome), ProvisionError> {
        if group.external_id.trim().is_empty() {
            return Err(ProvisionError::MissingExternalId);
        }
        if group.display_name.trim().is_empty() {
            return Err(ProvisionError::MissingDisplayName);
        }
        if group
            .members
            .iter()
            .any(|m| m.external_id.trim().is_empty())
        {
            return Err(ProvisionError::MemberMissingExternalId);
        }
        let scoped = self.scope(group.tenant.as_deref())?;
        let mut group = group.clone();
        group.tenant = scoped;
        let id = group.id();
        let outcome = self
            .sink
            .upsert_group(&group)
            .await
            .map_err(ProvisionError::Sink)?;
        Ok((id, outcome))
    }

    /// De-provision a user by the provider's key: `active: false`, row kept.
    ///
    /// Idempotent — a second call reports [`SyncOutcome::Unchanged`].
    ///
    /// # Errors
    ///
    /// [`ProvisionError::MissingExternalId`] for an empty key, or
    /// [`ProvisionError::Sink`].
    pub async fn deprovision_user(
        &self,
        external_id: &str,
    ) -> Result<(Id, SyncOutcome), ProvisionError> {
        if external_id.trim().is_empty() {
            return Err(ProvisionError::MissingExternalId);
        }
        let id = crate::user_id(external_id);
        let outcome = self
            .sink
            .set_user_active(id, false)
            .await
            .map_err(ProvisionError::Sink)?;
        Ok((id, outcome))
    }

    /// Re-activate a user the provider has sent back.
    ///
    /// # Errors
    ///
    /// As [`deprovision_user`](Self::deprovision_user).
    pub async fn reactivate_user(
        &self,
        external_id: &str,
    ) -> Result<(Id, SyncOutcome), ProvisionError> {
        if external_id.trim().is_empty() {
            return Err(ProvisionError::MissingExternalId);
        }
        let id = crate::user_id(external_id);
        let outcome = self
            .sink
            .set_user_active(id, true)
            .await
            .map_err(ProvisionError::Sink)?;
        Ok((id, outcome))
    }

    /// The sink, for a transport that needs to read a resource back.
    pub fn sink(&self) -> &S {
        &self.sink
    }

    /// A resource may name the provisioner's own tenant or none at all; anything
    /// else is a refusal, not a re-scope.
    fn scope(&self, claimed: Option<&str>) -> Result<Option<String>, ProvisionError> {
        match (self.tenant.as_deref(), claimed) {
            (expected, None) => Ok(expected.map(ToOwned::to_owned)),
            (Some(expected), Some(found)) if expected == found => Ok(Some(expected.to_owned())),
            (expected, found) => Err(ProvisionError::TenantMismatch {
                expected: expected.map(ToOwned::to_owned),
                found: found.map(ToOwned::to_owned),
            }),
        }
    }
}
