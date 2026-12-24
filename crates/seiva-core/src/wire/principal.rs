//! The authenticated caller, as transport-neutral data.
//!
//! [`Principal`] is built by an authenticator (`seiva::identity`) from verified
//! credentials and read by every transport and by the request context
//! ([`Ctx`](super::Ctx)). It lives in this core crate, not in `seiva::identity`,
//! because it is plain data — a subject, an optional tenant, a permission set —
//! and a `facade` that names the request context must not pull a JWT stack or a
//! transport in to do so.

use std::collections::BTreeSet;

/// The authenticated caller: who they are, the tenant their requests are scoped
/// to (if any), and the permissions they hold.
///
/// Built only by an an authenticator (`seiva::identity::Authenticator`) from verified credentials — never from a
/// request argument. `tenant` of `None` means the caller is not tenant-scoped
/// (a tenant-wide or single-tenant deployment); an empty [`Principal`] is the
/// anonymous caller.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Principal {
    /// A stable, loggable identity for the caller (the token's subject). Never
    /// the bearer token itself. Empty for the anonymous principal.
    pub subject: String,
    /// The tenant every tenant-scoped resource is constrained to, if any.
    pub tenant: Option<String>,
    /// The permissions the caller holds, compared verbatim against a facade
    /// method's `requires`.
    pub permissions: BTreeSet<String>,
}

impl Principal {
    /// The anonymous principal: no subject, no tenant, no permissions.
    #[must_use]
    pub fn anonymous() -> Self {
        Self::default()
    }

    /// Whether this is the [`anonymous`](Self::anonymous) principal: no credential
    /// authenticated. An authenticated caller that holds no permission is not
    /// anonymous — it has a subject.
    #[must_use]
    pub fn is_anonymous(&self) -> bool {
        self.subject.is_empty() && self.tenant.is_none() && self.permissions.is_empty()
    }

    /// A principal with the given subject holding `permissions`, belonging to no
    /// particular tenant. Use [`in_tenant`](Self::in_tenant) to scope it.
    pub fn new<I, P>(subject: impl Into<String>, permissions: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: Into<String>,
    {
        Self {
            subject: subject.into(),
            tenant: None,
            permissions: permissions.into_iter().map(Into::into).collect(),
        }
    }

    /// A principal scoped to `tenant`, holding `permissions`.
    pub fn in_tenant<I, P>(
        subject: impl Into<String>,
        tenant: impl Into<String>,
        permissions: I,
    ) -> Self
    where
        I: IntoIterator<Item = P>,
        P: Into<String>,
    {
        Self {
            subject: subject.into(),
            tenant: Some(tenant.into()),
            permissions: permissions.into_iter().map(Into::into).collect(),
        }
    }

    /// Whether the caller holds `permission`.
    #[must_use]
    pub fn has(&self, permission: &str) -> bool {
        self.permissions.contains(permission)
    }

    /// Whether the caller owns a resource belonging to `resource_tenant`.
    ///
    /// True only when the caller has a tenant and it matches `resource_tenant`.
    /// An anonymous or tenant-less principal owns nothing — a missing tenant
    /// never grants cross-tenant access.
    #[must_use]
    pub fn owns(&self, resource_tenant: &str) -> bool {
        self.tenant.as_deref() == Some(resource_tenant)
    }
}
