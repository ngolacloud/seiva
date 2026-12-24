//! The seam between SCIM and the product's own directory (ADR 0039).

use async_trait::async_trait;
use seiva_core::ports::{Id, PortResult};

use crate::scim::{ScimGroup, ScimUser};

/// What a write did, so a caller can tell a real change from a converged re-push.
///
/// An identity provider re-sends unchanged resources on every sync cycle — often
/// hourly, for the whole directory. Reporting [`Unchanged`](Self::Unchanged)
/// rather than [`Updated`](Self::Updated) is what keeps that cycle from writing
/// an audit entry, bumping an ETag and waking a webhook for nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncOutcome {
    /// The resource did not exist and was created.
    Created,
    /// The resource existed and its attributes changed.
    Updated,
    /// The resource existed and nothing changed.
    Unchanged,
}

impl SyncOutcome {
    /// Whether anything was written.
    #[must_use]
    pub fn changed(self) -> bool {
        !matches!(self, Self::Unchanged)
    }
}

/// Where a SCIM resource lands in the product (ADR 0039).
///
/// This is the seam the ADR names: the product maps a SCIM user or group onto
/// its own tables here, reads whatever it needs from
/// [`ScimUser::extensions`](crate::scim::ScimUser::extensions), and decides what its
/// own org↔directory mapping is.
///
/// Three obligations an implementation carries, because the convergence the
/// [`Provisioner`](crate::scim::Provisioner) promises rests on them:
///
/// 1. **Key on the derived [`Id`], not on `userName` or an email.** Those change;
///    the provider's `externalId` is the one thing that does not.
/// 2. **Report [`SyncOutcome::Unchanged`] honestly.** An implementation that
///    always says `Updated` turns an hourly directory sync into an hourly write
///    storm, and the framework cannot detect that for it.
/// 3. **Deactivate, never delete.** [`set_user_active`](Self::set_user_active)
///    with `false` must preserve the row and its audit trail.
#[async_trait]
pub trait DirectorySink: Send + Sync {
    /// Create or update a user, keyed on [`ScimUser::id`](crate::scim::ScimUser::id).
    async fn upsert_user(&self, user: &ScimUser) -> PortResult<SyncOutcome>;

    /// Create or update a group, keyed on
    /// [`ScimGroup::id`](crate::scim::ScimGroup::id).
    async fn upsert_group(&self, group: &ScimGroup) -> PortResult<SyncOutcome>;

    /// Activate or deactivate a user. `false` is de-provisioning: the row and its
    /// audit trail stay.
    async fn set_user_active(&self, id: Id, active: bool) -> PortResult<SyncOutcome>;

    /// Read a user back, or `None` if the directory does not hold one.
    async fn find_user(&self, id: Id) -> PortResult<Option<ScimUser>>;

    /// Read a group back, or `None`.
    async fn find_group(&self, id: Id) -> PortResult<Option<ScimGroup>>;
}

/// A shared sink is a sink.
///
/// The transport needs this: [`Provisioner`](crate::scim::Provisioner) takes the sink
/// **by value** and is scoped to one tenant, so a router that builds one per
/// request — which is how the tenant reaches it, from the authenticated token
/// rather than from a body — would otherwise need a sink it could clone. Without
/// the blanket impl a product has to write it, and the obvious shortcut is to
/// build one `Provisioner` for the whole process and let the tenant come from
/// the request instead, which is the cross-tenant hole ADR 0019 exists to close.
#[async_trait::async_trait]
impl<T: DirectorySink + ?Sized> DirectorySink for std::sync::Arc<T> {
    async fn upsert_user(&self, user: &ScimUser) -> PortResult<SyncOutcome> {
        (**self).upsert_user(user).await
    }

    async fn upsert_group(&self, group: &ScimGroup) -> PortResult<SyncOutcome> {
        (**self).upsert_group(group).await
    }

    async fn set_user_active(&self, id: Id, active: bool) -> PortResult<SyncOutcome> {
        (**self).set_user_active(id, active).await
    }

    async fn find_user(&self, id: Id) -> PortResult<Option<ScimUser>> {
        (**self).find_user(id).await
    }

    async fn find_group(&self, id: Id) -> PortResult<Option<ScimGroup>> {
        (**self).find_group(id).await
    }
}
