//! `seiva schema sync` and `seiva schema check` (ADR 0064): the structure of the tables,
//! kept the same in the schema, in Rust and in the migrations.
//!
//! A change is made on one side, by whoever owns it: a column in
//! `schema/<project>.schema`, or a field of a `*Row` struct in the module's `model.rs`.
//! `sync` takes it to the other and writes the migration. It never touches a database.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use seiva_cli::scaffold::{self, structure, DataLayer, GeneratedFile};

use crate::staged::Staged;

/// What `seiva schema sync` was asked.
#[derive(Debug, Default)]
pub struct Options {
    pub dry_run: bool,
    pub allow_drop: bool,
    pub overwrite_rust: bool,
    pub renames: Vec<String>,
    pub name: Option<String>,
}

/// What is left to do in one module.
struct ModulePlan {
    name: String,
    steps: Vec<String>,
    losses: Vec<String>,
    /// The file where the domain meets the row, when the row changes.
    mapping: Option<String>,
}

/// Everything a sync does, computed before a file is written.
struct Plan {
    changes: Staged,
    /// The paths in `changes`, for the report.
    files: Vec<String>,
    modules: Vec<ModulePlan>,
    notes: Vec<String>,
}

/// Exit codes: 64 for what the caller must change, 1 for the rest.
fn refuse(why: &str) -> ExitCode {
    eprintln!("seiva: {why}\n\x20 nothing was changed");
    ExitCode::from(64)
}

/// `seiva schema sync`.
pub fn sync(options: &Options) -> ExitCode {
    let plan = match plan(Path::new("."), options) {
        Ok(plan) => plan,
        Err(why) => return refuse(&why),
    };
    for note in &plan.notes {
        eprintln!("note: {note}");
    }
    if plan.files.is_empty() {
        println!("The schema, the Rust rows and the migrations agree. Nothing to do.");
        return ExitCode::SUCCESS;
    }
    report(&plan);
    let losses: Vec<&str> = plan
        .modules
        .iter()
        .flat_map(|m| m.losses.iter().map(String::as_str))
        .collect();
    if !losses.is_empty() && !options.allow_drop && !options.dry_run {
        return refuse(&format!(
            "this deletes data: {}. Say so with --allow-drop, or, if it only changed name, \
             with --rename <module>.<Model>.<old>=<new>",
            losses.join(", ")
        ));
    }
    if options.dry_run {
        println!("Dry run — nothing written.");
        return ExitCode::SUCCESS;
    }
    if let Err(why) = plan.changes.commit() {
        eprintln!("seiva: {why}");
        return ExitCode::FAILURE;
    }
    if plan.modules.iter().any(|m| !m.steps.is_empty()) {
        println!("Read the migration, then apply it with `seiva db migrate`.");
    }
    for module in &plan.modules {
        if let Some(file) = &module.mapping {
            println!(
                "The rows of `{}` changed: `row_from` and `record_from` in {file} are where they \
                 meet the domain, and `cargo check` names what is missing.",
                module.name
            );
        }
    }
    ExitCode::SUCCESS
}

fn report(plan: &Plan) {
    for module in &plan.modules {
        println!("{}:", module.name);
        for step in &module.steps {
            println!("  {step}");
        }
        if module.steps.is_empty() {
            println!("  no change to the database");
        }
    }
    for file in &plan.files {
        println!("  write   {file}");
    }
}

/// `seiva schema check`: whether a sync would do anything. Writes nothing.
pub fn check() -> bool {
    match plan(Path::new("."), &Options::default()) {
        Ok(plan) if plan.files.is_empty() => {
            println!("seiva schema: the schema, the Rust rows and the migrations agree.");
            true
        }
        Ok(plan) => {
            report(&plan);
            eprintln!("seiva schema: they do not agree. Run `seiva schema sync` and commit it.");
            false
        }
        Err(why) => {
            eprintln!("seiva schema: {why}");
            false
        }
    }
}

/// Whether this project has a structure to check.
pub fn is_tracked(root: &Path, manifest: &str) -> bool {
    lock_path(root, manifest).is_some_and(|path| path.is_file())
}

fn lock_path(root: &Path, manifest: &str) -> Option<PathBuf> {
    let project = scaffold::project_name(manifest)?;
    Some(root.join(format!("schema/{project}.lock")))
}

