//! The Rust side of the tables of a module on plain sqlx (ADR 0064): `model.rs`, with a
//! `*Row` struct for each model, and what a change to one of them does to the schema.
//!
//! The schema can say more than a row can: a relation, a check, a length. So Rust never
//! replaces a model. It only asks for a few edits of the text, [`Edit`], which leave the
//! rest of each line, and the comments, as they are.

use super::migration::{sql_type, Rename};
use super::rust::identifier;
use super::{parse, snake, Kind, Model, Schema};
use crate::scaffold::{find_block, insert_in_block, schema_blocks};
use std::collections::BTreeSet;
use std::fmt::Write as _;

/// A type that a row can hold: in PostgreSQL, in the schema and in Rust.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Type(&'static str, &'static str, &'static str);

/// The others need a crate that the module does not have, so the row leaves them out.
const TYPES: [Type; 7] = [
    Type("text", "String", "String"),
    Type("boolean", "Boolean", "bool"),
    Type("integer", "Int", "i32"),
    Type("bigint", "BigInt", "i64"),
    Type("double precision", "Float", "f64"),
    Type("uuid", "Uuid", "uuid::Uuid"),
    Type("bytea", "Bytes", "Vec<u8>"),
];

/// What a row says about a column: nothing else is its business.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mirror {
    ty: Type,
    optional: bool,
}

impl std::fmt::Display for Mirror {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.ty.1, if self.optional { "?" } else { "" })
    }
}

/// A `*Row` struct: the name of its model, and its fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Without the `Row` at its end.
    pub model: String,
    fields: Vec<(String, Mirror)>,
}

impl Row {
    fn field(&self, name: &str) -> Option<Mirror> {
        self.fields.iter().find(|(n, _)| n == name).map(|(_, m)| *m)
    }

    /// Whether the two have the same fields, in any order.
    fn is(&self, other: &Self) -> bool {
        self.fields.len() == other.fields.len()
            && self.fields.iter().all(|(n, m)| other.field(n) == Some(*m))
    }
}

/// The name of a column in a row, without the `r#` that some need in the source.
fn field_name(column: &str) -> String {
    identifier(column).trim_start_matches("r#").to_owned()
}

fn mirror(schema: &Schema, field: &super::Field) -> Option<Mirror> {
    if !field.is_column() || field.ignore {
        return None;
    }
    let sql = sql_type(schema, field);
    let sql = if sql.starts_with("character varying(") {
        "text"
    } else {
        &sql
    };
    let ty = *TYPES.iter().find(|ty| ty.0 == sql)?;
    Some(Mirror {
        ty,
        optional: field.nullable,
    })
}

fn models<'a>(schema: &'a Schema, module: &'a str) -> impl Iterator<Item = &'a Model> {
    schema.models.iter().filter(move |m| m.namespace == module)
}

/// The rows of the models of `module` that `keep` takes, by name.
#[must_use]
pub fn rows_of(schema: &Schema, module: &str, keep: &dyn Fn(&str) -> bool) -> Vec<Row> {
    models(schema, module)
        .filter(|m| keep(&m.name))
        .map(|m| Row {
            model: m.name.clone(),
            fields: m
                .fields
                .iter()
                .filter_map(|f| Some((field_name(&f.column), mirror(schema, f)?)))
                .collect(),
        })
        .collect()
}

/// Whether an INSERT of each row can work: a column it leaves out needs another source.
///
/// # Errors
///
/// The first column that has none.
pub fn check(schema: &Schema, module: &str, keep: &dyn Fn(&str) -> bool) -> Result<(), String> {
    for model in models(schema, module).filter(|m| keep(&m.name)) {
        for field in model.fields.iter().filter(|f| f.is_column()) {
            let filled = field.nullable || field.default.is_some();
            if mirror(schema, field).is_none() && !filled {
                return Err(format!(
                    "line {}: the row of `{}` leaves out `{}`, which is required, so every INSERT \
                     would fail: make it optional, or give it a `@default`",
                    field.line, model.name, field.name
                ));
            }
        }
    }
    Ok(())
}

// --- model.rs --------------------------------------------------------------------

