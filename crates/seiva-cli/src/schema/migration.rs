//! The SQL that takes a database from one state of the schema to the next, and back.
//!
//! The output is an ordinary sqlx migration: a file the author reads, edits and commits, in
//! the one history of the project. A [`Snapshot`] is what the schema was when the last one
//! was written, so no database is needed to write the next.
//!
//! Every constraint and index has the name PostgreSQL itself would give it, and a rename
//! carries it along. That is what lets a later migration drop it by name.

use super::{Field, Filled, Kind, Model, OnDelete, Scalar, Schema};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt::Write as _;

/// The tables and types of a schema, as PostgreSQL has them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    enums: Vec<EnumType>,
    tables: Vec<Table>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnumType {
    name: String,
    labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    name: String,
    columns: Vec<Column>,
    primary_key: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    uniques: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    checks: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    indexes: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    foreign_keys: Vec<ForeignKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Column {
    name: String,
    /// As `format_type` prints it.
    ty: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    nullable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    identity: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ForeignKey {
    column: String,
    table: String,
    key: String,
    on_delete: String,
}

impl Snapshot {
    /// What `schema` describes.
    #[must_use]
    pub fn of(schema: &Schema) -> Self {
        Self {
            enums: schema
                .enums
                .iter()
                .map(|e| EnumType {
                    name: e.sql_name(),
                    labels: e.labels.clone(),
                })
                .collect(),
            tables: schema.models.iter().map(|m| table(schema, m)).collect(),
        }
    }

    /// Whether it has no table and no type.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty() && self.enums.is_empty()
    }

    fn table(&self, name: &str) -> Option<&Table> {
        self.tables.iter().find(|t| t.name == name)
    }
}

fn table(schema: &Schema, model: &Model) -> Table {
    let columns = |names: &[String]| -> Vec<String> {
        names
            .iter()
            .filter_map(|n| model.field(n))
            .map(|f| f.column.clone())
            .collect()
    };
    let marked = |keep: fn(&Field) -> bool| {
        model
            .fields
            .iter()
            .filter(move |f| keep(f))
            .map(|f| vec![f.column.clone()])
    };
    Table {
        name: model.table.clone(),
        columns: model
            .fields
            .iter()
            .filter(|f| f.is_column())
            .map(|f| column(schema, f))
            .collect(),
        primary_key: model.key().map(|f| f.column.clone()).collect(),
        uniques: marked(|f| f.unique)
            .chain(model.uniques.iter().map(|g| columns(g)))
            .collect(),
        checks: model.checks.clone(),
        indexes: marked(|f| f.index)
            .chain(model.indexes.iter().map(|g| columns(g)))
            .collect(),
        foreign_keys: model
            .fields
            .iter()
            .filter_map(|f| foreign_key(schema, f))
            .collect(),
    }
}

fn foreign_key(schema: &Schema, field: &Field) -> Option<ForeignKey> {
    let Kind::One { target, on_delete } = &field.kind else {
        return None;
    };
    let target = schema.model(target)?;
    Some(ForeignKey {
        column: field.column.clone(),
        table: target.table.clone(),
        key: target.key().next()?.column.clone(),
        on_delete: match on_delete {
            OnDelete::Cascade => "CASCADE",
            OnDelete::Restrict => "RESTRICT",
            OnDelete::SetNull => "SET NULL",
            OnDelete::NoAction => "NO ACTION",
        }
        .to_owned(),
    })
}

fn column(schema: &Schema, field: &Field) -> Column {
    Column {
        name: field.column.clone(),
        ty: sql_type(schema, field),
        nullable: field.nullable,
        default: match &field.default {
            None | Some(Filled::Identity) => None,
            Some(Filled::CreatedNow | Filled::UpdatedNow) => Some("now()".to_owned()),
            Some(Filled::Literal(value)) => Some(value.clone()),
        },
        identity: field.default == Some(Filled::Identity),
    }
}

/// The type of a column. A relation has the one of the key it holds.
fn sql_type(schema: &Schema, field: &Field) -> String {
    let scalar = match &field.kind {
        Kind::Scalar(scalar) => scalar,
        Kind::Enum(name) => return super::snake(name),
        Kind::One { target, .. } | Kind::Many { target } => {
            return schema
                .model(target)
                .and_then(|m| m.key().next())
                // A key that is itself a relation to its own table never ends; `BIGINT` is
                // as good as any, and PostgreSQL refuses the constraint.
                .filter(|key| *key != field)
                .map_or_else(|| "bigint".to_owned(), |key| sql_type(schema, key));
        }
    };
    match scalar {
        // `seiva::orm` reads a numbered key as an `i64`.
        Scalar::Int if field.default == Some(Filled::Identity) => "bigint",
        Scalar::Int => "integer",
        Scalar::BigInt => "bigint",
        Scalar::Float => "double precision",
        Scalar::String => {
            return field
                .max_length
                .map_or_else(|| "text".to_owned(), |n| format!("character varying({n})"))
        }
        Scalar::Boolean => "boolean",
        Scalar::DateTime => "timestamp with time zone",
        Scalar::Decimal => "numeric",
        Scalar::Json => "jsonb",
        Scalar::Uuid => "uuid",
        Scalar::Bytes => "bytea",
        Scalar::Inet => "inet",
        Scalar::Cidr => "cidr",
        Scalar::MacAddr => "macaddr",
    }
    .to_owned()
}

/// A new name the author declares. A table or a column that changed its name looks like one
/// dropped and another created, and that loses the rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rename {
    /// `old=new`
    Table {
        /// The name it had.
        from: String,
        /// The name it has.
        to: String,
    },
    /// `table.old=new`, with the table by the name it has now.
    Column {
        /// The table.
        table: String,
        /// The name it had.
        from: String,
        /// The name it has.
        to: String,
    },
}

