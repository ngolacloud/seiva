//! Application layer: the use cases, over the domain's ports and `seiva-core`. They
//! take a [`Scope`], never the request.

use crate::domain::{DomainError, ProjectRef, Vm};
// Re-exported so that `interface` names the ports without naming `domain`.
pub use crate::domain::{Projects, RepositoryError, VmRepository};
use crate::facade::{CreateVm, ListVms, Tags, UpdateVm, VmDto, VmError, VmList};
use seiva_core::ports::{BoxError, EventPublisher, IdGenerator, PortResult, Scope, UnitOfWork};

/// The payload of the module's events, `vms.created`, `vms.updated` and `vms.deleted`.
#[derive(serde::Serialize)]
struct VmEvent<'a> {
    project: &'a str,
    id: String,
}

/// The use cases of the module.
pub struct VmService<P, R, G, U, E> {
    /// Which projects a tenant has.
    pub projects: P,
    /// Where the VMs are kept.
    pub repository: R,
    /// The identifiers.
    pub ids: G,
    /// One transaction for each use case that writes.
    pub uow: U,
    /// The events, published in that transaction.
    pub events: E,
}

impl<P, R, G, U, E> VmService<P, R, G, U, E>
where
    P: Projects + Sync,
    R: VmRepository + Sync,
    G: IdGenerator,
    U: UnitOfWork,
    E: EventPublisher,
{
    /// The project, once it is known to be the tenant's. Every use case starts here: the
    /// name in the path proves nothing.
    async fn owned(&self, scope: &Scope, project: String) -> PortResult<ProjectRef> {
        let tenant = scope.tenant_id().ok_or(DomainError::NotFound)?;
        let project = ProjectRef {
            tenant: tenant.as_str().to_owned(),
            project,
        };
        if !self.projects.exists(&project).await? {
            return Err(DomainError::NotFound.into());
        }
        Ok(project)
    }

    async fn publish(&self, topic: &str, project: &ProjectRef, id: u128) -> PortResult<()> {
        let event = serde_json::to_vec(&VmEvent {
            project: &project.project,
            id: id.to_string(),
        })?;
        self.events.publish(topic, &event).await
    }

    /// Reads a VM, changes it and stores it, in one transaction.
    async fn change(
        &self,
        scope: Scope,
        project: String,
        id: u128,
        edit: impl FnOnce(&mut Vm) -> Result<(), DomainError> + Send,
    ) -> Result<VmDto, VmError> {
        self.uow
            .transaction(scope.clone(), || async move {
                let project = self.owned(&scope, project).await?;
                let found = self.repository.find(&project, id).await?;
                let mut vm = found.ok_or(DomainError::NotFound)?;
                edit(&mut vm)?;
                self.repository.save(&project, &vm).await?;
                self.publish("vms.updated", &project, id).await?;
                Ok(dto(&project, vm))
            })
            .await
            .map_err(to_vm_error)
    }

    /// Creates a VM in a project of the tenant.
    ///
    /// # Errors
    ///
    /// [`VmError`].
    pub async fn create(
        &self,
        scope: Scope,
        project: String,
        cmd: CreateVm,
    ) -> Result<VmDto, VmError> {
        let id = u128::from_be_bytes(self.ids.new_id().0);
        self.uow
            .transaction(scope.clone(), || async move {
                // The project first: a caller learns nothing about one it does not have.
                let project = self.owned(&scope, project).await?;
                let vm = Vm::new(id, cmd.name, cmd.cpus)?;
                self.repository.save(&project, &vm).await?;
                self.publish("vms.created", &project, id).await?;
                Ok(dto(&project, vm))
            })
            .await
            .map_err(to_vm_error)
    }

    /// The VMs of a project of the tenant.
    ///
    /// # Errors
    ///
    /// [`VmError`].
    pub async fn list(
        &self,
        scope: Scope,
        project: String,
        query: ListVms,
    ) -> Result<VmList, VmError> {
        let project = self.owned(&scope, project).await.map_err(to_vm_error)?;
        let vms = self.repository.list(&project).await;
        let items = vms
            .map_err(|error| to_vm_error(error.into()))?
            .into_iter()
            .filter(|vm| query.tag.as_ref().is_none_or(|tag| vm.tags.contains(tag)))
            .map(|vm| dto(&project, vm))
            .collect();
        Ok(VmList { items })
    }

    /// One VM of a project of the tenant.
    ///
    /// # Errors
    ///
    /// [`VmError`].
    pub async fn get(&self, scope: Scope, project: String, id: u128) -> Result<VmDto, VmError> {
        let project = self.owned(&scope, project).await.map_err(to_vm_error)?;
        let found = self.repository.find(&project, id).await;
        found
            .map_err(|error| to_vm_error(error.into()))?
            .map(|vm| dto(&project, vm))
            .ok_or(VmError::NotFound)
    }

    /// Changes the fields that the command has.
    ///
    /// # Errors
    ///
    /// [`VmError`].
    pub async fn update(
        &self,
        scope: Scope,
        project: String,
        id: u128,
        cmd: UpdateVm,
    ) -> Result<VmDto, VmError> {
        self.change(scope, project, id, |vm| {
            if let Some(name) = cmd.name {
                vm.rename(name)?;
            }
            if let Some(cpus) = cmd.cpus {
                vm.resize(cpus)?;
            }
            cmd.note.apply_to(&mut vm.note);
            Ok(())
        })
        .await
    }

    /// Replaces the tags.
    ///
    /// # Errors
    ///
    /// [`VmError`].
    pub async fn replace_tags(
        &self,
        scope: Scope,
        project: String,
        id: u128,
        cmd: Tags,
    ) -> Result<VmDto, VmError> {
        self.change(scope, project, id, |vm| {
            vm.tags = cmd.tags;
            Ok(())
        })
        .await
    }

    /// Deletes a VM.
    ///
    /// # Errors
    ///
    /// [`VmError`].
    pub async fn delete(&self, scope: Scope, project: String, id: u128) -> Result<(), VmError> {
        self.uow
            .transaction(scope.clone(), || async move {
                let project = self.owned(&scope, project).await?;
                if !self.repository.remove(&project, id).await? {
                    return Err(DomainError::NotFound.into());
                }
                self.publish("vms.deleted", &project, id).await
            })
            .await
            .map_err(to_vm_error)
    }
}