/// `model.rs`: a struct for each table, and the statements that name its columns.
#[must_use]
pub fn render(schema: &Schema, module: &str, keep: &dyn Fn(&str) -> bool) -> String {
    let mut out = format!(
        "//! The tables of `{module}` as Rust: one struct for each `model` of `namespace {module}`\n\
         //! in the project schema (ADR 0064).\n\
         //!\n\
         //! `seiva schema sync` writes this file. Change a field of a struct here or a column\n\
         //! in the schema, and run it: each side takes what changed in the other, with a\n\
         //! migration. Rules and queries of your own go in the file above this one.\n"
    );
    for model in models(schema, module).filter(|m| keep(&m.name)) {
        render_row(&mut out, schema, model);
    }
    out
}

fn render_row(out: &mut String, schema: &Schema, model: &Model) {
    let row = format!("{}Row", model.name);
    let table = &model.table;
    let columns: Vec<(&str, String, Mirror)> = model
        .fields
        .iter()
        .filter_map(|f| {
            let name = identifier(&f.column);
            Some((f.column.as_str(), name, mirror(schema, f)?))
        })
        .collect();
    let left_out: Vec<String> = model
        .fields
        .iter()
        .filter(|f| f.is_column() && mirror(schema, f).is_none())
        .map(|f| format!("`{}`", f.column))
        .collect();
    let note = if left_out.is_empty() {
        String::new()
    } else {
        format!("/// Only in the database: {}.\n", left_out.join(", "))
    };
    let list = |names: &mut dyn Iterator<Item = &str>| {
        let quoted: Vec<String> = names.map(|n| format!("\"{n}\"")).collect();
        quoted.join(", ")
    };
    let is_key = |name: &str| model.key().any(|k| k.column == name);
    let key = list(&mut model.key().map(|k| k.column.as_str()));
    let quoted = list(&mut columns.iter().map(|c| c.0));
    let updates: Vec<String> = columns
        .iter()
        .filter(|c| !is_key(c.0))
        .map(|c| format!("\"{0}\" = excluded.\"{0}\"", c.0))
        .collect();
    let conflict = if updates.is_empty() {
        "NOTHING".to_owned()
    } else {
        format!("UPDATE SET {}", updates.join(", "))
    };
    let places: Vec<String> = (1..=columns.len()).map(|n| format!("${n}")).collect();
    let (mut fields, mut reads, mut binds) = (String::new(), String::new(), String::new());
    for (column, name, Mirror { ty, optional }) in &columns {
        let ty = if *optional {
            format!("Option<{}>", ty.2)
        } else {
            ty.2.to_owned()
        };
        let _ = writeln!(fields, "    pub {name}: {ty},");
        let _ = writeln!(reads, "            {name}: row.try_get(\"{column}\")?,");
        let _ = writeln!(binds, "        .bind(self.{name})");
    }
    let _ = write!(
        out,
        "\n/// A row of `{table}`.\n{note}\
         #[derive(Debug, Clone, PartialEq)]\n\
         pub struct {row} {{\n{fields}}}\n\n\
         impl {row} {{\n\
         \x20   /// The table.\n\
         \x20   pub const TABLE: &'static str = \"{table}\";\n\n\
         \x20   /// The columns [`{row}::read`] expects, for a query of your own.\n\
         \x20   pub const COLUMNS: &'static str = r#\"{quoted}\"#;\n\n\
         \x20   /// Every row, in the order of its key.\n\
         \x20   pub const SELECT: &'static str =\n\
         \x20       r#\"SELECT {quoted} FROM \"{table}\" ORDER BY {key}\"#;\n\n\
         \x20   /// Reads a row that has [`{row}::COLUMNS`].\n\
         \x20   ///\n\
         \x20   /// # Errors\n\
         \x20   ///\n\
         \x20   /// A column that is not there, or has another type: a migration is missing.\n\
         \x20   pub fn read(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {{\n\
         \x20       use sqlx::Row;\n\
         \x20       Ok(Self {{\n{reads}        }})\n\
         \x20   }}\n\n\
         \x20   /// Inserts the row, or updates the one with its key.\n\
         \x20   pub fn upsert(\n\
         \x20       self,\n\
         \x20   ) -> sqlx::query::Query<'static, sqlx::Postgres, sqlx::postgres::PgArguments> {{\n\
         \x20       sqlx::query(\n\
         \x20           r#\"INSERT INTO \"{table}\" ({quoted})\n\
         \x20              VALUES ({places})\n\
         \x20              ON CONFLICT ({key}) DO {conflict}\"#,\n\
         \x20       )\n{binds}    }}\n}}\n",
        places = places.join(", "),
    );
}

