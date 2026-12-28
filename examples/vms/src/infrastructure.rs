//! Infrastructure layer: the domain's ports, in memory, so that the module runs with no
//! database. For PostgreSQL see `docs/howto/persist-a-module.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::domain::{ProjectRef, Projects, RepositoryError, Vm, VmRepository};

/// Which tenant has which project, fixed when the service starts.
#[derive(Clone, Default)]
pub struct KnownProjects(Arc<BTreeSet<ProjectRef>>);

impl KnownProjects {
    /// The projects, as pairs of a tenant and a project.
    #[must_use]
    pub fn new(projects: &[(&str, &str)]) -> Self {
        let refs = projects.iter().map(|(tenant, project)| ProjectRef {
            tenant: (*tenant).to_owned(),
            project: (*project).to_owned(),
        });
        Self(Arc::new(refs.collect()))
    }
}

impl Projects for KnownProjects {
    async fn exists(&self, project: &ProjectRef) -> Result<bool, RepositoryError> {
        Ok(self.0.contains(project))
    }
}

type Rows = BTreeMap<(ProjectRef, u128), Vm>;

/// The VMs, by tenant, project and identifier.
#[derive(Clone, Default)]
pub struct InMemoryVmRepository(Arc<Mutex<Rows>>);

impl InMemoryVmRepository {
    fn rows(&self) -> Result<MutexGuard<'_, Rows>, RepositoryError> {
        self.0
            .lock()
            .map_err(|_| RepositoryError("repository lock poisoned".to_owned()))
    }
}

impl VmRepository for InMemoryVmRepository {
    async fn save(&self, project: &ProjectRef, vm: &Vm) -> Result<(), RepositoryError> {
        self.rows()?.insert((project.clone(), vm.id), vm.clone());
        Ok(())
    }

    async fn find(&self, project: &ProjectRef, id: u128) -> Result<Option<Vm>, RepositoryError> {
        Ok(self.rows()?.get(&(project.clone(), id)).cloned())
    }

    async fn list(&self, project: &ProjectRef) -> Result<Vec<Vm>, RepositoryError> {
        let all = (project.clone(), 0)..=(project.clone(), u128::MAX);
        Ok(self.rows()?.range(all).map(|(_, vm)| vm.clone()).collect())
    }

    async fn remove(&self, project: &ProjectRef, id: u128) -> Result<bool, RepositoryError> {
        Ok(self.rows()?.remove(&(project.clone(), id)).is_some())
    }
}