impl std::str::FromStr for Rename {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let bad = || format!("`{text}` is not `table=new_table` or `table.column=new_column`");
        let (from, to) = text.split_once('=').ok_or_else(bad)?;
        let plain =
            |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        let (table, column) = match from.split_once('.') {
            Some((table, column)) => (Some(table), column),
            None => (None, from),
        };
        if !plain(column) || !plain(to) || !table.is_none_or(plain) {
            return Err(bad());
        }
        let (from, to) = (column.to_owned(), to.to_owned());
        Ok(match table {
            Some(table) => Rename::Column {
                table: table.to_owned(),
                from,
                to,
            },
            None => Rename::Table { from, to },
        })
    }
}

impl Rename {
    fn inverse(&self) -> Self {
        match self.clone() {
            Rename::Table { from, to } => Rename::Table { from: to, to: from },
            Rename::Column { table, from, to } => Rename::Column {
                table,
                from: to,
                to: from,
            },
        }
    }
}

/// What to run to go from one snapshot to the next.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Migration {
    /// Forward.
    pub up: Vec<String>,
    /// Back. When something would be lost it is one statement that fails and says so.
    pub down: Vec<String>,
    /// The data it destroys.
    pub losses: Vec<String>,
    /// What destroys nothing, and still has no way back.
    pub one_way: Vec<String>,
    /// The tables it creates.
    pub creates: Vec<String>,
    /// What may stop it, or stop others, on a table with rows.
    pub warnings: Vec<String>,
}

impl Migration {
    /// Whether there is nothing to run.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.up.is_empty()
    }

    /// The two files of the pair, up and down.
    #[must_use]
    pub fn files(&self) -> (String, String) {
        let mut up =
            "-- Written by `seiva db dev --from-schema`. Read it before you apply it.\n".to_owned();
        for loss in &self.losses {
            let _ = writeln!(up, "-- LOSES DATA: {loss}.");
        }
        for step in &self.one_way {
            let _ = writeln!(up, "-- No way back: {step}.");
        }
        for warning in &self.warnings {
            let _ = writeln!(up, "-- Note: {warning}.");
        }
        let body = |statements: &[String]| -> String {
            statements.iter().map(|s| format!("\n{s};\n")).collect()
        };
        up.push_str(&body(&self.up));
        let down = format!("-- Undoes the migration beside it.\n{}", body(&self.down));
        (up, down)
    }
}