/// `line` without its `//` comment. A `//` inside quotes is text.
fn uncommented(line: &str) -> &str {
    let mut quoted = false;
    let bytes = line.as_bytes();
    for i in 0..bytes.len() {
        match bytes[i] {
            b'"' => quoted = !quoted,
            b'/' if !quoted && bytes.get(i + 1) == Some(&b'/') => return &line[..i],
            _ => {}
        }
    }
    line
}

/// The structs of `model.rs`.
///
/// # Errors
///
/// The line that is not a field, or whose type is not one a row has.
pub fn parse_rust(source: &str) -> Result<Vec<Row>, String> {
    let mut rows: Vec<Row> = Vec::new();
    let mut open: Option<Row> = None;
    for (index, raw) in source.lines().enumerate() {
        let line = uncommented(raw).trim();
        let fail = |why: String| format!("line {}: {why}", index + 1);
        let Some(row) = &mut open else {
            if let Some(name) = struct_name(line) {
                let model = name
                    .strip_suffix("Row")
                    .filter(|m| m.starts_with(|c: char| c.is_ascii_uppercase()))
                    .ok_or_else(|| fail(format!("`{name}` is not a row: name it `<Model>Row`")))?;
                if !line.ends_with('{') {
                    return Err(fail("write one field on each line".to_owned()));
                }
                open = Some(Row {
                    model: model.to_owned(),
                    fields: Vec::new(),
                });
            }
            continue;
        };
        if line == "}" {
            rows.extend(open.take());
        } else if !line.is_empty() {
            let (name, ty) = line
                .strip_prefix("pub ")
                .and_then(|l| l.trim_end_matches(',').split_once(':'))
                .ok_or_else(|| fail(format!("`{line}` is not `pub name: Type,`")))?;
            let (name, ty) = (name.trim().trim_start_matches("r#"), ty.trim());
            if snake(name) != name || name.is_empty() {
                return Err(fail(format!("`{name}` is not a column name")));
            }
            let mirror = mirror_of_rust(ty).ok_or_else(|| {
                let types: Vec<&str> = TYPES.iter().map(|ty| ty.2).collect();
                fail(format!(
                    "`{ty}` is not the type of a column: use {}, or an Option of one, and \
                     convert where the row becomes the domain's",
                    types.join(", ")
                ))
            })?;
            if row.field(name).is_some() {
                return Err(fail(format!("field `{name}` is there twice")));
            }
            row.fields.push((name.to_owned(), mirror));
        }
    }
    match open {
        Some(row) => Err(format!("struct `{}Row` is not closed", row.model)),
        None => Ok(rows),
    }
}

fn mirror_of_rust(ty: &str) -> Option<Mirror> {
    let inner = ty.strip_prefix("Option<").and_then(|t| t.strip_suffix('>'));
    let name = match inner.unwrap_or(ty) {
        "Uuid" => "uuid::Uuid",
        name => name,
    };
    Some(Mirror {
        ty: *TYPES.iter().find(|ty| ty.2 == name)?,
        optional: inner.is_some(),
    })
}

fn struct_name(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("pub struct ")?;
    Some(rest.split([' ', '{', '(', '<', ';']).next().unwrap_or(rest))
}

/// Whether two texts of `model.rs` differ in the structs alone: anything else a person wrote
/// there would be lost when it is generated again.
#[must_use]
pub fn same_outside_structs(a: &str, b: &str) -> bool {
    outside_structs(a) == outside_structs(b)
}

/// Without comments, spaces and the commas that `rustfmt` adds.
fn outside_structs(source: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for raw in source.lines() {
        let line = uncommented(raw).trim();
        if inside {
            inside = line != "}";
        } else if struct_name(line).is_some() {
            inside = line.ends_with('{');
        } else if !line.starts_with("#[derive(") {
            out.extend(line.chars().filter(|c| !c.is_whitespace() && *c != ','));
        }
    }
    out
}

