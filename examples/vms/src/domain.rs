//! Domain layer: the VM, its rules, and the two ports in the domain's language.

use std::future::Future;

/// A project of a tenant: the place a VM is looked for. Both halves go to every query,
/// so that a VM of another tenant or another project is never found.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProjectRef {
    /// The caller's tenant, from the authenticated caller and never from the request.
    pub tenant: String,
    /// The project named in the path.
    pub project: String,
}

/// A virtual machine. [`Vm::new`] and the methods that change it keep the rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vm {
    /// The identifier.
    pub id: u128,
    /// The name.
    pub name: String,
    /// How many processors.
    pub cpus: u32,
    /// The note, if it has one.
    pub note: Option<String>,
    /// The tags.
    pub tags: Vec<String>,
}

impl Vm {
    /// Creates a VM with no note and no tags.
    ///
    /// # Errors
    ///
    /// [`DomainError`] for an empty name or no processor.
    pub fn new(id: u128, name: String, cpus: u32) -> Result<Self, DomainError> {
        let mut vm = Self {
            id,
            name: String::new(),
            cpus: 0,
            note: None,
            tags: Vec::new(),
        };
        vm.rename(name)?;
        vm.resize(cpus)?;
        Ok(vm)
    }

    /// Changes the name.
    ///
    /// # Errors
    ///
    /// [`DomainError::EmptyName`].
    pub fn rename(&mut self, name: String) -> Result<(), DomainError> {
        if name.trim().is_empty() {
            return Err(DomainError::EmptyName);
        }
        self.name = name;
        Ok(())
    }

    /// Changes the number of processors.
    ///
    /// # Errors
    ///
    /// [`DomainError::NoCpu`].
    pub fn resize(&mut self, cpus: u32) -> Result<(), DomainError> {
        if cpus == 0 {
            return Err(DomainError::NoCpu);
        }
        self.cpus = cpus;
        Ok(())
    }
}

/// Why a use case did not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainError {
    /// The name was empty.
    EmptyName,
    /// The VM had no processor.
    NoCpu,
    /// The tenant has no such project, or the project no such VM.
    NotFound,
}

impl std::fmt::Display for DomainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DomainError::EmptyName => "name must not be empty",
            DomainError::NoCpu => "a VM needs at least one processor",
            DomainError::NotFound => "no such project or VM",
        })
    }
}

impl std::error::Error for DomainError {}

/// A repository or directory call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryError(pub String);

impl std::fmt::Display for RepositoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RepositoryError {}

/// Says which projects a tenant has. This module does not import the one that owns the
/// projects: the composition root gives an adapter, such as a call to its facade or a
/// copy kept from its events.
pub trait Projects {
    /// Whether the tenant has the project.
    fn exists(
        &self,
        project: &ProjectRef,
    ) -> impl Future<Output = Result<bool, RepositoryError>> + Send;
}

/// Where the VMs are kept. Every method takes the project, so none can reach outside it.
pub trait VmRepository {
    /// Stores the VM in the project, over the one with its identifier.
    fn save(
        &self,
        project: &ProjectRef,
        vm: &Vm,
    ) -> impl Future<Output = Result<(), RepositoryError>> + Send;

    /// The VM of the project with this identifier.
    fn find(
        &self,
        project: &ProjectRef,
        id: u128,
    ) -> impl Future<Output = Result<Option<Vm>, RepositoryError>> + Send;

    /// The VMs of the project, by identifier.
    fn list(
        &self,
        project: &ProjectRef,
    ) -> impl Future<Output = Result<Vec<Vm>, RepositoryError>> + Send;

    /// Removes the VM from the project, and says whether it was there.
    fn remove(
        &self,
        project: &ProjectRef,
        id: u128,
    ) -> impl Future<Output = Result<bool, RepositoryError>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vm_keeps_its_rules_when_it_is_created_and_when_it_changes() {
        assert_eq!(Vm::new(1, " ".into(), 1), Err(DomainError::EmptyName));
        assert_eq!(Vm::new(1, "a".into(), 0), Err(DomainError::NoCpu));
        let mut vm = Vm::new(1, "a".into(), 1).unwrap();
        assert_eq!(vm.rename(String::new()), Err(DomainError::EmptyName));
        assert_eq!(vm.resize(0), Err(DomainError::NoCpu));
        assert_eq!((vm.name.as_str(), vm.cpus), ("a", 1));
    }
}