/// The migration from `old` to `new`.
///
/// # Errors
///
/// A change with no safe SQL, or one that could be a rename and was not declared as one.
pub fn diff(old: &Snapshot, new: &Snapshot, renames: &[Rename]) -> Result<Migration, String> {
    let mut migration = one_way(old, new, renames)?;
    let lost: Vec<&str> = migration
        .losses
        .iter()
        .chain(&migration.one_way)
        .map(String::as_str)
        .collect();
    migration.down = if lost.is_empty() {
        let back: Vec<Rename> = renames.iter().rev().map(Rename::inverse).collect();
        // The inverse of columns renamed in a renamed table names the table as it is then.
        let back = back
            .iter()
            .map(|r| match r {
                Rename::Column { table, from, to } => Rename::Column {
                    table: renames
                        .iter()
                        .find_map(|r| match r {
                            Rename::Table { from, to } if to == table => Some(from.clone()),
                            _ => None,
                        })
                        .unwrap_or_else(|| table.clone()),
                    from: from.clone(),
                    to: to.clone(),
                },
                Rename::Table { .. } => r.clone(),
            })
            .collect::<Vec<_>>();
        one_way_unchecked(new, old, &back)?.up
    } else {
        vec![format!(
            "DO $$ BEGIN RAISE EXCEPTION 'this migration cannot be undone: {}'; END $$",
            lost.join("; ").replace('\'', "''").replace('%', "%%")
        )]
    };
    Ok(migration)
}

fn one_way(old: &Snapshot, new: &Snapshot, renames: &[Rename]) -> Result<Migration, String> {
    let mut before = old.clone();
    for rename in renames {
        apply(&mut before, new, rename, &mut Vec::new())?;
    }
    refuse_undeclared_renames(&before, new)?;
    one_way_unchecked(old, new, renames)
}

fn one_way_unchecked(
    old: &Snapshot,
    new: &Snapshot,
    renames: &[Rename],
) -> Result<Migration, String> {
    let mut out = Migration::default();
    let mut before = old.clone();
    enums(&before, new, &mut out)?;
    // Tables first: a column is named by the table as it is now.
    let (tables, columns): (Vec<_>, Vec<_>) = renames
        .iter()
        .partition(|r| matches!(r, Rename::Table { .. }));
    for rename in tables.into_iter().chain(columns) {
        apply(&mut before, new, rename, &mut out.up)?;
    }

    let kept: Vec<(&Table, &Table)> = new
        .tables
        .iter()
        .filter_map(|t| Some((before.table(&t.name)?, t)))
        .collect();
    let created: Vec<&Table> = new
        .tables
        .iter()
        .filter(|t| before.table(&t.name).is_none())
        .collect();
    let dropped: Vec<&Table> = before
        .tables
        .iter()
        .filter(|t| new.table(&t.name).is_none())
        .collect();

    // What depends on a column goes before the column does.
    for (a, b) in &kept {
        if a.primary_key != b.primary_key {
            return Err(format!(
                "the key of `{}` changes from ({}) to ({}): write that migration by hand with \
                 `seiva db dev`, and then record it with `--baseline`",
                b.name,
                a.primary_key.join(", "),
                b.primary_key.join(", ")
            ));
        }
        for object in objects(a).difference(&objects(b)) {
            out.up.push(object.drop_from(&a.name));
        }
    }
    for t in &created {
        out.up.push(create(t));
        out.creates.push(t.name.clone());
    }
    for (a, b) in &kept {
        columns_of(a, b, &mut out);
    }
    if !dropped.is_empty() {
        // In one statement, because they may point at each other.
        let names: Vec<String> = dropped.iter().map(|t| quote(&t.name)).collect();
        out.up.push(format!("DROP TABLE {}", names.join(", ")));
        for t in dropped {
            out.losses.push(format!("drops the table `{}`", t.name));
        }
    }
    for e in &before.enums {
        if !new.enums.iter().any(|n| n.name == e.name) {
            out.up.push(format!("DROP TYPE {}", quote(&e.name)));
        }
    }
    for t in &created {
        for object in objects(t) {
            out.up.push(object.add_to(&t.name));
        }
    }
    for (a, b) in &kept {
        for object in objects(b).difference(&objects(a)) {
            out.up.push(object.add_to(&b.name));
            out.warnings.push(match object {
                Object::Index(_) => format!(
                    "building an index stops the writes to `{}` until it is done; on a large \
                     table put it in a file of its own that starts with `-- no-transaction`, as \
                     CREATE INDEX CONCURRENTLY",
                    b.name
                ),
                _ => format!(
                    "it stops if a row of `{}` already breaks the new constraint `{}`",
                    b.name,
                    object.name(&b.name)
                ),
            });
        }
    }
    Ok(out)
}