// --- the two sides ---------------------------------------------------------------

/// What Rust asks of the schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    /// A model that only Rust has.
    AddModel(Row),
    /// A model whose struct is gone.
    DropModel(String),
    /// A column of this model that only Rust has.
    Add(String, String, Mirror),
    /// Another type, or another `?`.
    Set(String, String, Mirror),
    /// A column whose field is gone.
    Drop(String, String),
}

/// What `rust` changed since `base` that `schema` does not have. What only the schema
/// changed needs no edit: `model.rs` is written from it.
///
/// # Errors
///
/// Each model or column the two sides changed in different ways.
pub fn merge(base: &[Row], schema: &[Row], rust: &[Row]) -> Result<Vec<Edit>, Vec<String>> {
    let find = |rows: &[Row], name: &str| rows.iter().find(|r| r.model == name).cloned();
    let same = |a: &Option<Row>, b: &Option<Row>| match (a, b) {
        (Some(a), Some(b)) => a.is(b),
        (a, b) => a.is_none() && b.is_none(),
    };
    let (mut edits, mut clashes, mut seen) = (Vec::new(), Vec::new(), BTreeSet::new());
    for name in schema.iter().chain(rust).chain(base).map(|r| &r.model) {
        if !seen.insert(name) {
            continue;
        }
        let (was, wanted, row) = (find(base, name), find(schema, name), find(rust, name));
        if same(&row, &was) || same(&row, &wanted) {
            continue;
        }
        match (wanted, row) {
            (Some(wanted), Some(row)) => {
                merge_fields(was.as_ref(), &wanted, &row, &mut edits, &mut clashes);
            }
            (None, Some(row)) if was.is_none() => edits.push(Edit::AddModel(row)),
            (None, Some(_)) => clashes.push(format!(
                "{name}: the model was removed from the schema, and `{name}Row` changed"
            )),
            (wanted, None) if same(&wanted, &was) => edits.push(Edit::DropModel(name.clone())),
            (_, None) => clashes.push(format!(
                "{name}: `{name}Row` was removed from Rust, and the schema changed the model"
            )),
        }
    }
    if clashes.is_empty() {
        Ok(edits)
    } else {
        Err(clashes)
    }
}

fn merge_fields(
    was: Option<&Row>,
    schema: &Row,
    rust: &Row,
    edits: &mut Vec<Edit>,
    clashes: &mut Vec<String>,
) {
    let model = &schema.model;
    let mut seen = BTreeSet::new();
    let before = was.map(|r| r.fields.as_slice()).unwrap_or_default();
    for (name, _) in schema.fields.iter().chain(&rust.fields).chain(before) {
        if !seen.insert(name) {
            continue;
        }
        let was = was.and_then(|r| r.field(name));
        let (wanted, row) = (schema.field(name), rust.field(name));
        if row == was || row == wanted {
            continue;
        }
        if wanted != was {
            let say = |m: Option<Mirror>, none: &str| m.map_or(none.to_owned(), |m| m.to_string());
            clashes.push(format!(
                "{model}.{name}: the schema has {}, Rust has {}",
                say(wanted, "no such column"),
                say(row, "no such field")
            ));
            continue;
        }
        let (model, name) = (model.clone(), name.clone());
        edits.push(match (wanted, row) {
            (Some(_), Some(row)) => Edit::Set(model, name, row),
            (None, Some(row)) => Edit::Add(model, name, row),
            (_, None) => Edit::Drop(model, name),
        });
    }
}

