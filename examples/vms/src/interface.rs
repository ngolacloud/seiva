//! Interface layer: the facade over HTTP. It takes the tenant from the caller, and gives
//! the use cases a [`Scope`] in place of the request.

use std::sync::Arc;

use crate::application::{Projects, VmRepository, VmService};
use crate::facade::{CreateVm, ListVms, Tags, UpdateVm, VmDto, VmError, VmList, Vms, VmsFacade};
use seiva::contract::Facade;
use seiva::controller;
use seiva_core::ports::{EventPublisher, IdGenerator, Scope, UnitOfWork};
use seiva_core::wire::Ctx;

/// The module as an HTTP service. The composition root gives it the ports, and mounts
/// `vms_router(controller)`.
pub struct VmsController<P, R, G, U, E>(Arc<VmService<P, R, G, U, E>>);

// By hand: a derive would ask each port to be `Clone`.
impl<P, R, G, U, E> Clone for VmsController<P, R, G, U, E> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<P, R, G, U, E> VmsController<P, R, G, U, E> {
    /// The controller over the service.
    pub fn new(service: VmService<P, R, G, U, E>) -> Self {
        Self(Arc::new(service))
    }
}

/// The tenant of the caller. One without a tenant is refused, and never sees them all.
fn scope_of(ctx: &Ctx) -> Result<Scope, VmError> {
    ctx.scope().ok_or(VmError::NoTenant)
}

#[controller]
impl<P, R, G, U, E> Vms for VmsController<P, R, G, U, E>
where
    P: Projects + Send + Sync + 'static,
    R: VmRepository + Send + Sync + 'static,
    G: IdGenerator + Send + Sync + 'static,
    U: UnitOfWork + Send + Sync + 'static,
    E: EventPublisher + Send + Sync + 'static,
{
    async fn create(&self, ctx: &Ctx, project: String, cmd: CreateVm) -> Result<VmDto, VmError> {
        self.0.create(scope_of(ctx)?, project, cmd).await
    }

    async fn list(&self, ctx: &Ctx, project: String, query: ListVms) -> Result<VmList, VmError> {
        self.0.list(scope_of(ctx)?, project, query).await
    }

    async fn get(&self, ctx: &Ctx, project: String, vm: u128) -> Result<VmDto, VmError> {
        self.0.get(scope_of(ctx)?, project, vm).await
    }

    async fn update(
        &self,
        ctx: &Ctx,
        project: String,
        vm: u128,
        cmd: UpdateVm,
    ) -> Result<VmDto, VmError> {
        self.0.update(scope_of(ctx)?, project, vm, cmd).await
    }

    async fn replace_tags(
        &self,
        ctx: &Ctx,
        project: String,
        vm: u128,
        cmd: Tags,
    ) -> Result<VmDto, VmError> {
        self.0.replace_tags(scope_of(ctx)?, project, vm, cmd).await
    }

    async fn delete(&self, ctx: &Ctx, project: String, vm: u128) -> Result<(), VmError> {
        self.0.delete(scope_of(ctx)?, project, vm).await
    }
}

/// The module's OpenAPI document, from the facade.
#[must_use]
pub fn openapi() -> serde_json::Value {
    seiva::openapi::openapi_document(
        seiva::openapi::ApiInfo {
            title: "vms API".to_owned(),
            version: VmsFacade::DESCRIPTOR.version.to_owned(),
        },
        &[VmsFacade::DESCRIPTOR],
    )
}