/// The structure of a module that has just been staged with `--persist`: the schema and the
/// lock start out equal to its first migration.
pub fn start_tracking(changes: &mut Staged, root: &Path, module: &str) -> Result<(), String> {
    let manifest = changes.read(&root.join("seiva.toml"))?;
    let lock_path = lock_path(root, &manifest).ok_or("could not read [project] name")?;
    let schema_path = lock_path.with_extension("schema");
    let schema = structure::without_version(&changes.read(&schema_path)?, module);
    let models = structure::parse_models(&schema, module)?.unwrap_or_default();
    let lock = std::fs::read_to_string(&lock_path).ok();
    changes.write(schema_path, schema);
    changes.write(
        lock_path,
        structure::lock_with(lock.as_deref(), module, &models),
    );
    Ok(())
}

/// The files of `dir` as `(name, text)`, sorted.
pub fn migrations_in(dir: &Path) -> Result<Vec<(String, String)>, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("reading {}: {error}", dir.display())),
    };
    let mut out = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| format!("reading {}: {error}", dir.display()))?
            .path();
        if path.extension().is_some_and(|e| e == "sql") {
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("reading {}: {error}", path.display()))?;
            let name = path.file_name().unwrap_or_default();
            out.push((name.to_string_lossy().into_owned(), text));
        }
    }
    out.sort();
    Ok(out)
}