/// `source`, a schema, with `edits` made in the namespace of `module`.
///
/// # Errors
///
/// An edit the schema has no room for, and says why.
pub fn apply(source: &str, module: &str, edits: &[Edit]) -> Result<String, String> {
    let schema = parse(source).map_err(|e| e.to_string())?;
    let mut text = Lines::of(source);
    let mut whole = String::new();
    for edit in edits {
        let (Edit::Add(name, ..)
        | Edit::Set(name, ..)
        | Edit::Drop(name, _)
        | Edit::DropModel(name)) = edit
        else {
            continue;
        };
        let model = models(&schema, module)
            .find(|m| m.name == *name)
            .ok_or_else(|| format!("the schema has no `model {name}`"))?;
        let field = |name: &str| {
            let field = model.fields.iter().filter(|f| f.is_column());
            field.clone().find(|f| field_name(&f.column) == name)
        };
        match edit {
            Edit::AddModel(_) => {}
            Edit::DropModel(_) => {
                for line in text.model(source, module, name)? {
                    text.0[line].clear();
                }
            }
            Edit::Add(_, column, mirror) => {
                if field(column).is_some() {
                    return Err(format!(
                        "{name}.{column}: the schema has this column, and the row leaves it out: \
                         change it in the schema"
                    ));
                }
                let last = model.fields.iter().map(|f| f.line).max().unwrap_or(1) - 1;
                // As it was: an edit before this one may have cleared it.
                let line = source.lines().nth(last).unwrap_or_default();
                let at = |c: &str| line.find(c).unwrap_or(4);
                let word = line.split_whitespace().next().unwrap_or_default();
                let indent = at(word);
                let kind = line.split_whitespace().nth(1).unwrap_or_default();
                let after = indent + word.len();
                let width = line[after..].find(kind).map_or(1, |n| after + n) - indent;
                let width = width.saturating_sub(1);
                let _ = writeln!(text.0[last], "{:indent$}{column:<width$} {mirror}", "");
            }
            Edit::Set(_, column, mirror) => {
                let field = field(column).ok_or_else(|| format!("{name} has no `{column}`"))?;
                let was = super::rows::mirror(&schema, field);
                let retyped = was.is_none_or(|was| was.ty != mirror.ty);
                if retyped && !matches!(field.kind, Kind::Scalar(_)) {
                    return Err(format!(
                        "{name}.{column}: its type comes from a relation, so change it in the \
                         schema"
                    ));
                }
                let line = &mut text.0[field.line - 1];
                let (start, end, optional) = type_word(line, &field.name)?;
                let word = if retyped {
                    mirror.ty.1.to_owned()
                } else {
                    line[start..end].to_owned()
                };
                let mark = if mirror.optional { "?" } else { "" };
                line.replace_range(start..end + usize::from(optional), &format!("{word}{mark}"));
            }
            Edit::Drop(_, column) => {
                let field = field(column).ok_or_else(|| format!("{name} has no `{column}`"))?;
                type_word(&text.0[field.line - 1], &field.name)?;
                text.0[field.line - 1].clear();
                for line in text.model(source, module, name)? {
                    let line = &mut text.0[line];
                    let code = uncommented(line).trim_start();
                    if (code.starts_with("@@index") || code.starts_with("@@unique"))
                        && words(code).any(|(_, w)| w == field.name)
                    {
                        line.clear();
                    }
                }
            }
        }
    }
    whole.extend(text.0);
    for edit in edits {
        let Edit::AddModel(row) = edit else { continue };
        let blocks = schema_blocks(&whole);
        let namespace = find_block(&blocks, "namespace", module)
            .ok_or_else(|| format!("the schema has no `namespace {module}`"))?;
        whole = insert_in_block(&whole, namespace, &new_model(row)?);
    }
    Ok(whole)
}

/// The text of a model that only Rust has: its key is the field `id`.
fn new_model(row: &Row) -> Result<String, String> {
    let id = row.field("id").filter(|id| !id.optional).ok_or_else(|| {
        format!(
            "{0}: `{0}Row` is new and has no `pub id`, which would be its key",
            row.model
        )
    })?;
    let mut out = format!("  model {} {{\n", row.model);
    let width = row.fields.iter().map(|(n, _)| n.len()).max().unwrap_or(0);
    for (name, mirror) in &row.fields {
        let key = match (name.as_str(), id.ty.1) {
            ("id", "BigInt") => " @id @default(autoincrement())",
            ("id", "Int") => return Err(format!("{}Row: a numbered `id` is an i64", row.model)),
            ("id", _) => " @id",
            _ => "",
        };
        let _ = writeln!(out, "    {name:<width$} {mirror}{key}");
    }
    out.push_str("  }\n");
    Ok(out)
}