fn enums(old: &Snapshot, new: &Snapshot, out: &mut Migration) -> Result<(), String> {
    let text = |s: &str| format!("'{}'", s.replace('\'', "''"));
    for e in &new.enums {
        let Some(before) = old.enums.iter().find(|o| o.name == e.name) else {
            let labels: Vec<String> = e.labels.iter().map(|l| text(l)).collect();
            out.up.push(format!(
                "CREATE TYPE {} AS ENUM ({})",
                quote(&e.name),
                labels.join(", ")
            ));
            continue;
        };
        let kept: Vec<&String> = e
            .labels
            .iter()
            .filter(|l| before.labels.contains(l))
            .collect();
        if kept != before.labels.iter().collect::<Vec<_>>() {
            return Err(format!(
                "the enum `{}` loses a label or changes their order, and PostgreSQL has no \
                 statement for that: write the migration by hand with `seiva db dev`, and then \
                 record it with `--baseline`",
                e.name
            ));
        }
        for (i, label) in e.labels.iter().enumerate() {
            if before.labels.contains(label) {
                continue;
            }
            // The place matters: it is what `ORDER BY` follows. The one before is there by
            // now, whether it is old or was just added.
            let place = match i.checked_sub(1) {
                Some(previous) => format!("AFTER {}", text(&e.labels[previous])),
                None => format!("BEFORE {}", text(&before.labels[0])),
            };
            out.up.push(format!(
                "ALTER TYPE {} ADD VALUE {} {place}",
                quote(&e.name),
                text(label)
            ));
            let text = text(label);
            let new_default = new.tables.iter().any(|t| {
                t.columns
                    .iter()
                    .any(|c| c.ty == e.name && c.default.as_ref() == Some(&text))
            });
            if new_default {
                return Err(format!(
                    "`{label}` is a new label of `{}` and already a default. PostgreSQL does not \
                     let one transaction add a label and use it: add the label in one migration, \
                     and make it the default in the next",
                    e.name
                ));
            }
            out.one_way.push(format!(
                "PostgreSQL cannot take the label `{label}` out of `{}` again",
                e.name
            ));
        }
    }
    Ok(())
}

