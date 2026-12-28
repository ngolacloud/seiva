//! The `vms` module: virtual machines that belong to a project (ADR 0065). It is the
//! reference for a facade that lives under a parent, `/v1/projects/{project}/vms`, and
//! that uses the five HTTP verbs.
//!
//! What to copy from it:
//!
//! - **The parent is checked.** `project` is input from the caller and proves nothing.
//!   Each use case asks [`domain::Projects`] whether the caller's tenant has the project,
//!   and then looks for the VM in that tenant and that project.
//! - **Another tenant gets the `404` of a VM that does not exist**, with the same words,
//!   so the answer does not say that the VM is there.
//! - **The module that owns the projects is not imported.** `Projects` is a port, and the
//!   composition root chooses who answers it.
//!
//! It has the lite shape (ADR 0058): one crate, the five layers as modules, and
//! `seiva lint` checks the layer rule.

pub mod application;
pub mod domain;
pub mod facade;
pub mod infrastructure;
pub mod interface;