/// The lines of a schema. An edit changes one in place, so the others keep their number.
struct Lines(Vec<String>);

impl Lines {
    fn of(source: &str) -> Self {
        let mut lines: Vec<String> = source.split_inclusive('\n').map(str::to_owned).collect();
        if let Some(last) = lines.last_mut().filter(|l| !l.ends_with('\n')) {
            last.push('\n');
        }
        Self(lines)
    }

    /// The lines of a model in the `source` these are of.
    fn model(
        &self,
        source: &str,
        module: &str,
        name: &str,
    ) -> Result<std::ops::Range<usize>, String> {
        let blocks = schema_blocks(source);
        let found = find_block(&blocks, "namespace", module).and_then(|namespace| {
            let body = &source[namespace.body_start..namespace.body_end];
            let inner = schema_blocks(body);
            let model = find_block(&inner, "model", name)?;
            let line = |at: usize| source[..namespace.body_start + at].matches('\n').count();
            let whole = body[..model.start].ends_with('\n') && body[..model.end].ends_with('\n');
            whole.then(|| line(model.start)..line(model.end))
        });
        found.ok_or_else(|| format!("put `model {name}` and its `}}` on lines of their own"))
    }
}

/// The names in `text`, with where each starts. A quoted text has none.
fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut quoted = false;
    let mut start = None;
    let ends = text.char_indices().chain([(text.len(), ' ')]);
    ends.filter_map(move |(i, c)| {
        if c == '"' {
            quoted = !quoted;
        }
        if !quoted && (c.is_ascii_alphanumeric() || c == '_') {
            start.get_or_insert(i);
            return None;
        }
        start.take().map(|from| (from, &text[from..i]))
    })
}

/// Where the type of `field` is on its line, and whether a `?` follows it.
fn type_word(line: &str, field: &str) -> Result<(usize, usize, bool), String> {
    let code = uncommented(line);
    let mut words = words(code);
    let first = words.next().filter(|(_, w)| *w == field);
    match (first, words.next()) {
        (Some(_), Some((at, word))) => {
            let end = at + word.len();
            Ok((at, end, code[end..].starts_with('?')))
        }
        _ => Err(format!("put the column `{field}` on a line of its own")),
    }
}

// --- renames ---------------------------------------------------------------------

/// `source` with a column that `rename` names under its new name, unless it already is.
///
/// # Errors
///
/// A table or a column that is not there.
pub fn rename_in_schema(source: &str, rename: &Rename) -> Result<String, String> {
    let Rename::Column { table, from, to } = rename else {
        return Ok(source.to_owned()); // The name of a table is changed by its author.
    };
    let schema = parse(source).map_err(|e| e.to_string())?;
    let model = schema
        .models
        .iter()
        .find(|m| m.table == *table)
        .ok_or_else(|| format!("--rename: the schema has no table `{table}`"))?;
    let column = |name: &str| model.fields.iter().find(|f| f.column == name);
    if column(to).is_some() {
        return Ok(source.to_owned());
    }
    let field = column(from).ok_or_else(|| format!("--rename: `{table}` has no `{from}`"))?;
    if snake(&field.name) != field.column {
        return Err(format!(
            "--rename: `{table}.{from}` has a `@map`: change it there, and run this again"
        ));
    }
    let mut text = Lines::of(source);
    type_word(&text.0[field.line - 1], &field.name)?;
    for index in text.model(source, &model.namespace, &model.name)? {
        let line = &mut text.0[index];
        let code = uncommented(line);
        let in_list = code.trim_start().starts_with("@@");
        let places: Vec<usize> = words(code)
            .take(if in_list { usize::MAX } else { 1 })
            .filter(|(_, w)| *w == field.name && (in_list || index == field.line - 1))
            .map(|(at, _)| at)
            .collect();
        for at in places.into_iter().rev() {
            line.replace_range(at..at + field.name.len(), to);
        }
    }
    Ok(text.0.concat())
}