/// Renames in `state`, so that the comparison sees one thing with a new name, and in the
/// database, with everything whose name comes from it.
fn apply(
    state: &mut Snapshot,
    new: &Snapshot,
    rename: &Rename,
    up: &mut Vec<String>,
) -> Result<(), String> {
    let table = match rename {
        Rename::Table { from, .. } => from,
        Rename::Column { table, .. } => table,
    };
    let Some(before) = state.table(table).cloned() else {
        return Err(format!("--rename: there was no table `{table}`"));
    };
    match rename {
        Rename::Table { from, to } => {
            if new.table(from).is_some() || new.table(to).is_none() || state.table(to).is_some() {
                return Err(format!(
                    "--rename: `{from}` has to be gone from the schema, and `{to}` new in it"
                ));
            }
            up.push(format!(
                "ALTER TABLE {} RENAME TO {}",
                quote(from),
                quote(to)
            ));
            for t in &mut state.tables {
                if t.name == *from {
                    t.name.clone_from(to);
                }
                for key in &mut t.foreign_keys {
                    if key.table == *from {
                        key.table.clone_from(to);
                    }
                }
            }
            up.push(format!(
                "ALTER TABLE {} RENAME CONSTRAINT {} TO {}",
                quote(to),
                quote(&named(&[from, "pkey"])),
                quote(&named(&[to, "pkey"]))
            ));
            let same = objects(&before);
            for object in &same {
                up.extend(object.renamed(from, object, to));
            }
        }
        Rename::Column { table, from, to } => {
            let has = |t: Option<&Table>, name: &str| {
                t.is_some_and(|t| t.columns.iter().any(|c| c.name == name))
            };
            let now = new.table(table);
            if !has(Some(&before), from)
                || has(now, from)
                || !has(now, to)
                || has(Some(&before), to)
            {
                return Err(format!(
                    "--rename: `{from}` has to be gone from `{table}`, and `{to}` new in it"
                ));
            }
            up.push(format!(
                "ALTER TABLE {} RENAME COLUMN {} TO {}",
                quote(table),
                quote(from),
                quote(to)
            ));
            let swap = |name: &mut String| {
                if name == from {
                    name.clone_from(to);
                }
            };
            for t in &mut state.tables {
                for key in &mut t.foreign_keys {
                    if key.table == *table {
                        swap(&mut key.key);
                    }
                }
                if t.name == *table {
                    t.columns.iter_mut().for_each(|c| swap(&mut c.name));
                    t.primary_key.iter_mut().for_each(swap);
                    t.uniques.iter_mut().flatten().for_each(swap);
                    t.indexes.iter_mut().flatten().for_each(swap);
                    t.foreign_keys.iter_mut().for_each(|k| swap(&mut k.column));
                }
            }
            for object in objects(&before) {
                let mut after = object.clone();
                match &mut after {
                    Object::Unique(columns) | Object::Index(columns) => {
                        columns.iter_mut().for_each(swap);
                    }
                    Object::ForeignKey { column, .. } => swap(column),
                    // PostgreSQL follows the column inside the condition by itself, and the
                    // name does not come from it.
                    Object::Check(_) => {}
                }
                up.extend(object.renamed(table, &after, table));
            }
        }
    }
    Ok(())
}

/// Whether most of the columns of `a` are in `b`, by name.
fn alike(a: &Table, b: &Table) -> bool {
    let kept = a
        .columns
        .iter()
        .filter(|c| b.columns.iter().any(|n| n.name == c.name));
    kept.count() * 2 > a.columns.len()
}

/// A drop and a create that could be one rename.
fn refuse_undeclared_renames(old: &Snapshot, new: &Snapshot) -> Result<(), String> {
    for b in &new.tables {
        let Some(a) = old.table(&b.name) else {
            let twin = old
                .tables
                .iter()
                .find(|a| new.table(&a.name).is_none() && alike(a, b));
            if let Some(a) = twin {
                return Err(format!(
                    "`{0}` is gone and `{1}` is new, with much the same columns. If it is the same \
                     table, keep its rows with `--rename {0}={1}`. If not, make the two changes \
                     in two migrations",
                    a.name, b.name
                ));
            }
            continue;
        };
        let gone = |c: &&Column| !b.columns.iter().any(|n| n.name == c.name);
        let fresh = |c: &&Column| !a.columns.iter().any(|o| o.name == c.name);
        for from in a.columns.iter().filter(gone) {
            if let Some(to) = b.columns.iter().filter(fresh).find(|c| c.ty == from.ty) {
                return Err(format!(
                    "`{0}.{1}` is gone and `{0}.{2}` is new, with the same type. If it is the \
                     same column, keep its data with `--rename {0}.{1}={2}`. If not, make the \
                     two changes in two migrations",
                    b.name, from.name, to.name
                ));
            }
        }
    }
    Ok(())
}

