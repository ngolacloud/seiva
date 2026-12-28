//! A facade under a parent with the five verbs, in memory (ADR 0065), so that a browser
//! can drive one through the console.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use seiva::admin::{AdminPermissions, AdminResource};
use seiva::http::{Problem, Validate, ValidationError};
use seiva::{controller, facade, register_admin, WireSchema};
use seiva_core::wire::Change;
use serde::{Deserialize, Serialize};

/// The body of `create`.
#[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]
pub struct NewDisk {
    pub name: String,
    pub gib: u32,
}

/// The body of `edit`: what is left out does not change.
#[derive(Debug, Clone, Default, Deserialize, Serialize, WireSchema)]
#[serde(default)]
pub struct EditDisk {
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Change::is_keep")]
    pub quota: Change<u32>,
    #[serde(skip_serializing_if = "Change::is_keep")]
    pub note: Change<String>,
}

/// The body of `replace`.
#[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]
pub struct Labels {
    pub labels: Vec<String>,
}

/// A disk.
#[derive(Debug, Clone, Default, Deserialize, Serialize, WireSchema)]
pub struct Disk {
    pub disk: u64,
    pub name: String,
    pub gib: u32,
    pub quota: Option<u32>,
    pub note: Option<String>,
    pub labels: Vec<String>,
}

/// What the list takes from the query.
#[derive(Debug, Clone, Default, Deserialize, Serialize, WireSchema)]
#[serde(default)]
pub struct Filter {
    pub search: Option<String>,
}

macro_rules! valid {
    ($($ty:ty),*) => {$(
        impl Validate for $ty {
            fn validate(&self) -> Result<(), ValidationError> {
                Ok(())
            }
        }
    )*};
}
valid!(NewDisk, EditDisk, Labels);

/// The disks of a project.
#[facade(version = "v1", path = "projects/{project}/disks")]
pub trait Disks {
    /// Create a disk.
    #[requires("disks.write")]
    async fn create(&self, project: String, cmd: NewDisk) -> Result<Disk, Problem>;
    /// A disk by its number.
    #[requires("disks.read")]
    async fn get(&self, project: String, disk: u64) -> Result<Disk, Problem>;
    /// The disks of a project.
    #[requires("disks.read")]
    async fn list(&self, project: String, filter: Filter) -> Result<Vec<Disk>, Problem>;
    /// Change some fields.
    #[requires("disks.write")]
    #[route(PATCH, "{disk}")]
    async fn edit(&self, project: String, disk: u64, cmd: EditDisk) -> Result<Disk, Problem>;
    /// Replace the labels.
    #[requires("disks.write")]
    #[route(PUT, "{disk}/labels")]
    async fn label(&self, project: String, disk: u64, cmd: Labels) -> Result<Disk, Problem>;
    /// Remove a disk.
    #[requires("disks.write")]
    #[route(DELETE, "{disk}")]
    async fn remove(&self, project: String, disk: u64) -> Result<(), Problem>;
}

register_admin!(AdminResource {
    namespace: "compute",
    resource: "disks",
    label: "Disks",
    facade: "Disks",
    version: "v1",
    list_fields: &["disk", "name", "gib", "quota", "note"],
    search_fields: &["name"],
    filters: &[],
    ordering: &[],
    page_size: 25,
    permissions: AdminPermissions {
        view: "disks.read",
        create: "disks.write",
        change: "disks.write",
        delete: "disks.write",
    },
});

type Key = (String, u64);

/// The disks, by project and number.
#[derive(Clone, Default)]
pub struct Service(Arc<Mutex<BTreeMap<Key, Disk>>>);

impl Service {
    fn change(&self, key: Key, edit: impl FnOnce(&mut Disk)) -> Result<Disk, Problem> {
        let mut disks = self.0.lock().expect("no panic while held");
        let disk = disks.get_mut(&key).ok_or_else(missing)?;
        edit(disk);
        Ok(disk.clone())
    }
}

fn missing() -> Problem {
    Problem::not_found("no such disk in this project")
}

#[controller]
impl Disks for Service {
    async fn create(&self, project: String, cmd: NewDisk) -> Result<Disk, Problem> {
        let mut disks = self.0.lock().expect("no panic while held");
        let disk = Disk {
            disk: disks.keys().map(|(_, n)| n + 1).max().unwrap_or(1),
            name: cmd.name,
            gib: cmd.gib,
            ..Disk::default()
        };
        disks.insert((project, disk.disk), disk.clone());
        Ok(disk)
    }

    async fn get(&self, project: String, disk: u64) -> Result<Disk, Problem> {
        self.change((project, disk), |_| {})
    }

    async fn list(&self, project: String, filter: Filter) -> Result<Vec<Disk>, Problem> {
        let search = filter.search.unwrap_or_default();
        let disks = self.0.lock().expect("no panic while held");
        Ok(disks
            .iter()
            .filter(|((parent, _), disk)| *parent == project && disk.name.contains(&search))
            .map(|(_, disk)| disk.clone())
            .collect())
    }

    async fn edit(&self, project: String, disk: u64, cmd: EditDisk) -> Result<Disk, Problem> {
        self.change((project, disk), |disk| {
            if let Some(name) = cmd.name {
                disk.name = name;
            }
            cmd.quota.apply_to(&mut disk.quota);
            cmd.note.apply_to(&mut disk.note);
        })
    }

    async fn label(&self, project: String, disk: u64, cmd: Labels) -> Result<Disk, Problem> {
        self.change((project, disk), |disk| disk.labels = cmd.labels)
    }

    async fn remove(&self, project: String, disk: u64) -> Result<(), Problem> {
        let mut disks = self.0.lock().expect("no panic while held");
        disks
            .remove(&(project, disk))
            .map(|_| ())
            .ok_or_else(missing)
    }
}