/// `rows` under the names `rename` gives, where the new one is not there yet. `old` and
/// `new` are the schema before and now, which say which model a table is.
pub fn rename_in_rows(rows: &mut [Row], rename: &Rename, old: &Schema, new: &Schema) {
    let named = |schema: &Schema, table: &str| {
        let model = schema.models.iter().find(|m| m.table == table);
        model.map(|m| m.name.clone())
    };
    match rename {
        Rename::Table { from, to } => {
            let (Some(was), Some(is)) = (named(old, from), named(new, to)) else {
                return;
            };
            if !rows.iter().any(|r| r.model == is) {
                for row in rows.iter_mut().filter(|r| r.model == was) {
                    row.model.clone_from(&is);
                }
            }
        }
        Rename::Column { table, from, to } => {
            let (from, to) = (field_name(from), field_name(to));
            let model = named(new, table);
            for row in rows.iter_mut().filter(|r| Some(&r.model) == model.as_ref()) {
                if row.field(&to).is_none() {
                    for (name, _) in row.fields.iter_mut().filter(|(n, _)| *n == from) {
                        name.clone_from(&to);
                    }
                }
            }
        }
    }
}

// --- the record ------------------------------------------------------------------

/// `schema/<project>.lock`: the namespaces of `modules` as `source` has them, without the
/// comments. It is a schema, so what reads one reads the other.
#[must_use]
pub fn lock(source: &str, modules: &[String]) -> String {
    let mut out = "\
// Written by `seiva schema sync`: the schema as it was when the last migration was written
// (ADR 0064). The next one is the difference. Commit it, and do not edit it.
"
    .to_owned();
    let blocks = schema_blocks(source);
    for block in &blocks {
        if block.keyword != "namespace" || !modules.contains(&block.name) {
            continue;
        }
        out.push('\n');
        for line in source[block.start..block.end].lines() {
            let line = uncommented(line).trim_end();
            if !line.is_empty() {
                let _ = writeln!(out, "{line}");
            }
        }
    }
    out
}