fn columns_of(a: &Table, b: &Table, out: &mut Migration) {
    let alter = |what: String| format!("ALTER TABLE {} {what}", quote(&b.name));
    for c in &b.columns {
        let name = quote(&c.name);
        let Some(old) = a.columns.iter().find(|o| o.name == c.name) else {
            out.up.push(alter(format!("ADD COLUMN {}", definition(c))));
            if !c.nullable && c.default.is_none() && !c.identity {
                out.warnings.push(format!(
                    "`{}.{}` has no default, so adding it stops if the table has rows",
                    b.name, c.name
                ));
            }
            continue;
        };
        let change = |what: String| alter(format!("ALTER COLUMN {name} {what}"));
        let retyped = old.ty != c.ty;
        if old.default.is_some() && (retyped || c.default.is_none()) {
            // PostgreSQL would try to convert the default too, and may not know how.
            out.up.push(change("DROP DEFAULT".to_owned()));
        }
        if old.identity && !c.identity {
            out.up.push(change("DROP IDENTITY".to_owned()));
        }
        if retyped {
            out.up.push(change(format!(
                "TYPE {0} USING {name}::{0}",
                type_name(&c.ty)
            )));
            if !widens(&old.ty, &c.ty) {
                out.losses.push(format!(
                    "changes `{}.{}` from {} to {}",
                    b.name, c.name, old.ty, c.ty
                ));
            }
            out.warnings.push(format!(
                "changing a type can rewrite `{}`, and nobody reads or writes it meanwhile",
                b.name
            ));
        }
        if let Some(default) = &c.default {
            if retyped || old.default != c.default {
                out.up.push(change(format!("SET DEFAULT {default}")));
            }
        }
        if old.nullable != c.nullable {
            let verb = if c.nullable { "DROP" } else { "SET" };
            out.up.push(change(format!("{verb} NOT NULL")));
            if !c.nullable {
                out.warnings.push(format!(
                    "it stops if a row of `{}` has no `{}`",
                    b.name, c.name
                ));
            }
        }
        if c.identity && !old.identity {
            out.up
                .push(change("ADD GENERATED BY DEFAULT AS IDENTITY".to_owned()));
        }
    }
    for c in &a.columns {
        if !b.columns.iter().any(|n| n.name == c.name) {
            out.up
                .push(alter(format!("DROP COLUMN {}", quote(&c.name))));
            out.losses
                .push(format!("drops the column `{}.{}`", b.name, c.name));
        }
    }
}

/// Whether every value of `from` is one of `to`.
fn widens(from: &str, to: &str) -> bool {
    let varchar = |ty: &str| -> Option<u32> {
        ty.strip_prefix("character varying(")?
            .strip_suffix(')')?
            .parse()
            .ok()
    };
    match (varchar(from), varchar(to)) {
        (Some(a), Some(b)) => a <= b,
        (Some(_), None) => to == "text",
        _ => matches!(
            (from, to),
            ("integer", "bigint" | "numeric" | "double precision") | ("bigint", "numeric")
        ),
    }
}

/// What a table has beside its columns and its key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Object {
    Unique(Vec<String>),
    Check(String),
    Index(Vec<String>),
    ForeignKey {
        column: String,
        table: String,
        key: String,
        on_delete: String,
    },
}

/// In the order they can be created: a foreign key needs the unique key it points at.
fn objects(table: &Table) -> BTreeSet<Object> {
    let uniques = table.uniques.iter().cloned().map(Object::Unique);
    let checks = table.checks.iter().cloned().map(Object::Check);
    let indexes = table.indexes.iter().cloned().map(Object::Index);
    let keys = table.foreign_keys.iter().map(|k| Object::ForeignKey {
        column: k.column.clone(),
        table: k.table.clone(),
        key: k.key.clone(),
        on_delete: k.on_delete.clone(),
    });
    uniques.chain(checks).chain(indexes).chain(keys).collect()
}

impl Object {
    fn name(&self, table: &str) -> String {
        let of = |columns: &[String], suffix| {
            let mut parts = vec![table];
            parts.extend(columns.iter().map(String::as_str));
            parts.push(suffix);
            named(&parts)
        };
        match self {
            Object::Unique(columns) => of(columns, "key"),
            Object::Index(columns) => of(columns, "idx"),
            Object::ForeignKey { column, .. } => of(std::slice::from_ref(column), "fkey"),
            Object::Check(condition) => {
                named(&[table, &format!("{:08x}", fingerprint(condition)), "check"])
            }
        }
    }

