//! Facade layer: the module's versioned contract and its wire types.
#![allow(async_fn_in_trait)]

use seiva_core::wire::{Change, Ctx, Problem, Validate, ValidationError};
use seiva_core::{facade, WireSchema};
use serde::{Deserialize, Serialize};

/// The body of `create`.
#[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]
pub struct CreateVm {
    /// The name; not empty.
    pub name: String,
    /// How many processors; at least one.
    pub cpus: u32,
}

/// The body of `update`. A field left out does not change.
#[derive(Debug, Clone, Default, Deserialize, Serialize, WireSchema)]
#[serde(default)]
pub struct UpdateVm {
    /// The new name. A VM always has one, so it cannot be cleared.
    pub name: Option<String>,
    /// The new number of processors.
    pub cpus: Option<u32>,
    /// A note, which `null` removes.
    #[serde(skip_serializing_if = "Change::is_keep")]
    pub note: Change<String>,
}

/// The body of `replace_tags`: all the tags the VM is to have.
#[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]
pub struct Tags {
    /// The tags; none of them empty.
    pub tags: Vec<String>,
}

/// What `list` takes from the query.
#[derive(Debug, Clone, Default, Deserialize, Serialize, WireSchema)]
#[serde(default)]
pub struct ListVms {
    /// Only the VMs with this tag.
    pub tag: Option<String>,
}

fn not_empty(what: &str, value: &str) -> Result<(), ValidationError> {
    if value.trim().is_empty() {
        return Err(ValidationError::new(format!("{what} must not be empty")));
    }
    Ok(())
}

impl Validate for CreateVm {
    fn validate(&self) -> Result<(), ValidationError> {
        not_empty("name", &self.name)
    }
}

impl Validate for UpdateVm {
    fn validate(&self) -> Result<(), ValidationError> {
        if let Some(name) = &self.name {
            not_empty("name", name)?;
        }
        // `value` is the new note, if there is one: a `null` has nothing to check.
        self.note
            .value()
            .map_or(Ok(()), |note| not_empty("note", note))
    }
}

impl Validate for Tags {
    fn validate(&self) -> Result<(), ValidationError> {
        self.tags.iter().try_for_each(|tag| not_empty("tag", tag))
    }
}

/// A VM, as every method answers it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, WireSchema)]
pub struct VmDto {
    /// The identifier. It is text: a JSON number this large is not read exactly
    /// everywhere.
    pub id: String,
    /// The project it belongs to.
    pub project: String,
    /// The name.
    pub name: String,
    /// How many processors.
    pub cpus: u32,
    /// The note, if it has one.
    pub note: Option<String>,
    /// The tags.
    pub tags: Vec<String>,
}

/// The VMs of a project.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, WireSchema)]
pub struct VmList {
    /// The VMs, by identifier.
    pub items: Vec<VmDto>,
}

/// How a call can fail. The variant decides the HTTP status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VmError {
    /// The command breaks a rule. `422`.
    Invalid(String),
    /// The project or the VM is not there, **or is not the caller's**. `404`, with one
    /// text for all of them: another would tell a caller what other tenants have.
    NotFound,
    /// The caller belongs to no tenant. `403`.
    NoTenant,
    /// A failure of the infrastructure, logged and not described. `500`.
    Internal,
}

impl From<VmError> for Problem {
    fn from(error: VmError) -> Self {
        match error {
            VmError::Invalid(detail) => Problem::unprocessable_entity(detail),
            VmError::NotFound => Problem::not_found("no such project or VM"),
            VmError::NoTenant => Problem::forbidden("the caller belongs to no tenant"),
            VmError::Internal => Problem::internal("an internal error occurred"),
        }
    }
}

/// The virtual machines of a project.
#[facade(version = "v1", path = "projects/{project}/vms")]
pub trait Vms {
    /// Create a VM (`POST /v1/projects/{project}/vms`).
    #[requires("vms.create")]
    async fn create(&self, ctx: &Ctx, project: String, cmd: CreateVm) -> Result<VmDto, VmError>;

    /// List the VMs of a project (`GET /v1/projects/{project}/vms`).
    #[requires("vms.read")]
    async fn list(&self, ctx: &Ctx, project: String, query: ListVms) -> Result<VmList, VmError>;

    /// Show a VM (`GET /v1/projects/{project}/vms/{vm}`).
    #[requires("vms.read")]
    async fn get(&self, ctx: &Ctx, project: String, vm: u128) -> Result<VmDto, VmError>;

    /// Change some fields of a VM (`PATCH /v1/projects/{project}/vms/{vm}`).
    #[requires("vms.update")]
    #[route(PATCH, "{vm}")]
    async fn update(
        &self,
        ctx: &Ctx,
        project: String,
        vm: u128,
        cmd: UpdateVm,
    ) -> Result<VmDto, VmError>;

    /// Replace all the tags of a VM (`PUT /v1/projects/{project}/vms/{vm}/tags`).
    #[requires("vms.update")]
    #[route(PUT, "{vm}/tags")]
    async fn replace_tags(
        &self,
        ctx: &Ctx,
        project: String,
        vm: u128,
        cmd: Tags,
    ) -> Result<VmDto, VmError>;

    /// Delete a VM (`DELETE /v1/projects/{project}/vms/{vm}`, which answers `204`).
    #[requires("vms.delete")]
    #[route(DELETE, "{vm}")]
    async fn delete(&self, ctx: &Ctx, project: String, vm: u128) -> Result<(), VmError>;
}