/// The names of the namespaces in `source`, those without a model included.
#[must_use]
pub fn namespaces(source: &str) -> Vec<String> {
    let blocks = schema_blocks(source).into_iter();
    let namespaces = blocks.filter(|b| b.keyword == "namespace");
    namespaces.map(|b| b.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: &str = "datasource db {\n  provider = \"postgresql\"\n}\n\nnamespace notes {\n  // Owned by notes.\n  model Note {\n    id      Uuid   @id\n    title   String @db.VarChar(80) // what it says\n    color   String?\n\n    @@index([title])\n    @@index([color])\n  }\n}\n";

    fn rows(schema: &str) -> Vec<Row> {
        rows_of(&parse(schema).expect(schema), "notes", &|_| true)
    }

    fn after(schema: &str, rust: &[Row]) -> String {
        let edits = merge(&rows(SCHEMA), &rows(schema), rust).expect("no clash");
        let out = apply(schema, "notes", &edits).expect("it has room");
        assert_eq!(merge(&rows(SCHEMA), &rows(&out), rust), Ok(vec![]), "{out}");
        out
    }

    #[test]
    fn what_is_rendered_is_read_back() {
        let schema = parse(
            "namespace notes { enum Mood { ok }\n model Note {\n id Int @id @default(autoincrement())\n \
             type String\n self Int?\n at DateTime @default(now())\n mood Mood?\n \
             secret String? @ignore\n tags Tag[] }\n \
             model Tag { note Note\n name String\n @@id([note, name]) } }",
        )
        .expect("a schema");
        let rust = render(&schema, "notes", &|_| true);
        let read = parse_rust(&rust).expect("it parses");
        assert_eq!(read, rows_of(&schema, "notes", &|_| true), "{rust}");
        for part in [
            "/// Only in the database: `at`, `mood`, `secret`.",
            "pub r#type: String,",
            "self_: row.try_get(\"self\")?,",
            "pub note: i64,",
            r#"ON CONFLICT ("note", "name") DO NOTHING"#,
        ] {
            assert!(rust.contains(part), "{part}\n{rust}");
        }
        assert!(same_outside_structs(&rust, &rust.replace("i64", "i32")));
        let edited = rust.replace("ORDER BY", "WHERE true ORDER BY");
        assert!(!same_outside_structs(&rust, &edited));
    }

    #[test]
    fn a_change_in_rust_edits_only_its_own_lines() {
        let mut rust = rows(SCHEMA);
        rust[0].fields.retain(|(n, _)| n != "color");
        rust[0].fields[1].1.optional = true;
        let long = mirror_of_rust("Option<i64>").expect("a type");
        rust[0].fields.push(("size".to_owned(), long));
        let out = after(SCHEMA, &rust);
        assert!(
            out.contains(
                "    title   String? @db.VarChar(80) // what it says\n    size    BigInt?\n"
            ),
            "{out}"
        );
        assert!(!out.contains("color") && out.contains("@@index([title])"));
        assert!(out.contains("// Owned by notes.") && out.contains("datasource db"));

        // A whole model comes and goes.
        let mut two = rows(SCHEMA);
        let id = mirror_of_rust("Uuid").expect("a type");
        two.push(Row {
            model: "Tag".to_owned(),
            fields: vec![("id".to_owned(), id)],
        });
        let out = after(SCHEMA, &two);
        assert!(
            out.contains("  model Tag {\n    id Uuid @id\n  }\n}\n"),
            "{out}"
        );
        assert!(!after(SCHEMA, &[]).contains("model"));
    }

    #[test]
    fn both_sides_change_and_a_clash_is_refused() {
        let base = rows(SCHEMA);
        let wider = SCHEMA.replace("    color", "    size    Int?\n    color");
        assert_eq!(merge(&base, &rows(&wider), &base), Ok(vec![]));
        assert_eq!(merge(&base, &rows(&wider), &rows(&wider)), Ok(vec![]));
        let other = rows(&wider.replace("Int?", "String?"));
        assert_eq!(
            merge(&base, &rows(&wider), &other),
            Err(vec![
                "Note.size: the schema has Int?, Rust has String?".to_owned()
            ])
        );
        // The schema has it and the row does not: Rust cannot say what it is.
        let hidden = SCHEMA.replace("    color", "    at      DateTime?\n    color");
        let mut rust = base.clone();
        let text = mirror_of_rust("String").expect("a type");
        rust[0].fields.push(("at".to_owned(), text));
        let edits = merge(&base, &rows(&hidden), &rust).expect("only Rust changed");
        assert!(apply(&hidden, "notes", &edits)
            .unwrap_err()
            .contains("leaves it out"));
    }

    #[test]
    fn a_rename_reaches_the_line_the_indexes_and_the_row() {
        let rename: Rename = "notes.title=name".parse().expect("a rename");
        let out = rename_in_schema(SCHEMA, &rename).expect("it is there");
        assert!(
            out.contains("    name   String @db.VarChar(80) // what it says"),
            "{out}"
        );
        assert!(out.contains("@@index([name])"), "{out}");
        assert_eq!(rename_in_schema(&out, &rename).as_deref(), Ok(out.as_str()));
        let (old, new) = (parse(SCHEMA).unwrap(), parse(&out).unwrap());
        let mut code = rows(SCHEMA);
        rename_in_rows(&mut code, &rename, &old, &new);
        assert_eq!(code, rows(&out));
        assert!(rename_in_schema(SCHEMA, &"notes.no=x".parse().unwrap()).is_err());
    }

    #[test]
    fn a_required_column_the_row_leaves_out_is_refused() {
        let with = |line: &str| {
            let text = SCHEMA.replace("    color", &format!("    {line}\n    color"));
            check(&parse(&text).expect(line), "notes", &|_| true)
        };
        assert!(with("at DateTime").unwrap_err().contains("every INSERT"));
        assert!(with("at DateTime @default(now())").is_ok());
        assert!(with("at DateTime?").is_ok());
    }

    #[test]
    fn the_record_is_a_schema_that_means_the_same() {
        let source = format!("{SCHEMA}\nnamespace drafts {{\n}}\n");
        let record = lock(&source, &["notes".to_owned()]);
        assert_eq!(namespaces(&record), ["notes"]);
        assert!(!record.contains("what it says"));
        let (a, b) = (parse(&source).unwrap(), parse(&record).unwrap());
        assert_eq!(a.of_module("notes"), b.of_module("notes"));
    }
}