fn plan(root: &Path, options: &Options) -> Result<Plan, String> {
    let manifest = std::fs::read_to_string(root.join("seiva.toml")).map_err(|_| {
        "no seiva.toml here — run this inside a project (see `seiva project new`)".to_owned()
    })?;
    let layer = scaffold::project_data_layer(&manifest);
    if layer != DataLayer::Sqlx {
        return Err(match layer {
            DataLayer::Dorm => "DORM takes its structure from the schema itself: change it and \
                                run `seiva db dev <name>`"
                .to_owned(),
            other => format!(
                "`seiva schema` writes sqlx migrations and rows, and this project's data layer is \
                 {}",
                other.as_str()
            ),
        });
    }
    let lock_path = lock_path(root, &manifest).ok_or("could not read [project] name")?;
    let schema_path = lock_path.with_extension("schema");
    let original = std::fs::read_to_string(&schema_path).map_err(|error| {
        format!(
            "reading {}: {error} (`seiva upgrade` writes a missing one)",
            schema_path.display()
        )
    })?;
    let original_lock = std::fs::read_to_string(&lock_path).ok();
    let renames: Vec<structure::Rename> = options
        .renames
        .iter()
        .map(|text| structure::Rename::parse(text))
        .collect::<Result<_, _>>()?;
    if let Some(name) = &options.name {
        scaffold::validate_name(name).map_err(|e| e.to_string())?;
    }
    let modules = scaffold::registered_modules(&manifest);
    if let Some(unknown) = renames.iter().find(|r| !modules.contains(&r.module)) {
        return Err(format!("there is no module `{}`", unknown.module));
    }

    let mut out = Plan {
        changes: Staged::default(),
        files: Vec::new(),
        modules: Vec::new(),
        notes: Vec::new(),
    };
    let write = |out: &mut Plan, path: PathBuf, text: String| {
        let shown = path.strip_prefix(root).unwrap_or(&path).display();
        out.files.push(shown.to_string());
        out.changes.write(path, text);
    };
    let (mut schema, mut lock) = (original.clone(), original_lock.clone());
    let (mut version, _) = crate::next_migration(root);

    for module in &modules {
        let module_toml = root.join(format!("modules/{module}/module.toml"));
        let shape = std::fs::read_to_string(module_toml)
            .map(|toml| scaffold::module_shape(&toml))
            .unwrap_or_default();
        let rust_path = root.join(scaffold::rust_model_path(module, shape));
        let rust = std::fs::read_to_string(&rust_path).ok();
        let tracked = match &lock {
            Some(lock) => structure::parse_models(lock, module)
                .map_err(|why| format!("{}: {why}", lock_path.display()))?,
            None => None,
        };
        if tracked.is_none() && rust.is_none() && !crate::module_persists(root, module) {
            continue; // In memory: it has no table.
        }
        let in_schema = |why| format!("{}: {why}", schema_path.display());
        let current = structure::parse_models(&schema, module)
            .map_err(in_schema)?
            .ok_or_else(|| in_schema(format!("there is no `namespace {module}`")))?;
        let Some(base) = tracked else {
            if rust.is_some() {
                return Err(format!(
                    "{} says nothing about `{module}`, which has a model.rs: bring the file back \
                     from git",
                    lock_path.display()
                ));
            }
            // From before ADR 0064. What its tables are is not written anywhere it can read.
            out.notes.push(format!(
                "`{module}` was not tracked: its tables are taken to be what the schema says \
                 now, with no migration. If one is not, write that difference by hand \
                 (`seiva db dev`)."
            ));
            lock = Some(structure::lock_with(lock.as_deref(), module, &current));
            out.modules.push(ModulePlan {
                name: module.clone(),
                steps: Vec::new(),
                losses: Vec::new(),
                mapping: None,
            });
            continue;
        };

        let in_rust = |why| format!("{}: {why}", rust_path.display());
        let mut rows = rust
            .as_deref()
            .map(structure::parse_rust)
            .transpose()
            .map_err(in_rust)?;
        if let (Some(source), Some(rows)) = (&rust, &rows) {
            if !options.overwrite_rust && !structure::is_generated(source, rows, module, &base) {
                return Err(in_rust(
                    "it was changed outside its structs, and is about to be written again. Move \
                     what you added to the file above it. If you added nothing, an older CLI \
                     wrote it: pass --overwrite-rust"
                        .to_owned(),
                ));
            }
        }
        let mine: Vec<structure::Rename> = renames
            .iter()
            .filter(|r| r.module == *module)
            .cloned()
            .collect();
        let (mut renamed, mut wanted) = (base.clone(), current.clone());
        for rename in &mine {
            rename.in_models(&mut renamed);
            rename.in_models(&mut wanted);
            if let Some(rows) = &mut rows {
                rename.in_rows(rows);
            }
        }
        let target = structure::merge(&renamed, &wanted, rows.as_deref()).map_err(|clashes| {
            format!(
                "the schema and Rust changed the same thing in different ways:\n\x20 {}\n\x20 \
                 make one side say what you want, or put it back as it was",
                clashes.join("\n\x20 ")
            )
        })?;
        structure::check(module, &target)?;
        let change = structure::migration(module, &base, &target, &mine)
            .map_err(|why| why.join("\n\x20 "))?;

        let before = out.files.len();
        for rename in &mine {
            schema = structure::rename_in_schema(&schema, rename);
        }
        schema = structure::schema_with(&schema, module, &wanted, &target);
        if structure::parse_models(&schema, module).as_ref() != Ok(&Some(target.clone())) {
            return Err(format!(
                "`namespace {module}` is written in a way this cannot edit: put each `model`, \
                 column and `}}` on a line of its own"
            ));
        }
        let mut mapping = None;
        if let (Some(source), Some(rows)) = (&rust, &rows) {
            let text = crate::rustfmt_text(&structure::render_rust(module, &target));
            if !structure::is_mirror(&target, rows)
                || !structure::is_generated(source, rows, module, &target)
            {
                write(&mut out, rust_path.clone(), text);
            }
            if !structure::same_rows(&base, &target) {
                let above = match shape {
                    scaffold::ModuleShape::Layered => "infrastructure/src/lib.rs",
                    scaffold::ModuleShape::Lite => "src/infrastructure.rs",
                };
                mapping = Some(format!("modules/{module}/{above}"));
            }
        } else if !change.steps.is_empty() {
            out.notes.push(format!(
                "`{module}` has no model.rs, so its queries are yours to change by hand."
            ));
        }
        if !change.steps.is_empty() {
            let what = options.name.as_deref().unwrap_or("schema");
            let marker = scaffold::migration_marker(module);
            for (direction, sql) in [("up", &change.up), ("down", &change.down)] {
                let name = format!("{version}_{module}_{what}.{direction}.sql");
                let text = format!("{marker}{sql}");
                write(&mut out, root.join("migrations").join(name), text);
            }
            version += 1;
        }
        let on_seaorm = std::fs::read_to_string(root.join(format!("modules/{module}/module.toml")))
            .is_ok_and(|toml| scaffold::service_data_layer(&toml) == Some(DataLayer::SeaOrm));
        if on_seaorm && !change.steps.is_empty() {
            out.notes.push(format!(
                "the service of `{module}` is on SeaORM: its queries, in \
                 {}/src/repository.rs, are yours to change by hand.",
                scaffold::service_member_path(module)
            ));
        }
        let changed = base != target;
        if changed {
            lock = Some(structure::lock_with(lock.as_deref(), module, &target));
        }
        if changed || out.files.len() > before {
            out.modules.push(ModulePlan {
                name: module.clone(),
                steps: change.steps,
                losses: change.losses,
                mapping,
            });
        }
    }
    if schema != original {
        write(&mut out, schema_path, schema);
    }
    if lock != original_lock {
        write(&mut out, lock_path, lock.unwrap_or_default());
    }
    to_services(root, &modules, &mut out)?;
    Ok(out)
}