fn dto(project: &ProjectRef, vm: Vm) -> VmDto {
    VmDto {
        id: vm.id.to_string(),
        project: project.project.clone(),
        name: vm.name,
        cpus: vm.cpus,
        note: vm.note,
        tags: vm.tags,
    }
}

/// The contract's error for a use case's, by type. What is not a rule of the domain is
/// logged here, and its text goes no further.
fn to_vm_error(error: BoxError) -> VmError {
    match error.downcast_ref::<DomainError>() {
        Some(DomainError::NotFound) => VmError::NotFound,
        Some(rule) => VmError::Invalid(rule.to_string()),
        None => {
            tracing::error!(%error, "vms: internal error mapped to 500");
            VmError::Internal
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use seiva_core::testing::{
        InMemoryUnitOfWork, RecordingEventPublisher, SequenceIdGenerator, TxOutcome,
    };
    use seiva_core::wire::Change;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// `acme` and `zeta` both have a project called `web`: the name alone must not decide.
    struct Owners;

    impl Projects for Owners {
        async fn exists(&self, project: &ProjectRef) -> Result<bool, RepositoryError> {
            Ok(["acme", "zeta"].contains(&project.tenant.as_str()) && project.project == "web")
        }
    }

    #[derive(Default)]
    struct FakeRepo(Mutex<BTreeMap<(ProjectRef, u128), Vm>>);

    impl VmRepository for FakeRepo {
        async fn save(&self, project: &ProjectRef, vm: &Vm) -> Result<(), RepositoryError> {
            let key = (project.clone(), vm.id);
            self.0.lock().unwrap().insert(key, vm.clone());
            Ok(())
        }
        async fn find(
            &self,
            project: &ProjectRef,
            id: u128,
        ) -> Result<Option<Vm>, RepositoryError> {
            Ok(self.0.lock().unwrap().get(&(project.clone(), id)).cloned())
        }
        async fn list(&self, _: &ProjectRef) -> Result<Vec<Vm>, RepositoryError> {
            Err(RepositoryError("connection to 10.0.0.7 lost".into()))
        }
        async fn remove(&self, project: &ProjectRef, id: u128) -> Result<bool, RepositoryError> {
            let removed = self.0.lock().unwrap().remove(&(project.clone(), id));
            Ok(removed.is_some())
        }
    }

    type Service = VmService<
        Owners,
        FakeRepo,
        SequenceIdGenerator,
        InMemoryUnitOfWork,
        RecordingEventPublisher,
    >;

    fn service() -> Service {
        VmService {
            projects: Owners,
            repository: FakeRepo::default(),
            ids: SequenceIdGenerator::new(),
            uow: InMemoryUnitOfWork::new(),
            events: RecordingEventPublisher::new(),
        }
    }

    fn tenant(name: &str) -> Scope {
        Scope::tenant(name).unwrap()
    }

    fn small(name: &str) -> CreateVm {
        CreateVm {
            name: name.into(),
            cpus: 1,
        }
    }

    #[tokio::test]
    async fn each_write_is_one_transaction_of_the_tenant_with_its_event() {
        let service = service();
        let web = || "web".to_owned();
        let vm = service.create(tenant("acme"), web(), small("a")).await;
        assert_eq!(vm.unwrap().id, "1");
        let cmd = UpdateVm {
            cpus: Some(4),
            note: Change::Set("db".into()),
            ..UpdateVm::default()
        };
        let vm = service.update(tenant("acme"), web(), 1, cmd).await.unwrap();
        assert_eq!((vm.name.as_str(), vm.cpus), ("a", 4));
        assert_eq!(vm.note.as_deref(), Some("db"));
        service.delete(tenant("acme"), web(), 1).await.unwrap();

        assert_eq!(service.uow.outcomes(), [TxOutcome::Committed; 3]);
        assert_eq!(service.uow.scopes(), vec![tenant("acme"); 3]);
        let topics = ["vms.created", "vms.updated", "vms.deleted"];
        assert_eq!(service.events.topics(), topics);
    }

    #[tokio::test]
    async fn a_refused_write_rolls_back_and_publishes_nothing() {
        let service = service();
        let web = || "web".to_owned();
        service
            .create(tenant("acme"), web(), small("a"))
            .await
            .unwrap();

        // The other tenant has a project of the same name, and not this VM.
        let taken = service.delete(tenant("zeta"), web(), 1).await;
        assert_eq!(taken, Err(VmError::NotFound));
        let zero = UpdateVm {
            name: Some("b".into()),
            cpus: Some(0),
            ..UpdateVm::default()
        };
        let broken = service.update(tenant("acme"), web(), 1, zero).await;
        assert!(matches!(broken, Err(VmError::Invalid(_))));
        let vm = service.get(tenant("acme"), web(), 1).await.unwrap();
        assert_eq!(vm.name, "a", "nothing of the refused update was stored");
        // A project the tenant does not have is refused before the command is read.
        let nowhere = service.create(tenant("acme"), "db".into(), small("")).await;
        assert_eq!(nowhere, Err(VmError::NotFound));

        assert_eq!(service.uow.outcomes()[1..], [TxOutcome::RolledBack; 3]);
        assert_eq!(service.events.topics(), ["vms.created"]);
    }

    #[tokio::test]
    async fn a_failure_of_the_repository_is_not_described() {
        let failed = service()
            .list(tenant("acme"), "web".into(), ListVms::default())
            .await;
        assert_eq!(failed, Err(VmError::Internal));
    }
}
