//! `seiva lint` over modules it could once pass without reading: one with no manifest,
//! and one whose forbidden dependency sits behind a crate of the project.

use std::path::{Path, PathBuf};

use seiva_cli::lint::lint_project;

struct Project(PathBuf);

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Project {
    /// One module, `note`, registered and clean.
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("seiva-lint-reads-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = Self(root);
        project.write("seiva.toml", "[project]\nname = \"p\"\n[modules.note]\n");
        project.write("Cargo.toml", "[workspace]\n");
        project.write(
            "modules/note/module.toml",
            "[module]\nname = \"note\"\nfacade = \"v1\"\n",
        );
        for layer in ["facade", "domain", "application"] {
            project.layer(layer, "");
        }
        project
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn layer(&self, layer: &str, deps: &str) {
        self.write(
            &format!("modules/note/{layer}/Cargo.toml"),
            &format!("[package]\nname = \"note-{layer}\"\n[dependencies]\n{deps}\n"),
        );
    }

    fn krate(&self, name: &str, rest: &str) {
        self.write(
            &format!("crates/{name}/Cargo.toml"),
            &format!("[package]\nname = \"{name}\"\n{rest}\n"),
        );
    }

    fn lint(&self) -> Vec<String> {
        lint_project(Path::new(&self.0))
            .unwrap()
            .violations
            .iter()
            .map(|v| format!("[{}] {}: {}", v.rule, v.module, v.message))
            .collect()
    }
}

const SHARED: &str = "shared = { path = \"../../../crates/shared\" }";

#[test]
fn a_registered_module_without_a_manifest_is_reported_and_its_layers_are_read() {
    let project = Project::new("manifest");
    assert_eq!(project.lint(), Vec::<String>::new());

    project.layer("application", "seiva = \"0.8\"");
    std::fs::remove_file(project.0.join("modules/note/module.toml")).unwrap();
    let found = project.lint();
    assert_eq!(found.len(), 2, "{found:#?}");
    assert!(found[0].starts_with("[missing-manifest] note:"));
    assert!(found[1].starts_with("[layer-dependency] note::application:"));

    std::fs::remove_dir_all(project.0.join("modules")).unwrap();
    let found = project.lint();
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].starts_with("[missing-manifest] note:"));
}

#[test]
fn no_pure_layer_may_name_a_transport() {
    for layer in ["facade", "domain", "application"] {
        for transport in ["axum", "hyper", "tonic", "tower"] {
            let project = Project::new(&format!("transport-{layer}-{transport}"));
            project.layer(layer, &format!("{transport} = \"1\""));
            let found = project.lint();
            assert_eq!(found.len(), 1, "{layer} {transport}: {found:#?}");
            assert!(found[0].contains(transport), "{found:#?}");
        }
    }
}

#[test]
fn a_forbidden_dependency_behind_a_local_crate_is_reported_with_its_path() {
    let project = Project::new("reached");
    project.krate(
        "shared",
        "[dependencies]\nruntime = { path = \"../runtime\" }",
    );
    project.krate(
        "runtime",
        "[dependencies]\nseiva = \"0.8\"\nweb = { package = \"axum\", version = \"0.8\" }\nsqlx = \"0.9\"",
    );
    for layer in ["facade", "domain", "application"] {
        project.layer(layer, SHARED);
    }
    let found = project.lint();
    for layer in ["facade", "domain", "application"] {
        for dep in ["seiva", "axum", "sqlx"] {
            let path = format!("(reached by note::{layer} -> shared -> runtime -> {dep})");
            assert_eq!(
                found.iter().filter(|v| v.ends_with(&path)).count(),
                1,
                "{path}: {found:#?}"
            );
        }
    }
    assert_eq!(found.len(), 9, "{found:#?}");
}

#[test]
fn a_path_inherited_from_the_workspace_is_followed() {
    let project = Project::new("inherited");
    project.write(
        "Cargo.toml",
        "[workspace.dependencies]\nshared = { path = \"crates/shared\" }\n",
    );
    project.krate(
        "shared",
        "[target.'cfg(unix)'.dependencies]\naxum = \"0.8\"",
    );
    project.layer("application", "shared.workspace = true");
    let found = project.lint();
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("shared -> axum"), "{found:#?}");
}

#[test]
fn an_optional_dependency_counts_only_when_its_feature_is_on() {
    let project = Project::new("optional");
    project.krate(
        "shared",
        "[features]\nhttp = [\"dep:axum\"]\n[dependencies]\naxum = { version = \"0.8\", optional = true }",
    );
    project.layer("application", SHARED);
    assert_eq!(project.lint(), Vec::<String>::new());

    project.layer(
        "application",
        "shared = { path = \"../../../crates/shared\", features = [\"http\"] }",
    );
    assert_eq!(project.lint().len(), 1);
}

#[test]
fn a_shared_crate_without_the_framework_passes_and_a_cycle_ends() {
    let project = Project::new("clean");
    project.krate(
        "shared",
        "[dependencies]\nserde = \"1\"\nother = { path = \"../other\" }",
    );
    project.krate(
        "other",
        "[dependencies]\nshared = { path = \"../shared\" }\n[dev-dependencies]\naxum = \"0.8\"",
    );
    project.layer("application", SHARED);
    assert_eq!(project.lint(), Vec::<String>::new());
}

#[test]
fn a_lite_module_is_followed_only_from_the_layer_that_names_the_crate() {
    let project = Project::new("lite");
    std::fs::remove_dir_all(project.0.join("modules/note")).unwrap();
    project.write(
        "modules/note/module.toml",
        "[module]\nname = \"note\"\nfacade = \"v1\"\n",
    );
    project.write(
        "modules/note/Cargo.toml",
        "[package]\nname = \"note\"\n[dependencies]\nshared = { path = \"../../crates/shared\" }\n",
    );
    project.krate("shared", "[dependencies]\nseiva = \"0.8\"");
    project.write("modules/note/src/lib.rs", "");
    project.write("modules/note/src/application.rs", "");
    project.write("modules/note/src/infrastructure.rs", "use shared::Db;\n");
    assert_eq!(project.lint(), Vec::<String>::new());

    project.write("modules/note/src/application.rs", "use shared::Db;\n");
    let found = project.lint();
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(
        found[0].contains("note::application -> shared -> seiva"),
        "{found:#?}"
    );
}