    fn add_to(&self, table: &str) -> String {
        let name = quote(&self.name(table));
        let list = |columns: &[String]| {
            columns
                .iter()
                .map(|c| quote(c))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let add =
            |what: String| format!("ALTER TABLE {} ADD CONSTRAINT {name} {what}", quote(table));
        match self {
            Object::Unique(columns) => add(format!("UNIQUE ({})", list(columns))),
            Object::Check(condition) => add(format!("CHECK ({condition})")),
            Object::Index(columns) => {
                format!(
                    "CREATE INDEX {name} ON {} ({})",
                    quote(table),
                    list(columns)
                )
            }
            Object::ForeignKey {
                column,
                table: target,
                key,
                on_delete,
            } => add(format!(
                "FOREIGN KEY ({}) REFERENCES {} ({}) ON DELETE {on_delete}",
                quote(column),
                quote(target),
                quote(key)
            )),
        }
    }

    fn drop_from(&self, table: &str) -> String {
        let name = quote(&self.name(table));
        match self {
            Object::Index(_) => format!("DROP INDEX {name}"),
            _ => format!("ALTER TABLE {} DROP CONSTRAINT {name}", quote(table)),
        }
    }

    /// The statement that gives this object of `old_table` the name `after` has in `table`.
    fn renamed(&self, old_table: &str, after: &Object, table: &str) -> Option<String> {
        let (from, to) = (self.name(old_table), after.name(table));
        (from != to).then(|| match self {
            Object::Index(_) => format!("ALTER INDEX {} RENAME TO {}", quote(&from), quote(&to)),
            _ => format!(
                "ALTER TABLE {} RENAME CONSTRAINT {} TO {}",
                quote(table),
                quote(&from),
                quote(&to)
            ),
        })
    }
}

fn create(t: &Table) -> String {
    let mut lines: Vec<String> = t
        .columns
        .iter()
        .map(|c| format!("    {}", definition(c)))
        .collect();
    let key: Vec<String> = t.primary_key.iter().map(|c| quote(c)).collect();
    lines.push(format!(
        "    CONSTRAINT {} PRIMARY KEY ({})",
        quote(&named(&[&t.name, "pkey"])),
        key.join(", ")
    ));
    format!(
        "CREATE TABLE {} (\n{}\n)",
        quote(&t.name),
        lines.join(",\n")
    )
}

fn definition(c: &Column) -> String {
    let mut out = format!("{} {}", quote(&c.name), type_name(&c.ty));
    if !c.nullable {
        out.push_str(" NOT NULL");
    }
    if c.identity {
        out.push_str(" GENERATED BY DEFAULT AS IDENTITY");
    }
    if let Some(default) = &c.default {
        let _ = write!(out, " DEFAULT {default}");
    }
    out
}

/// PostgreSQL's own types have spaces and brackets; an enum is a name like any other.
fn type_name(ty: &str) -> String {
    const BUILT_IN: [&str; 12] = [
        "integer",
        "bigint",
        "double precision",
        "text",
        "boolean",
        "timestamp with time zone",
        "numeric",
        "jsonb",
        "uuid",
        "bytea",
        "inet",
        "cidr",
    ];
    if BUILT_IN.contains(&ty) || ty == "macaddr" || ty.starts_with("character varying(") {
        ty.to_owned()
    } else {
        quote(ty)
    }
}

/// Always quoted, so that a table may be called `order`. No name has a quote in it.
fn quote(name: &str) -> String {
    format!("\"{name}\"")
}

/// The parts joined, in at most the 63 characters PostgreSQL keeps. It would cut the rest
/// in silence, and two long names could become one.
fn named(parts: &[&str]) -> String {
    let full = parts.join("_");
    if full.len() <= 63 {
        return full;
    }
    let suffix = parts.last().copied().unwrap_or_default();
    let tail = format!("_{:08x}_{suffix}", fingerprint(&full));
    format!("{}{tail}", &full[..63 - tail.len()])
}

/// FNV-1a. The names it makes are in databases, so it can never change; the standard
/// library's hasher makes no such promise.
fn fingerprint(text: &str) -> u32 {
    text.bytes().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

#[cfg(test)]
mod tests {
    use super::super::parse;
    use super::*;

    fn state(body: &str) -> Snapshot {
        Snapshot::of(&parse(&format!("namespace shop {{ {body} }}")).expect(body))
    }

    fn step(old: &str, new: &str, renames: &[&str]) -> Result<Migration, String> {
        let renames: Vec<Rename> = renames.iter().map(|r| r.parse().expect(r)).collect();
        diff(&state(old), &state(new), &renames)
    }

    #[test]
    fn nothing_changes_nothing() {
        let same = "enum E { a b } model A { id Uuid @id\n e E\n @@index([e]) }";
        assert!(step(same, same, &[]).unwrap().is_empty());
    }

    #[test]
    fn a_drop_that_could_be_a_rename_is_refused() {
        let old = "model A { id Uuid @id\n name String }";
        let new = "model A { id Uuid @id\n title String }";
        let refusal = step(old, new, &[]).unwrap_err();
        assert!(refusal.contains("--rename as.name=title"), "{refusal}");
        let moved = step(old, new, &["as.name=title"]).unwrap();
        assert_eq!(
            moved.up,
            [r#"ALTER TABLE "as" RENAME COLUMN "name" TO "title""#]
        );
        assert_eq!(
            moved.down,
            [r#"ALTER TABLE "as" RENAME COLUMN "title" TO "name""#]
        );
        assert!(moved.losses.is_empty());

        let table = "model B { id Uuid @id\n name String }";
        assert!(step(old, table, &[])
            .unwrap_err()
            .contains("--rename as=bs"));
        assert!(step(old, table, &["as=bs"]).is_ok());
        assert!(step(old, old, &["as.nope=title"]).is_err());
    }

    #[test]
    fn what_loses_data_says_so_and_does_not_pretend_to_be_undone() {
        let old = "model A { id Uuid @id\n n Int\n name String }";
        let gone = step(old, "model A { id Uuid @id\n n Int }", &[]).unwrap();
        assert_eq!(gone.losses, ["drops the column `as.name`"]);
        assert!(gone.down[0].contains("RAISE EXCEPTION"), "{gone:?}");
        assert!(gone.files().0.contains("-- LOSES DATA: drops the column"));

        let wider = step(old, "model A { id Uuid @id\n n BigInt\n name String }", &[]).unwrap();
        assert!(wider.losses.is_empty());
        let narrower = "model A { id Uuid @id\n n Int\n name String @db.VarChar(3) }";
        assert_eq!(step(old, narrower, &[]).unwrap().losses.len(), 1);
    }

    #[test]
    fn a_label_keeps_its_place_and_none_can_leave() {
        let old = "enum E { b d } model A { id Uuid @id\n e E }";
        let more = "enum E { a b c d } model A { id Uuid @id\n e E }";
        assert_eq!(
            step(old, more, &[]).unwrap().up,
            [
                r#"ALTER TYPE "e" ADD VALUE 'a' BEFORE 'b'"#,
                r#"ALTER TYPE "e" ADD VALUE 'c' AFTER 'b'"#
            ]
        );
        assert!(step(more, old, &[]).unwrap_err().contains("loses a label"));
        let used = more.replace("e E", "e E @default(c)");
        assert!(step(old, &used, &[])
            .unwrap_err()
            .contains("one transaction"));
        assert!(step(more, &used, &[]).is_ok());
    }

    #[test]
    fn a_long_name_is_cut_without_two_becoming_one() {
        let long = "a".repeat(60);
        let (x, y) = (named(&[&long, "one", "idx"]), named(&[&long, "two", "idx"]));
        assert_eq!((x.len(), y.len()), (63, 63));
        assert!(x != y && x.ends_with("_idx"));
        assert_eq!(named(&["t", "c", "key"]), "t_c_key");
    }

    #[test]
    fn a_snapshot_survives_its_file() {
        let s = state(
            "enum E { a } model A { id Int @id @default(autoincrement())\n e E? @default(a) }",
        );
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Snapshot>(&json).unwrap(), s);
    }
}
