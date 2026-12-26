//! `seiva schema sync` and `seiva schema check` (ADR 0063 and ADR 0064): the structure of
//! the tables, kept the same in the schema, in Rust and in the migrations.
//!
//! A change is made on one side, by whoever owns it: in `schema/<project>.schema`, or, in a
//! module on plain sqlx, in a field of a `*Row` struct of its `model.rs`. `sync` takes it to
//! the other and writes the migration. A module on `seiva::orm` gets its `models.rs`, which
//! follows the schema and is not edited. It never touches a database.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::ExitCode;

use seiva_cli::scaffold::{self, DataLayer, GeneratedFile, ModuleShape};
use seiva_cli::schema::migration::{diff, Migration, Rename, Snapshot};
use seiva_cli::schema::{parse, rows, rust, Schema};

use crate::staged::Staged;

/// What `seiva schema sync` was asked.
#[derive(Debug, Default)]
pub struct Options {
    pub dry_run: bool,
    pub allow_drop: bool,
    pub overwrite_rust: bool,
    pub baseline: bool,
    pub renames: Vec<String>,
    pub modules: Vec<String>,
    pub name: Option<String>,
}

/// Everything a sync does, computed before a file is written.
#[derive(Default)]
struct Plan {
    changes: Staged,
    /// The paths in `changes`, for the report.
    files: Vec<String>,
    /// Each module with SQL to run.
    migrations: Vec<(String, Migration)>,
    /// The files where the domain meets a row that changed.
    mappings: Vec<String>,
    notes: Vec<String>,
}

impl Plan {
    fn write(&mut self, root: &Path, path: String, text: String) {
        self.changes.write(root.join(&path), text);
        self.files.push(path);
    }
}

/// Exit code 64: what the caller must change.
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
        println!("The schema, the Rust side and the migrations agree. Nothing to do.");
        return ExitCode::SUCCESS;
    }
    report(&plan);
    let losses: Vec<&str> = plan
        .migrations
        .iter()
        .flat_map(|(_, m)| m.losses.iter().map(String::as_str))
        .collect();
    if options.dry_run {
        for (module, migration) in &plan.migrations {
            println!("\n-- {module}\n{};", migration.up.join(";\n"));
        }
        println!("\nDry run — nothing written.");
        return ExitCode::SUCCESS;
    }
    if !losses.is_empty() && !options.allow_drop {
        return refuse(&format!(
            "this loses data: it {}. Say so with --allow-drop, or, if something only changed \
             name, with --rename <table>.<old>=<new>",
            losses.join("; it ")
        ));
    }
    if let Err(why) = plan.changes.commit() {
        eprintln!("seiva: {why}");
        return ExitCode::FAILURE;
    }
    if !plan.migrations.is_empty() {
        println!("Read the migration, then apply it with `seiva db migrate`.");
    }
    for file in &plan.mappings {
        println!(
            "A row changed: `row_from` and `record_from` in {file} are where it meets the domain, \
             and `cargo check` names what is missing."
        );
    }
    ExitCode::SUCCESS
}