/// A service carries the migrations of its module, those this plan writes included. A
/// migration already there is never changed: a database may have applied it.
fn to_services(root: &Path, modules: &[String], out: &mut Plan) -> Result<(), String> {
    let mut all = migrations_in(&root.join("migrations"))?;
    for file in &out.files {
        if let Some(name) = file.strip_prefix("migrations/") {
            all.push((name.to_owned(), out.changes.read(&root.join(file))?));
        }
    }
    for module in modules {
        let dir = format!("{}/migrations", scaffold::service_member_path(module));
        if !root.join(&dir).is_dir() {
            continue;
        }
        let there = migrations_in(&root.join(&dir))?;
        for (name, sql) in scaffold::migrations_of(module, &all) {
            match there.iter().find(|(n, _)| *n == name) {
                None => {
                    let path = format!("{dir}/{name}");
                    out.changes.write(root.join(&path), sql);
                    out.files.push(path);
                }
                Some((_, text)) if *text != sql => {
                    return Err(format!(
                        "{dir}/{name} is not the migration of that name in migrations/: make \
                         them the same"
                    ))
                }
                Some(_) => {}
            }
        }
    }
    Ok(())
}

/// Whether a repository written from the `fields` of the module's `Record` fits its table:
/// a column renamed since, or a new one the database cannot fill, fails only when it runs.
///
/// # Errors
///
/// A message naming the columns that do not match.
pub fn record_fits_table(
    root: &Path,
    module: &str,
    fields: &[scaffold::Field],
) -> Result<(), String> {
    let manifest = std::fs::read_to_string(root.join("seiva.toml")).unwrap_or_default();
    let lock = lock_path(root, &manifest).and_then(|path| std::fs::read_to_string(path).ok());
    let Some(models) = lock
        .map(|lock| structure::parse_models(&lock, module))
        .transpose()?
        .flatten()
    else {
        return Ok(()); // Not tracked: there is nothing to compare with.
    };
    let Some(table) = models.iter().find(|model| model.name == "Record") else {
        return Err("the schema has no `model Record`".to_owned());
    };
    let gone = fields
        .iter()
        .map(scaffold::Field::name)
        .filter(|name| !table.columns.iter().any(|c| c.name == *name));
    let unfilled = table
        .columns
        .iter()
        .filter(|c| !c.id && !c.optional && c.default.is_none())
        .map(|c| c.name.as_str())
        .filter(|name| !fields.iter().any(|f| f.name() == *name));
    let odd: Vec<&str> = gone.chain(unfilled).collect();
    if odd.is_empty() {
        return Ok(());
    }
    Err(format!(
        "`Record` and its table no longer have the same columns ({})",
        odd.join(", ")
    ))
}

/// The migrations the service of `module` carries, as files of the service.
pub fn service_migrations(root: &Path, module: &str) -> Result<Vec<GeneratedFile>, String> {
    let base = scaffold::service_member_path(module);
    let all = migrations_in(&root.join("migrations"))?;
    let mine = scaffold::migrations_of(module, &all);
    Ok(mine
        .into_iter()
        .map(|(name, contents)| GeneratedFile {
            path: format!("{base}/migrations/{name}"),
            contents,
        })
        .collect())
}