fn report(plan: &Plan) {
    for (module, migration) in &plan.migrations {
        println!("{module}: {} statement(s)", migration.up.len());
        for loss in &migration.losses {
            println!("  LOSES DATA: {loss}");
        }
        for step in &migration.one_way {
            println!("  no way back: {step}");
        }
        for warning in &migration.warnings {
            println!("  note: {warning}");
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
            println!("seiva schema: the schema, the Rust side and the migrations agree.");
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
    lock_path(manifest).is_some_and(|path| root.join(path).is_file())
}

fn lock_path(manifest: &str) -> Option<String> {
    let project = scaffold::project_name(manifest)?;
    Some(format!("schema/{project}.lock"))
}

/// The structure of a module that has just been staged with its first migration: the record
/// starts out equal to the schema of that module, and to what it had of the others.
pub fn start_tracking(changes: &mut Staged, root: &Path, module: &str) -> Result<(), String> {
    let manifest = changes.read(&root.join("seiva.toml"))?;
    let path = lock_path(&manifest).ok_or("could not read [project] name")?;
    let schema = changes.read(&root.join(&path).with_extension("schema"))?;
    let new = rows::lock(&schema, &[module.to_owned()]);
    let lock = match std::fs::read_to_string(root.join(&path)) {
        Ok(old) => {
            let block = new.split_once("\n\n").map_or("", |(_, block)| block);
            format!("{old}\n{block}")
        }
        Err(_) => new,
    };
    changes.write(root.join(path), lock);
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

/// Where a module keeps its Rust side, and what is there.
struct Module {
    name: String,
    shape: ModuleShape,
    /// It takes the feature `orm` of `seiva`.
    orm: bool,
    /// `model.rs`: the rows, when it has them.
    rows: Option<String>,
    /// The record already has it.
    tracked: bool,
}

impl Module {
    fn read(root: &Path, name: &str, tracked: bool) -> Self {
        let dir = root.join("modules").join(name);
        let text = |file: &str| std::fs::read_to_string(dir.join(file)).ok();
        let shape = text("module.toml")
            .map(|toml| scaffold::module_shape(&toml))
            .unwrap_or_default();
        let manifest = match shape {
            ModuleShape::Layered => "infrastructure/Cargo.toml",
            ModuleShape::Lite => "Cargo.toml",
        };
        let rows = scaffold::rust_model_path(name, shape);
        Self {
            name: name.to_owned(),
            shape,
            orm: text(manifest).is_some_and(|text| takes_orm(&text)),
            rows: std::fs::read_to_string(root.join(rows)).ok(),
            tracked,
        }
    }

    fn rows_path(&self) -> String {
        scaffold::rust_model_path(&self.name, self.shape)
    }

    fn models_path(&self) -> String {
        scaffold::models_path(&self.name, self.shape)
    }

    /// The file above `model.rs`.
    fn adapter_path(&self) -> String {
        let end = match self.shape {
            ModuleShape::Layered => "infrastructure/src/lib.rs",
            ModuleShape::Lite => "src/infrastructure.rs",
        };
        format!("modules/{}/{end}", self.name)
    }
}

/// Whether a manifest turns on the feature `orm` of `seiva`.
fn takes_orm(manifest: &str) -> bool {
    let features = |table: &toml::Table| {
        let seiva = table.get("dependencies")?.get("seiva")?;
        let features = seiva.get("features")?.as_array()?;
        Some(features.iter().any(|f| f.as_str() == Some("orm")))
    };
    let table = manifest.parse::<toml::Table>().ok();
    table.as_ref().and_then(features).unwrap_or(false)
}

fn plan(root: &Path, options: &Options) -> Result<Plan, String> {
    let manifest = std::fs::read_to_string(root.join("seiva.toml")).map_err(|_| {
        "no seiva.toml here — run this inside a project (see `seiva project new`)".to_owned()
    })?;
    match scaffold::project_data_layer(&manifest) {
        DataLayer::Dorm if crate::published_dorm(root) => {
            return Err(format!(
                "this project keeps its tables in `{}/`, with the published DORM: change the \
                 schema and run `seiva db dev <name>`, which calls the `dorm` command",
                crate::DORM_PROJECT_DIR
            ))
        }
        // `seiva::orm` has no migrations of its own: they are sqlx's.
        DataLayer::Sqlx | DataLayer::Dorm => {}
        other => {
            return Err(format!(
                "`seiva schema` writes migrations for sqlx, and this project's data layer is {}",
                other.as_str()
            ))
        }
    }
    let lock_file = lock_path(&manifest).ok_or("could not read [project] name")?;
    let schema_file = lock_file.replace(".lock", ".schema");
    let original = std::fs::read_to_string(root.join(&schema_file)).map_err(|error| {
        format!("reading {schema_file}: {error} (`seiva upgrade` writes a missing one)")
    })?;
    let in_schema = |why: String| format!("{schema_file}: {why}");
    let read = |text: &str| parse(text).map_err(|e| in_schema(e.to_string()));
    let old_lock = std::fs::read_to_string(root.join(&lock_file)).unwrap_or_default();
    let old = parse(&old_lock).map_err(|error| {
        format!("{lock_file} is not as it was written ({error}): bring it back from git")
    })?;
    let what = options.name.as_deref().unwrap_or("schema");
    scaffold::validate_name(what).map_err(|e| e.to_string())?;
    let renames: Vec<Rename> = options
        .renames
        .iter()
        .map(|text| text.parse().map_err(|e| format!("--rename: {e}")))
        .collect::<Result<_, String>>()?;

    let mut plan = Plan::default();
    let mut source = original.clone();
    let modules = modules(
        root,
        &manifest,
        &read(&source)?,
        &old_lock,
        options,
        &mut plan,
    )?;
    for rename in &renames {
        source = rows::rename_in_schema(&source, rename)?;
    }
    for module in &modules {
        source = from_rust(module, source, &old, &renames, options).map_err(|why| match why {
            Side::Schema(why) => in_schema(why),
            Side::Rust(why) => format!("{}: {why}", module.rows_path()),
            Side::Both(why) => why,
        })?;
    }
    let new = read(&source)?;

    let history = migrations_in(&root.join("migrations"))?;
    let mut tables = BTreeSet::new();
    for (_, sql) in history.iter().filter(|(n, _)| !n.ends_with(".down.sql")) {
        follow_tables(sql, &mut tables);
    }
    let (mut version, _) = crate::next_migration(root);
    let mut changed = false;
    let mut left: Vec<&Rename> = renames.iter().collect();
    for module in &modules {
        let name = &module.name;
        let (before, after) = (old.of_module(name), new.of_module(name));
        let mine: Vec<Rename> = renames
            .iter()
            .filter(|r| after.models.iter().any(|m| m.table == *table_of(r)))
            .cloned()
            .collect();
        left.retain(|r| !mine.contains(r));
        changed |= before != after || !module.tracked;
        if crate::module_persists(root, name) {
            known_table(name, &after, &tables).map_err(in_schema)?;
        }
        if !options.baseline {
            let migration = diff(&Snapshot::of(&before), &Snapshot::of(&after), &mine)?;
            if let Some(files) = files_of(name, what, version, &migration, &tables)? {
                for (path, text) in files {
                    plan.write(root, path, text);
                }
                version += 1;
                note_hand_written(root, module, &mut plan);
                plan.migrations.push((name.clone(), migration));
            }
        }
        to_rust(root, module, &old, &new, options, &mut plan)?;
    }
    if let Some(rename) = left.first() {
        return Err(format!(
            "--rename: there is no table `{}`",
            table_of(rename)
        ));
    }
    if source != original {
        plan.write(root, schema_file.clone(), source.clone());
    }
    if changed {
        let names: Vec<String> = modules.iter().map(|m| m.name.clone()).collect();
        let lock = rows::lock(&source, &names);
        let same = |m: &Module| {
            parse(&lock).is_ok_and(|lock| lock.of_module(&m.name) == new.of_module(&m.name))
        };
        if !modules.iter().all(same) {
            return Err(in_schema(
                "put each `namespace`, `model`, column and `}` on a line of its own".to_owned(),
            ));
        }
        plan.write(root, lock_file, lock);
    }
    to_services(root, &modules, &mut plan)?;
    Ok(plan)
}

fn table_of(rename: &Rename) -> &String {
    match rename {
        Rename::Table { to, .. } => to,
        Rename::Column { table, .. } => table,
    }
}

/// The modules whose tables this looks after: those it already did, those that persist, and
/// those the caller names. One in memory has a model in the schema and no table.
fn modules(
    root: &Path,
    manifest: &str,
    schema: &Schema,
    lock: &str,
    options: &Options,
    plan: &mut Plan,
) -> Result<Vec<Module>, String> {
    let recorded = rows::namespaces(lock);
    let mut names = scaffold::registered_modules(manifest);
    let with_models = rust::namespaces(schema);
    for unknown in &with_models {
        if !names.iter().any(|n| n == unknown) {
            return Err(format!(
                "the schema has a `namespace {unknown}` with models and there is no module \
                 `{unknown}`: create it with `seiva module new {unknown}`"
            ));
        }
    }
    if let Some(unknown) = options.modules.iter().find(|m| !names.contains(m)) {
        return Err(format!("--module: there is no module `{unknown}`"));
    }
    // One that left the project still has its tables.
    for gone in &recorded {
        if !names.contains(gone) {
            names.push(gone.clone());
        }
    }
    let mut in_memory = Vec::new();
    let mut out = Vec::new();
    for name in names {
        let module = Module::read(root, &name, recorded.contains(&name));
        let persists = module.orm || module.rows.is_some() || crate::module_persists(root, &name);
        if module.tracked || persists || options.modules.contains(&name) {
            out.push(module);
        } else if with_models.contains(&name.as_str()) {
            in_memory.push(format!("`{name}`"));
        }
    }
    if !in_memory.is_empty() {
        plan.notes.push(format!(
            "in memory, so with no table: {}. `--module <name>` creates the tables of one.",
            in_memory.join(", ")
        ));
    }
    Ok(out)
}

/// Which file a problem is in.
enum Side {
    Schema(String),
    Rust(String),
    Both(String),
}

/// Whether `model` has a row in `rows`, or should. A module on the ORM keeps only the rows
/// it has: its other models are structs of the ORM.
fn keeps_row<'a>(module: &'a Module, rows: &'a [rows::Row]) -> impl Fn(&str) -> bool + 'a {
    move |model| !module.orm || rows.iter().any(|r| r.model == model)
}

/// `source`, the schema, with what changed in the `model.rs` of `module`.
fn from_rust(
    module: &Module,
    source: String,
    old: &Schema,
    renames: &[Rename],
    options: &Options,
) -> Result<String, Side> {
    let Some(rust) = &module.rows else {
        return Ok(source);
    };
    let name = &module.name;
    let schema = parse(&source).map_err(|e| Side::Schema(e.to_string()))?;
    let mut rows = rows::parse_rust(rust).map_err(Side::Rust)?;
    let there = rows.clone();
    let mut base = if module.tracked {
        rows::rows_of(old, name, &keeps_row(module, &there))
    } else {
        rows::rows_of(&schema, name, &keeps_row(module, &there))
    };
    let was = if module.tracked { old } else { &schema };
    let kept = |model: &str| there.iter().any(|r| r.model == model);
    if !options.overwrite_rust
        && !rows::same_outside_structs(rust, &rows::render(was, name, &kept))
        && !rows::same_outside_structs(rust, &rows::render(&schema, name, &kept))
    {
        return Err(Side::Rust(
            "it was changed outside its structs, and is about to be written again. Move what you \
             added to the file above it. If you added nothing, an older CLI wrote it: pass \
             --overwrite-rust"
                .to_owned(),
        ));
    }
    for rename in renames {
        rows::rename_in_rows(&mut base, rename, old, &schema);
        rows::rename_in_rows(&mut rows, rename, old, &schema);
    }
    let wanted = rows::rows_of(&schema, name, &keeps_row(module, &rows));
    let clash = |clashes: Vec<String>| {
        Side::Both(format!(
            "the schema and Rust changed the same thing in different ways:\n\x20 {}\n\x20 make one \
             side say what you want, or put it back as it was",
            clashes.join("\n\x20 ")
        ))
    };
    let edits = rows::merge(&base, &wanted, &rows).map_err(clash)?;
    let source = if edits.is_empty() {
        source
    } else {
        let edited = rows::apply(&source, name, &edits).map_err(Side::Schema)?;
        let now = parse(&edited).map_err(|e| Side::Schema(e.to_string()))?;
        let wanted = rows::rows_of(&now, name, &keeps_row(module, &rows));
        if rows::merge(&base, &wanted, &rows) != Ok(Vec::new()) {
            return Err(Side::Schema(format!(
                "`namespace {name}` is written in a way this cannot edit: put each `model`, \
                 column and `}}` on a line of its own"
            )));
        }
        edited
    };
    let now = parse(&source).map_err(|e| Side::Schema(e.to_string()))?;
    rows::check(&now, name, &keeps_row(module, &rows)).map_err(Side::Schema)?;
    Ok(source)
}

/// Writes the Rust side of `module` from the new schema.
fn to_rust(
    root: &Path,
    module: &Module,
    old: &Schema,
    new: &Schema,
    options: &Options,
    plan: &mut Plan,
) -> Result<(), String> {
    let name = &module.name;
    if let Some(source) = &module.rows {
        let there = rows::parse_rust(source)?;
        let keep = keeps_row(module, &there);
        let target = rows::rows_of(new, name, &keep);
        let text = rows::render(new, name, &keep);
        if there != target || !rows::same_outside_structs(source, &text) {
            plan.write(root, module.rows_path(), crate::rustfmt_text(&text));
        }
        if module.tracked && rows::rows_of(old, name, &keep) != target {
            plan.mappings.push(module.adapter_path());
        }
    }
    if module.orm {
        let path = module.models_path();
        let there = std::fs::read_to_string(root.join(&path)).ok();
        let format = |schema: &Schema| crate::rustfmt_text(&rust::models(schema, name));
        let text = format(new);
        if there.as_ref() != Some(&text) {
            let edited = there.is_some_and(|there| there != format(old));
            if edited && !options.overwrite_rust {
                return Err(format!(
                    "{path}: it was changed by hand, and is about to be written again from the \
                     schema. Make the change there. If you changed nothing, an older CLI wrote \
                     it: pass --overwrite-rust"
                ));
            }
            plan.write(root, path, text);
        }
    }
    Ok(())
}

/// Queries that this does not write, over a table that changes.
fn note_hand_written(root: &Path, module: &Module, plan: &mut Plan) {
    let name = &module.name;
    if module.rows.is_none() && !module.orm {
        plan.notes.push(format!(
            "`{name}` has no Rust side to write: to use `seiva::orm` there, add `orm` to the \
             features of `seiva` in its manifest. Queries of your own are yours to change."
        ));
    }
    let toml = std::fs::read_to_string(root.join(format!("modules/{name}/module.toml")));
    let src = format!("{}/src", scaffold::service_member_path(name));
    match toml
        .ok()
        .and_then(|toml| scaffold::service_data_layer(&toml))
    {
        Some(DataLayer::SeaOrm) => plan.notes.push(format!(
            "the service of `{name}` is on SeaORM: its queries, in {src}/repository.rs, are \
             yours to change by hand."
        )),
        // Its module is on sqlx: this repository is the service's own.
        Some(DataLayer::Dorm) if root.join(&src).join("models.rs").is_file() => {
            plan.notes.push(format!(
                "the service of `{name}` has a repository of its own on `seiva::orm`: \
                 {src}/models.rs and {src}/repository.rs are yours to change by hand."
            ));
        }
        _ => {}
    }
}

/// The pair of files of `migration`, or `None` when it has nothing to run.
#[allow(clippy::type_complexity)]
fn files_of(
    module: &str,
    what: &str,
    version: u64,
    migration: &Migration,
    tables: &BTreeSet<String>,
) -> Result<Option<[(String, String); 2]>, String> {
    if migration.is_empty() {
        return Ok(None);
    }
    // A table that a migration already creates is one the schema describes and did not make.
    let twice: Vec<&str> = migration
        .creates
        .iter()
        .filter(|table| tables.contains(*table))
        .map(String::as_str)
        .collect();
    if !twice.is_empty() {
        return Err(format!(
            "the migrations of the project already create `{}`. If the schema describes the \
             database as it is now, record that first: `seiva schema sync --baseline`. Then \
             change the schema",
            twice.join("`, `")
        ));
    }
    if !migration.unfilled.is_empty() {
        return Err(format!(
            "`{}` is new and required, and the rows already there have no value for it. In the \
             schema, make it optional or give it a `@default(...)`",
            migration.unfilled.join("`, `")
        ));
    }
    let marker = scaffold::migration_marker(module);
    let (up, down) = migration.files();
    let path = |way: &str| format!("migrations/{version}_{module}_{what}.{way}.sql");
    Ok(Some([
        (path("up"), format!("{marker}{up}")),
        (path("down"), format!("{marker}{down}")),
    ]))
}

/// A module made by an older CLI has a `model Record`, which names another table than the
/// one its migration created.
fn known_table(module: &str, schema: &Schema, tables: &BTreeSet<String>) -> Result<(), String> {
    let table = format!("{module}_records");
    let Some(model) = schema.models.iter().find(|m| m.name == "Record") else {
        return Ok(());
    };
    if model.table == table || !tables.contains(&table) || tables.contains(&model.table) {
        return Ok(());
    }
    Err(format!(
        "`model Record` of `{module}` is the table `{}`, and the migrations create `{table}`: \
         add `@@map(\"{table}\")` to it",
        model.table
    ))
}

/// The tables there are after `sql`, of the ones there were before.
fn follow_tables(sql: &str, tables: &mut BTreeSet<String>) {
    let code: String = sql
        .lines()
        .map(|line| line.split("--").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    for statement in code.split(';') {
        let lower = statement.to_lowercase();
        let words: Vec<&str> = lower
            .split(|c: char| c.is_whitespace() || c == ',' || c == '(')
            .map(|w| {
                w.trim_matches('"')
                    .trim_start_matches("public.")
                    .trim_matches('"')
            })
            .filter(|w| !matches!(*w, "" | "if" | "not" | "exists" | "only"))
            .collect();
        match words.as_slice() {
            ["create", "table", name, ..] | ["create", "unlogged", "table", name, ..] => {
                tables.insert((*name).to_owned());
            }
            ["drop", "table", names @ ..] => {
                for name in names {
                    tables.remove(*name);
                }
            }
            ["alter", "table", from, "rename", "to", to, ..] if tables.remove(*from) => {
                tables.insert((*to).to_owned());
            }
            _ => {}
        }
    }
}

/// A service carries the migrations of its module, those this plan writes included. A
/// migration already there is never changed: a database may have applied it.
fn to_services(root: &Path, modules: &[Module], plan: &mut Plan) -> Result<(), String> {
    let mut all = migrations_in(&root.join("migrations"))?;
    for file in &plan.files {
        if let Some(name) = file.strip_prefix("migrations/") {
            all.push((name.to_owned(), plan.changes.read(&root.join(file))?));
        }
    }
    for Module { name: module, .. } in modules {
        let dir = format!("{}/migrations", scaffold::service_member_path(module));
        if !root.join(&dir).is_dir() {
            continue;
        }
        let there = migrations_in(&root.join(&dir))?;
        for (name, sql) in scaffold::migrations_of(module, &all) {
            match there.iter().find(|(n, _)| *n == name) {
                None => plan.write(root, format!("{dir}/{name}"), sql),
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
    let lock = lock_path(&manifest).and_then(|path| std::fs::read_to_string(root.join(path)).ok());
    let lock = lock.filter(|lock| rows::namespaces(lock).iter().any(|n| n == module));
    let Some(lock) = lock else {
        return Ok(()); // Not tracked: there is nothing to compare with.
    };
    let lock = parse(&lock).map_err(|e| e.to_string())?;
    let table = format!("{module}_records");
    let model = lock.models.iter().find(|m| m.table == table);
    let model = model.ok_or_else(|| format!("the schema has no table `{table}`"))?;
    let gone = fields
        .iter()
        .map(scaffold::Field::name)
        .filter(|name| !model.fields.iter().any(|c| c.column == *name));
    let unfilled = model
        .fields
        .iter()
        .filter(|c| c.is_column() && !model.is_key(c) && !c.nullable && c.default.is_none())
        .map(|c| c.column.as_str())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_of_a_history_are_followed() {
        let mut tables = BTreeSet::new();
        follow_tables(
            "-- CREATE TABLE no (x int);\nCREATE TABLE IF NOT EXISTS a(id int);\n\
             create table \"b\" (id int); CREATE TABLE public.c (id int); CREATE TABLE d ();\n\
             CREATE INDEX i ON a (id); ALTER TABLE a RENAME TO z; ALTER TABLE b ADD x int;",
            &mut tables,
        );
        follow_tables("DROP TABLE \"c\", \"d\"", &mut tables);
        assert_eq!(tables.into_iter().collect::<Vec<_>>(), ["b", "z"]);
    }
}
