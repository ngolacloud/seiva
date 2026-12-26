//! The structure of a module's tables (ADR 0064): the `model` blocks of its `namespace` in
//! `schema/<project>.schema`, their mirror in Rust (`model.rs`, the `*Row` structs) and the
//! SQL that takes a database from one structure to the next.
//!
//! Everything here is pure. `seiva schema sync` reads the three places a structure is
//! written (the schema, the Rust mirror and `schema/<project>.lock`, where both stood the
//! last time they agreed), asks [`merge`] for the one they lead to, and writes it back.

use std::collections::BTreeSet;
use std::fmt::Write as _;

/// The longest name PostgreSQL keeps.
const MAX_NAME: usize = 63;

/// The type of a column, as the schema names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnType {
    String,
    Boolean,
    Int,
    BigInt,
    Float,
    Uuid,
    Bytes,
    DateTime,
    Decimal,
    Json,
}

/// The name in the schema, the PostgreSQL type, and the Rust type of a row. A type with no
/// Rust one needs a crate the module does not have, so its column is `@ignore`.
const TYPES: [(ColumnType, &str, &str, Option<&str>); 10] = [
    (ColumnType::String, "String", "text", Some("String")),
    (ColumnType::Boolean, "Boolean", "boolean", Some("bool")),
    (ColumnType::Int, "Int", "integer", Some("i32")),
    (ColumnType::BigInt, "BigInt", "bigint", Some("i64")),
    (ColumnType::Float, "Float", "double precision", Some("f64")),
    (ColumnType::Uuid, "Uuid", "uuid", Some("uuid::Uuid")),
    (ColumnType::Bytes, "Bytes", "bytea", Some("Vec<u8>")),
    (ColumnType::DateTime, "DateTime", "timestamptz", None),
    (ColumnType::Decimal, "Decimal", "numeric", None),
    (ColumnType::Json, "Json", "jsonb", None),
];

impl ColumnType {
    fn row(self) -> &'static (ColumnType, &'static str, &'static str, Option<&'static str>) {
        TYPES
            .iter()
            .find(|(ty, ..)| *ty == self)
            .expect("every type is in the table")
    }

    fn schema(self) -> &'static str {
        self.row().1
    }

    fn sql(self) -> &'static str {
        self.row().2
    }

    fn rust(self) -> Option<&'static str> {
        self.row().3
    }
}

/// One column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub ty: ColumnType,
    pub optional: bool,
    pub id: bool,
    pub unique: bool,
    /// `@default(...)`, as written between the parentheses.
    pub default: Option<String>,
    /// `@ignore`: the database has it and the Rust row does not.
    pub ignore: bool,
}

/// One table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub name: String,
    /// `@@map("...")`, when the table is not called `<module>_<model>s`.
    pub map: Option<String>,
    pub columns: Vec<Column>,
    /// `@@index([a, b])` and `@@unique([a, b])`: whether it is unique, and the columns.
    pub indexes: Vec<(bool, Vec<String>)>,
}

/// What the Rust row says about a column: nothing else is its business.
type Mirror = (ColumnType, bool);

impl Column {
    fn mirror(&self) -> Option<Mirror> {
        (!self.ignore).then_some((self.ty, self.optional))
    }

    fn describe(&self) -> String {
        format!(
            "{}{}{}",
            self.ty.schema(),
            if self.optional { "?" } else { "" },
            if self.ignore { " @ignore" } else { "" }
        )
    }
}

impl Model {
    /// The table that keeps the model.
    #[must_use]
    pub fn table(&self, module: &str) -> String {
        self.map
            .clone()
            .unwrap_or_else(|| format!("{module}_{}s", snake(&self.name)))
    }

    fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }

    fn visible(&self) -> impl Iterator<Item = &Column> {
        self.columns.iter().filter(|c| !c.ignore)
    }

    /// Every index of the table: name, whether it is unique, columns.
    fn all_indexes(&self, table: &str) -> Vec<(String, bool, Vec<String>)> {
        self.columns
            .iter()
            .filter(|c| c.unique)
            .map(|c| (true, vec![c.name.clone()]))
            .chain(self.indexes.iter().cloned())
            .map(|(unique, columns)| {
                let end = if unique { "key" } else { "idx" };
                (
                    format!("{table}_{}_{end}", columns.join("_")),
                    unique,
                    columns,
                )
            })
            .collect()
    }
}

fn snake(pascal: &str) -> String {
    let mut out = String::new();
    for c in pascal.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

fn is_column_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && name.len() <= MAX_NAME
}

fn is_model_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.chars().all(|c| c.is_ascii_alphanumeric())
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

// --- the schema ----------------------------------------------------------------

/// The models of `module` in a project schema or lock; `None` when it has no namespace.
///
/// # Errors
///
/// The line that is not understood: nothing in a namespace is skipped in silence, or the
/// database would lack what its engineer wrote.
pub fn parse_models(schema: &str, module: &str) -> Result<Option<Vec<Model>>, String> {
    let blocks = super::schema_blocks(schema);
    let Some(namespace) = super::find_block(&blocks, "namespace", module) else {
        return Ok(None);
    };
    let first = 1 + schema[..namespace.body_start].matches('\n').count();
    let mut models: Vec<Model> = Vec::new();
    let mut open: Option<Model> = None;
    for (offset, raw) in schema[namespace.body_start..namespace.body_end]
        .split('\n')
        .enumerate()
    {
        let line = uncommented(raw).trim();
        let fail = |why: String| format!("line {}: {why}", first + offset);
        if line.is_empty() {
            continue;
        }
        if let Some(model) = &mut open {
            if line == "}" {
                let model = open.take().expect("it is open");
                check_model(module, &model).map_err(fail)?;
                models.push(model);
            } else if let Some(attribute) = line.strip_prefix("@@") {
                model_attribute(model, attribute).map_err(fail)?;
            } else if let Some(column) = parse_column(line).map_err(fail)? {
                if model.column(&column.name).is_some() {
                    return Err(fail(format!("column `{}` is there twice", column.name)));
                }
                model.columns.push(column);
            }
            continue;
        }
        let name = line
            .strip_prefix("model ")
            .and_then(|rest| rest.trim().strip_suffix('{'))
            .map(str::trim)
            .ok_or_else(|| fail(format!("`{line}` is not `model <Name> {{`")))?;
        if !is_model_name(name) {
            return Err(fail(format!("`{name}` is not a model name (`OrderLine`)")));
        }
        if models.iter().any(|m| m.name == name) {
            return Err(fail(format!("model `{name}` is there twice")));
        }
        open = Some(Model {
            name: name.to_owned(),
            map: None,
            columns: Vec::new(),
            indexes: Vec::new(),
        });
    }
    match open {
        Some(model) => Err(format!("model `{}` is not closed", model.name)),
        None => Ok(Some(models)),
    }
}

/// `name Type[?] [@attribute ...]`. `None` for a `@version` column, which only DORM keeps:
/// the records of the other layers have no concurrent update to protect (ADR 0060).
fn parse_column(line: &str) -> Result<Option<Column>, String> {
    let (name, rest) = line
        .split_once(char::is_whitespace)
        .ok_or_else(|| format!("`{line}` is not `name Type`"))?;
    if !is_column_name(name) {
        return Err(format!(
            "`{name}` is not a column name: lower case, digits and `_`, up to {MAX_NAME}"
        ));
    }
    let rest = rest.trim_start();
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (word, mut rest) = (&rest[..end], rest[end..].trim_start());
    let (word, optional) = match word.strip_suffix('?') {
        Some(word) => (word, true),
        None => (word, false),
    };
    let ty = TYPES
        .iter()
        .find(|(_, schema, ..)| *schema == word)
        .map(|(ty, ..)| *ty)
        .ok_or_else(|| {
            format!(
                "`{word}` is not a type: use {}",
                TYPES.map(|(_, schema, ..)| schema).join(", ")
            )
        })?;
    let mut column = Column {
        name: name.to_owned(),
        ty,
        optional,
        id: false,
        unique: false,
        default: None,
        ignore: false,
    };
    let mut version = false;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("@default(") {
            let end = closing_parenthesis(after)
                .ok_or_else(|| format!("`{rest}`: the parenthesis is not closed"))?;
            column.default = Some(after[..end].trim().to_owned());
            rest = after[end + 1..].trim_start();
            continue;
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        match &rest[..end] {
            "@id" => column.id = true,
            "@unique" => column.unique = true,
            "@ignore" => column.ignore = true,
            "@version" => version = true,
            other => {
                return Err(format!(
                    "`{other}` is not known here: use @id, @unique, @default(...), @ignore or \
                     @version. Write anything else by hand in a migration (`seiva db dev`)"
                ))
            }
        }
        rest = rest[end..].trim_start();
    }
    if version {
        return Ok(None);
    }
    default_sql(&column)?;
    let name = &column.name;
    if !column.ignore {
        // It is a field of the row too.
        super::validate_operation_name(name).map_err(|e| e.to_string())?;
    }
    if column.id && (column.optional || column.ignore) {
        return Err(format!("`{name}` is the @id: always there, and in the row"));
    }
    if ty.rust().is_none() && !column.ignore {
        return Err(format!(
            "`{name}`: the generated row has no {word}. Mark the column @ignore, and the \
             database keeps it while your own queries read it"
        ));
    }
    if column.ignore && !optional && column.default.is_none() {
        return Err(format!(
            "`{name}` is @ignore and required, so every INSERT of the service would fail: make \
             it optional or give it a @default"
        ));
    }
    Ok(Some(column))
}

/// The offset of the `)` that closes what `text` starts inside of.
fn closing_parenthesis(text: &str) -> Option<usize> {
    let (mut depth, mut quoted) = (0, false);
    for (i, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted && depth == 0 => return Some(i),
            ')' if !quoted => depth -= 1,
            _ => {}
        }
    }
    None
}

fn model_attribute(model: &mut Model, attribute: &str) -> Result<(), String> {
    let inside = |name: &str, open: &str, close: &str| {
        attribute
            .strip_prefix(name)
            .and_then(|rest| rest.trim().strip_prefix(open))
            .and_then(|rest| rest.strip_suffix(close))
            .map(str::trim)
    };
    if let Some(table) = inside("map", "(\"", "\")") {
        if !is_column_name(table) {
            return Err(format!("`{table}` is not a table name"));
        }
        model.map = Some(table.to_owned());
        return Ok(());
    }
    for (name, unique) in [("index", false), ("unique", true)] {
        if let Some(columns) = inside(name, "([", "])") {
            let columns = columns.split(',').map(|c| c.trim().to_owned()).collect();
            model.indexes.push((unique, columns));
            return Ok(());
        }
    }
    Err(format!(
        "`@@{attribute}` is not known here: use @@index([a, b]), @@unique([a, b]) or \
         @@map(\"table\")"
    ))
}

fn check_model(module: &str, model: &Model) -> Result<(), String> {
    let name = &model.name;
    let ids = model.columns.iter().filter(|c| c.id).count();
    if ids != 1 {
        return Err(format!(
            "model `{name}` needs one column with @id, not {ids}"
        ));
    }
    let table = model.table(module);
    let mut names = BTreeSet::from([table.clone()]);
    for (index, _, columns) in model.all_indexes(&table) {
        if let Some(missing) = columns.iter().find(|c| model.column(c).is_none()) {
            return Err(format!(
                "model `{name}` indexes `{missing}`, which is not one of its columns"
            ));
        }
        if !names.insert(index.clone()) {
            return Err(format!("model `{name}` has the index `{index}` twice"));
        }
    }
    match names.iter().find(|n| n.len() > MAX_NAME) {
        Some(long) => Err(format!(
            "`{long}` is longer than the {MAX_NAME} characters PostgreSQL keeps"
        )),
        None => Ok(()),
    }
}

/// The SQL of a column's default.
fn default_sql(column: &Column) -> Result<Option<String>, String> {
    let Some(value) = column.default.as_deref() else {
        return Ok(None);
    };
    let sql = match column.ty {
        ColumnType::String | ColumnType::Json => value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .filter(|v| !v.contains(['"', '\\']))
            .map(|v| format!("'{}'", v.replace('\'', "''"))),
        ColumnType::Boolean => matches!(value, "true" | "false").then(|| value.to_owned()),
        ColumnType::Int => value.parse::<i32>().ok().map(|n| n.to_string()),
        ColumnType::BigInt => value.parse::<i64>().ok().map(|n| n.to_string()),
        ColumnType::Float | ColumnType::Decimal => value
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .map(|_| value.to_owned()),
        ColumnType::Uuid => (value == "uuid()").then(|| "gen_random_uuid()".to_owned()),
        ColumnType::DateTime => (value == "now()").then(|| "now()".to_owned()),
        ColumnType::Bytes => None,
    };
    sql.map(Some).ok_or_else(|| {
        format!(
            "`@default({value})` is not a default for {}: write a number, true, false, \
             \"text\", now() or uuid(), as its type asks",
            column.ty.schema()
        )
    })
}

fn render_column(column: &Column, name: usize, ty: usize) -> String {
    let mut line = format!(
        "    {:<name$} {:<ty$}",
        column.name,
        format!(
            "{}{}",
            column.ty.schema(),
            if column.optional { "?" } else { "" }
        )
    );
    for (set, word) in [(column.id, " @id"), (column.unique, " @unique")] {
        if set {
            line.push_str(word);
        }
    }
    if let Some(default) = &column.default {
        let _ = write!(line, " @default({default})");
    }
    if column.ignore {
        line.push_str(" @ignore");
    }
    format!("{}\n", line.trim_end())
}

fn render_model(model: &Model) -> String {
    let widest = |len: &dyn Fn(&Column) -> usize| model.columns.iter().map(len).max().unwrap_or(0);
    let name = widest(&|c| c.name.len());
    let ty = widest(&|c| c.ty.schema().len() + usize::from(c.optional));
    let mut out = format!("  model {} {{\n", model.name);
    for column in &model.columns {
        out.push_str(&render_column(column, name, ty));
    }
    if !model.indexes.is_empty() || model.map.is_some() {
        out.push('\n');
    }
    for (unique, columns) in &model.indexes {
        let word = if *unique { "unique" } else { "index" };
        let _ = writeln!(out, "    @@{word}([{}])", columns.join(", "));
    }
    if let Some(table) = &model.map {
        let _ = writeln!(out, "    @@map(\"{table}\")");
    }
    out.push_str("  }\n");
    out
}

/// `lock` with the namespace of `module` holding exactly `models`.
#[must_use]
pub fn lock_with(lock: Option<&str>, module: &str, models: &[Model]) -> String {
    const HEADER: &str = "\
// Written by `seiva schema sync`: the structure the schema, the Rust rows and the
// migrations last agreed on (ADR 0064). Commit it, and do not edit it.
";
    let lock = lock.unwrap_or(HEADER);
    let models: Vec<String> = models.iter().map(render_model).collect();
    let block = format!("namespace {module} {{\n{}}}\n", models.join("\n"));
    let blocks = super::schema_blocks(lock);
    match super::find_block(&blocks, "namespace", module) {
        Some(old) => format!("{}{block}{}", &lock[..old.start], &lock[old.end..]),
        None => format!("{lock}\n{block}"),
    }
}

/// `schema` with the changes `target` brings to the models of `module`. Lines that did not
/// change keep their comments and their place.
#[must_use]
pub fn schema_with(schema: &str, module: &str, current: &[Model], target: &[Model]) -> String {
    let mut out = schema.to_owned();
    for old in current.iter().filter(|m| find(target, &m.name).is_none()) {
        if let Some((start, end, _)) = model_span(&out, module, &old.name) {
            out.replace_range(start..end, "");
        }
    }
    for model in target {
        let Some(old) = find(current, &model.name) else {
            let blocks = super::schema_blocks(&out);
            if let Some(namespace) = super::find_block(&blocks, "namespace", module) {
                out = super::insert_in_block(&out, namespace, &render_model(model));
            }
            continue;
        };
        if old == model {
            continue;
        }
        let Some((start, end, body)) = model_span(&out, module, &model.name) else {
            continue;
        };
        let (name, ty) = (7, 0);
        let mut text = out[start..body].to_owned();
        let mut attributes = String::new();
        for line in out[body..end].split_inclusive('\n') {
            let word = uncommented(line).trim();
            let column = word.split_whitespace().next().unwrap_or_default();
            if word.starts_with("@@") || word == "}" || !attributes.is_empty() {
                attributes.push_str(line);
                continue;
            }
            match (old.column(column), model.column(column)) {
                (Some(before), Some(after)) if before != after => {
                    let comment = &line[uncommented(line).len()..];
                    let new = render_column(after, name, ty);
                    let space = if comment.starts_with("//") { " " } else { "" };
                    text.push_str(new.trim_end());
                    text.push_str(space);
                    text.push_str(comment.trim_end());
                    text.push('\n');
                }
                (Some(_), None) => {}
                _ => text.push_str(line),
            }
        }
        // The blank line that parts the columns from the attributes stays below the new ones.
        let blank = text.len() - text.trim_end_matches('\n').len();
        let tail = text.split_off(text.len() - blank.saturating_sub(1));
        for new in model
            .columns
            .iter()
            .filter(|c| old.column(&c.name).is_none())
        {
            text.push_str(&render_column(new, name, ty));
        }
        out.replace_range(start..end, &format!("{text}{tail}{attributes}"));
    }
    out
}

/// Checks each model of `target` as a whole: a merge can put two valid halves together.
///
/// # Errors
///
/// The first model PostgreSQL would refuse.
pub fn check(module: &str, target: &[Model]) -> Result<(), String> {
    let mut tables = BTreeSet::new();
    for model in target {
        check_model(module, model)?;
        if !tables.insert(model.table(module)) {
            return Err(format!(
                "two models use the table `{}`",
                model.table(module)
            ));
        }
    }
    Ok(())
}

/// Whether `rows` are the mirror of `models`.
#[must_use]
pub fn is_mirror(models: &[Model], rows: &[Row]) -> bool {
    models.len() == rows.len()
        && models
            .iter()
            .all(|m| rows.iter().any(|r| r.model == m.name && row_is(m, r)))
}

/// Whether the two structures give the same rows in Rust.
#[must_use]
pub fn same_rows(before: &[Model], after: &[Model]) -> bool {
    let fields = |models: &[Model]| -> BTreeSet<String> {
        let of = |m: &Model| -> Vec<String> {
            m.visible()
                .map(|c| format!("{}.{} {}", m.name, c.name, c.describe()))
                .collect()
        };
        models.iter().flat_map(of).collect()
    };
    fields(before) == fields(after)
}

/// `schema` without the `@version` line [`super::append_namespace_block`] gives `module`:
/// a sqlx table has no such column (ADR 0060).
#[must_use]
pub fn without_version(schema: &str, module: &str) -> String {
    let blocks = super::schema_blocks(schema);
    let Some(namespace) = super::find_block(&blocks, "namespace", module) else {
        return schema.to_owned();
    };
    let body: String = schema[namespace.body_start..namespace.body_end]
        .split_inclusive('\n')
        .filter(|line| !uncommented(line).trim_end().ends_with(" @version"))
        .collect();
    format!(
        "{}{body}{}",
        &schema[..namespace.body_start],
        &schema[namespace.body_end..]
    )
}

/// `schema` with a column renamed where it stands, in its line and in the indexes.
#[must_use]
pub fn rename_in_schema(schema: &str, rename: &Rename) -> String {
    let current = parse_models(schema, &rename.module).ok().flatten();
    let there = |name: &str| {
        let model = current.as_deref().and_then(|m| find(m, &rename.model));
        model.is_some_and(|m| m.column(name).is_some())
    };
    let span = model_span(schema, &rename.module, &rename.model);
    let Some((_, end, body)) = span.filter(|_| there(&rename.from) && !there(&rename.to)) else {
        return schema.to_owned();
    };
    let mut out = schema[..body].to_owned();
    for line in schema[body..end].split_inclusive('\n') {
        let code = uncommented(line);
        let attribute = code.trim_start().starts_with("@@") && !code.contains("@@map");
        let mut left = code;
        let mut first = true;
        while !left.is_empty() {
            let word = left
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(left.len());
            if word == 0 {
                let c = left.chars().next().map_or(1, char::len_utf8);
                out.push_str(&left[..c]);
                left = &left[c..];
                continue;
            }
            let rename_it = left[..word] == rename.from && (first || attribute);
            out.push_str(if rename_it { &rename.to } else { &left[..word] });
            first = false;
            left = &left[word..];
        }
        out.push_str(&line[code.len()..]);
    }
    out.push_str(&schema[end..]);
    out
}

/// The model a module starts with: `Record`, with its `fields`.
pub(super) fn record_model(fields: &[super::Field]) -> Model {
    let columns = fields
        .iter()
        .map(|f| format!("{} {}\n", f.name(), f.schema_type()));
    let schema = format!(
        "namespace m {{\nmodel Record {{\nid Uuid @id\n{}}}\n}}\n",
        columns.collect::<String>()
    );
    parse_models(&schema, "m")
        .ok()
        .flatten()
        .and_then(|mut models| models.pop())
        .expect("a field that was accepted is a column")
}

/// Where `model <name> { … }` starts and ends (whole lines), and where its body starts.
fn model_span(schema: &str, module: &str, name: &str) -> Option<(usize, usize, usize)> {
    let blocks = super::schema_blocks(schema);
    let namespace = super::find_block(&blocks, "namespace", module)?;
    let body = &schema[namespace.body_start..namespace.body_end];
    let inner = super::schema_blocks(body);
    let model = super::find_block(&inner, "model", name)?;
    let at = namespace.body_start;
    let line = schema[at + model.body_start..].find('\n')? + 1;
    Some((
        at + model.start,
        at + model.end,
        at + model.body_start + line,
    ))
}

fn find<'a>(models: &'a [Model], name: &str) -> Option<&'a Model> {
    models.iter().find(|m| m.name == name)
}

// --- the Rust mirror -------------------------------------------------------------

/// `model.rs`: a struct for each table, and the statements that name its columns.
#[must_use]
pub fn render_rust(module: &str, models: &[Model]) -> String {
    let mut out = format!(
        "//! The tables of `{module}` as Rust: one struct for each `model` of `namespace {module}`\n\
         //! in the project schema (ADR 0064).\n\
         //!\n\
         //! `seiva schema sync` writes this file. Change a field of a struct here or a column\n\
         //! in the schema, and run it: each side takes what changed in the other, with a\n\
         //! migration. Rules and queries of your own go in the file above this one.\n"
    );
    for model in models {
        let row = format!("{}Row", model.name);
        let table = model.table(module);
        let columns: Vec<&Column> = model.visible().collect();
        let list = |make: &dyn Fn(usize, &Column) -> String, by: &str| {
            let parts: Vec<String> = columns
                .iter()
                .enumerate()
                .map(|(i, c)| make(i, c))
                .collect();
            parts.join(by)
        };
        let id = &columns
            .iter()
            .find(|c| c.id)
            .expect("a model has one @id")
            .name;
        let quoted = list(&|_, c| format!("\"{}\"", c.name), ", ");
        let updates: Vec<String> = columns
            .iter()
            .filter(|c| !c.id)
            .map(|c| format!("\"{0}\" = excluded.\"{0}\"", c.name))
            .collect();
        let conflict = if updates.is_empty() {
            "NOTHING".to_owned()
        } else {
            format!("UPDATE SET {}", updates.join(", "))
        };
        let _ = write!(
            out,
            "\n/// A row of `{table}`.\n\
             #[derive(Debug, Clone, PartialEq)]\n\
             pub struct {row} {{\n{fields}}}\n\n\
             impl {row} {{\n\
             \x20   /// The table.\n\
             \x20   pub const TABLE: &'static str = \"{table}\";\n\n\
             \x20   /// The columns [`{row}::read`] expects, for a query of your own.\n\
             \x20   pub const COLUMNS: &'static str = r#\"{quoted}\"#;\n\n\
             \x20   /// Every row, in the order of its key.\n\
             \x20   pub const SELECT: &'static str =\n\
             \x20       r#\"SELECT {quoted} FROM {table} ORDER BY \"{id}\"\"#;\n\n\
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
             \x20           r#\"INSERT INTO {table} ({quoted})\n\
             \x20              VALUES ({places})\n\
             \x20              ON CONFLICT (\"{id}\") DO {conflict}\"#,\n\
             \x20       )\n{binds}    }}\n}}\n",
            fields = list(&|_, c| format!("    pub {}: {},\n", c.name, rust_type(c)), ""),
            reads = list(
                &|_, c| format!("            {0}: row.try_get(\"{0}\")?,\n", c.name),
                ""
            ),
            places = list(&|i, _| format!("${}", i + 1), ", "),
            binds = list(&|_, c| format!("        .bind(self.{})\n", c.name), ""),
        );
    }
    out
}

fn rust_type(column: &Column) -> String {
    let ty = column.ty.rust().expect("a visible column has a Rust type");
    if column.optional {
        format!("Option<{ty}>")
    } else {
        ty.to_owned()
    }
}

/// A struct of `model.rs`: the model's name and its fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub model: String,
    pub fields: Vec<(String, Mirror)>,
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
                let model = name.strip_suffix("Row").filter(|m| is_model_name(m));
                let model = model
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
            rows.push(open.take().expect("it is open"));
        } else if !line.is_empty() {
            let field = line
                .strip_prefix("pub ")
                .and_then(|l| l.trim_end_matches(',').split_once(':'))
                .ok_or_else(|| fail(format!("`{line}` is not `pub name: Type,`")))?;
            let (name, ty) = (field.0.trim(), field.1.trim());
            if !is_column_name(name) {
                return Err(fail(format!("`{name}` is not a column name")));
            }
            let (inner, optional) =
                match ty.strip_prefix("Option<").and_then(|t| t.strip_suffix('>')) {
                    Some(inner) => (inner, true),
                    None => (ty, false),
                };
            let known = TYPES.iter().find(|(.., rust)| {
                *rust == Some(inner) || (inner == "Uuid" && *rust == Some("uuid::Uuid"))
            });
            let Some((ty, ..)) = known else {
                let types: Vec<&str> = TYPES.iter().filter_map(|(.., rust)| *rust).collect();
                return Err(fail(format!(
                    "`{ty}` is not the type of a column: use {}, or an Option of one, and \
                     convert where the row becomes the domain's",
                    types.join(", ")
                )));
            };
            if row.fields.iter().any(|(n, _)| n == name) {
                return Err(fail(format!("field `{name}` is there twice")));
            }
            row.fields.push((name.to_owned(), (*ty, optional)));
        }
    }
    match open {
        Some(row) => Err(format!("struct `{}Row` is not closed", row.model)),
        None => Ok(rows),
    }
}

fn struct_name(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("pub struct ")?;
    Some(rest.split([' ', '{', '(', '<', ';']).next().unwrap_or(rest))
}

/// Whether `source` is `model.rs` as generated for `base`, but for the structs themselves:
/// anything else a person wrote there would be lost when it is generated again.
#[must_use]
pub fn is_generated(source: &str, rows: &[Row], module: &str, base: &[Model]) -> bool {
    let kept: Vec<Model> = base
        .iter()
        .filter(|m| rows.iter().any(|r| r.model == m.name))
        .cloned()
        .collect();
    outside_structs(source) == outside_structs(&render_rust(module, &kept))
}

/// What is written outside the structs, without comments, spaces and the commas that
/// `rustfmt` adds.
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

// --- merge -----------------------------------------------------------------------

/// The structure `schema` and `rows` lead to, starting from `base`. A side that did not
/// change takes the other's change. `rows` is `None` for a module with no `model.rs`.
///
/// # Errors
///
/// Each model or column the two sides changed in different ways.
pub fn merge(
    base: &[Model],
    schema: &[Model],
    rows: Option<&[Row]>,
) -> Result<Vec<Model>, Vec<String>> {
    let Some(rows) = rows else {
        return Ok(schema.to_vec());
    };
    let mut out = Vec::new();
    let mut conflicts = Vec::new();
    for wanted in schema {
        let row = rows.iter().find(|r| r.model == wanted.name);
        match (find(base, &wanted.name), row) {
            (before, Some(row)) => out.push(merge_model(before, wanted, row, &mut conflicts)),
            // New in the schema.
            (None, None) => out.push(wanted.clone()),
            // The Rust side dropped it.
            (Some(before), None) if before == wanted => {}
            (Some(_), None) => conflicts.push(format!(
                "{0}: `{0}Row` was removed from Rust, and the schema changed the model",
                wanted.name
            )),
        }
    }
    for row in rows.iter().filter(|r| find(schema, &r.model).is_none()) {
        match find(base, &row.model) {
            None => match new_model(row) {
                Ok(model) => out.push(model),
                Err(why) => conflicts.push(why),
            },
            Some(before) if row_is(before, row) => {}
            Some(_) => conflicts.push(format!(
                "{0}: the model was removed from the schema, and `{0}Row` changed",
                row.model
            )),
        }
    }
    if conflicts.is_empty() {
        Ok(out)
    } else {
        Err(conflicts)
    }
}

/// Whether the struct is the mirror of `model`.
fn row_is(model: &Model, row: &Row) -> bool {
    let visible: Vec<_> = model.visible().collect();
    visible.len() == row.fields.len() && visible.iter().all(|c| field(row, &c.name) == c.mirror())
}

fn field(row: &Row, name: &str) -> Option<Mirror> {
    row.fields.iter().find(|(n, _)| n == name).map(|(_, m)| *m)
}

fn column_of(name: &str, (ty, optional): Mirror) -> Column {
    Column {
        name: name.to_owned(),
        ty,
        optional,
        id: false,
        unique: false,
        default: None,
        ignore: false,
    }
}

/// A model that only Rust has: its key is the field `id`.
fn new_model(row: &Row) -> Result<Model, String> {
    let mut columns: Vec<Column> = row.fields.iter().map(|(n, m)| column_of(n, *m)).collect();
    match columns.iter_mut().find(|c| c.name == "id" && !c.optional) {
        Some(id) => id.id = true,
        None => {
            return Err(format!(
                "{0}: `{0}Row` is new and has no `pub id`, which would be its key",
                row.model
            ))
        }
    }
    Ok(Model {
        name: row.model.clone(),
        map: None,
        columns,
        indexes: Vec::new(),
    })
}

fn merge_model(
    base: Option<&Model>,
    schema: &Model,
    row: &Row,
    conflicts: &mut Vec<String>,
) -> Model {
    let mut out = schema.clone();
    let names: Vec<&str> = {
        let mut seen = BTreeSet::new();
        let schema = schema.columns.iter().map(|c| c.name.as_str());
        let base = base
            .iter()
            .flat_map(|m| &m.columns)
            .map(|c| c.name.as_str());
        let rust = row.fields.iter().map(|(n, _)| n.as_str());
        schema
            .chain(rust)
            .chain(base)
            .filter(|n| seen.insert(*n))
            .collect()
    };
    for name in names {
        let before = base.and_then(|m| m.column(name));
        let wanted = schema.column(name);
        let rust = field(row, name);
        let seen = |c: Option<&Column>| c.and_then(Column::mirror);
        if rust == seen(before) || rust == seen(wanted) {
            // Rust did not change it, or both sides agree: the schema's column stands.
            continue;
        }
        if wanted != before {
            conflicts.push(format!(
                "{}.{name}: the schema has {}, Rust has {}",
                schema.name,
                wanted.map_or("no such column".to_owned(), Column::describe),
                rust.map_or("no such field".to_owned(), |m| column_of(name, m)
                    .describe()),
            ));
            continue;
        }
        match (rust, out.columns.iter().position(|c| c.name == name)) {
            (Some((ty, optional)), Some(at)) => {
                let column = &mut out.columns[at];
                (column.ty, column.optional, column.ignore) = (ty, optional, false);
            }
            (Some(mirror), None) => out.columns.push(column_of(name, mirror)),
            (None, Some(at)) => {
                out.columns.remove(at);
                out.indexes
                    .retain(|(_, columns)| !columns.iter().any(|c| c == name));
            }
            (None, None) => {}
        }
    }
    out
}

// --- renames ---------------------------------------------------------------------

/// `--rename <module>.<Model>.<old>=<new>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rename {
    pub module: String,
    pub model: String,
    pub from: String,
    pub to: String,
}

impl Rename {
    /// # Errors
    ///
    /// What the argument should look like.
    pub fn parse(text: &str) -> Result<Self, String> {
        let parse = || {
            let (path, to) = text.split_once('=')?;
            let mut parts = path.split('.');
            let rename = Self {
                module: parts.next()?.to_owned(),
                model: parts.next()?.to_owned(),
                from: parts.next()?.to_owned(),
                to: to.to_owned(),
            };
            (parts.next().is_none() && is_column_name(&rename.from) && is_column_name(&rename.to))
                .then_some(rename)
        };
        parse().ok_or_else(|| {
            format!("`{text}` is not `<module>.<Model>.<old>=<new>` (orders.Record.title=name)")
        })
    }

    /// Renames the column wherever the old name still is and the new one is not.
    pub fn in_models(&self, models: &mut [Model]) {
        for model in models.iter_mut().filter(|m| m.name == self.model) {
            if model.column(&self.to).is_some() {
                continue;
            }
            let columns = model.columns.iter_mut().map(|c| &mut c.name);
            for name in columns.chain(model.indexes.iter_mut().flat_map(|(_, c)| c)) {
                if *name == self.from {
                    name.clone_from(&self.to);
                }
            }
        }
    }

    /// The same in the structs of `model.rs`.
    pub fn in_rows(&self, rows: &mut [Row]) {
        for row in rows.iter_mut().filter(|r| r.model == self.model) {
            if field(row, &self.to).is_none() {
                for (name, _) in row.fields.iter_mut().filter(|(n, _)| *n == self.from) {
                    name.clone_from(&self.to);
                }
            }
        }
    }
}

// --- the migration ---------------------------------------------------------------

/// The SQL between two structures.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Change {
    pub up: String,
    pub down: String,
    /// What each step does, for a person.
    pub steps: Vec<String>,
    /// The steps that delete data.
    pub losses: Vec<String>,
}

impl Change {
    /// Adds a step. What undoes it goes first: the last step is the first undone.
    fn step(&mut self, what: String, up: &str, down: &str) {
        self.steps.push(what);
        let _ = writeln!(self.up, "{up}");
        self.down = format!("{down}\n{}", self.down);
    }
}

fn column_sql(column: &Column) -> Result<String, String> {
    let default = default_sql(column)?.map_or(String::new(), |d| format!(" DEFAULT {d}"));
    let null = if column.id {
        " PRIMARY KEY"
    } else if column.optional {
        ""
    } else {
        " NOT NULL"
    };
    Ok(format!(
        "\"{}\" {}{default}{null}",
        column.name,
        column.ty.sql()
    ))
}

fn create_table(table: &str, model: &Model) -> Result<String, String> {
    let columns: Result<Vec<String>, String> = model.columns.iter().map(column_sql).collect();
    let mut out = format!(
        "CREATE TABLE {table} (\n    {}\n);",
        columns?.join(",\n    ")
    );
    for index in model.all_indexes(table) {
        let _ = write!(out, "\n{}", create_index(table, &index));
    }
    Ok(out)
}

fn create_index(table: &str, (name, unique, columns): &(String, bool, Vec<String>)) -> String {
    let unique = if *unique { "UNIQUE " } else { "" };
    let columns: Vec<String> = columns.iter().map(|c| format!("\"{c}\"")).collect();
    format!(
        "CREATE {unique}INDEX {name} ON {table} ({});",
        columns.join(", ")
    )
}

/// The migration from `base` to `target`. `renames` have been applied to neither.
///
/// # Errors
///
/// Each change that cannot be written without a decision only a person can take.
pub fn migration(
    module: &str,
    base: &[Model],
    target: &[Model],
    renames: &[Rename],
) -> Result<Change, Vec<String>> {
    let mut change = Change::default();
    let mut refused = Vec::new();
    let mut base = base.to_vec();
    for rename in renames.iter().filter(|r| r.module == module) {
        let before = base.clone();
        rename.in_models(&mut base);
        let Some(old) = find(&before, &rename.model).filter(|_| before != base) else {
            refused.push(format!(
                "{}.{}: no column `{}` to rename to `{}`",
                module, rename.model, rename.from, rename.to
            ));
            continue;
        };
        let table = old.table(module);
        let sql = |from: &str, to: &str| {
            format!("ALTER TABLE {table} RENAME COLUMN \"{from}\" TO \"{to}\";")
        };
        let (mut up, mut down) = (sql(&rename.from, &rename.to), sql(&rename.to, &rename.from));
        let new = find(&base, &rename.model).expect("renaming keeps the model");
        let indexes = old
            .all_indexes(&table)
            .into_iter()
            .zip(new.all_indexes(&table));
        for ((was, ..), (is, ..)) in indexes.filter(|(was, is)| was.0 != is.0) {
            let _ = write!(up, "\nALTER INDEX {was} RENAME TO {is};");
            let _ = write!(down, "\nALTER INDEX {is} RENAME TO {was};");
        }
        change.step(
            format!("rename {table}.{} to {}", rename.from, rename.to),
            &up,
            &down,
        );
    }
    for model in target {
        let table = model.table(module);
        match find(&base, &model.name) {
            None => match create_table(&table, model) {
                Ok(sql) => change.step(
                    format!("create table {table}"),
                    &sql,
                    &format!("DROP TABLE {table};"),
                ),
                Err(why) => refused.push(why),
            },
            Some(before) => {
                if let Err(why) = alter(module, before, model, &mut change) {
                    refused.extend(why);
                }
            }
        }
    }
    for gone in base.iter().filter(|m| find(target, &m.name).is_none()) {
        let table = gone.table(module);
        change.losses.push(format!("table {table}"));
        match create_table(&table, gone) {
            Ok(sql) => change.step(
                format!("drop table {table}"),
                &format!("DROP TABLE {table};"),
                &sql,
            ),
            Err(why) => refused.push(why),
        }
    }
    if refused.is_empty() {
        Ok(change)
    } else {
        Err(refused)
    }
}

fn alter(
    module: &str,
    before: &Model,
    after: &Model,
    change: &mut Change,
) -> Result<(), Vec<String>> {
    let mut refused = Vec::new();
    let (was, table) = (before.table(module), after.table(module));
    if was != table {
        change.step(
            format!("rename table {was} to {table}"),
            &format!("ALTER TABLE {was} RENAME TO {table};"),
            &format!("ALTER TABLE {table} RENAME TO {was};"),
        );
    }
    // Under the old name of the table, which its indexes keep; they are made again below.
    let old_indexes = before.all_indexes(&was);
    let new_indexes = after.all_indexes(&table);
    for index in old_indexes.iter().filter(|i| !new_indexes.contains(i)) {
        change.step(
            format!("drop index {}", index.0),
            &format!("DROP INDEX {};", index.0),
            &create_index(&table, index),
        );
    }
    for column in &after.columns {
        let name = &column.name;
        let Some(old) = before.column(name) else {
            match add_column(&table, column) {
                Ok(sql) => change.step(
                    format!("add {table}.{name}"),
                    &sql,
                    &format!("ALTER TABLE {table} DROP COLUMN \"{name}\";"),
                ),
                Err(why) => refused.push(why),
            }
            continue;
        };
        if let Err(why) = alter_column(&table, old, column, change) {
            refused.push(why);
        }
    }
    for gone in &before.columns {
        if after.column(&gone.name).is_some() {
            continue;
        }
        let name = &gone.name;
        if gone.id {
            refused.push(format!(
                "{table}.{name} is the key: write that migration by hand"
            ));
            continue;
        }
        change.losses.push(format!("column {table}.{name}"));
        // The data is gone, so the way back cannot promise a value in every row.
        let back = Column {
            optional: gone.optional || gone.default.is_none(),
            ..gone.clone()
        };
        match column_sql(&back) {
            Ok(sql) => change.step(
                format!("drop {table}.{name}"),
                &format!("ALTER TABLE {table} DROP COLUMN \"{name}\";"),
                &format!("ALTER TABLE {table} ADD COLUMN {sql};"),
            ),
            Err(why) => refused.push(why),
        }
    }
    for index in new_indexes.iter().filter(|i| !old_indexes.contains(i)) {
        change.step(
            format!("create index {}", index.0),
            &create_index(&table, index),
            &format!("DROP INDEX {};", index.0),
        );
    }
    if refused.is_empty() {
        Ok(())
    } else {
        Err(refused)
    }
}

fn add_column(table: &str, column: &Column) -> Result<String, String> {
    let name = &column.name;
    if column.id {
        return Err(format!(
            "{table}.{name} is a new key: write that migration by hand"
        ));
    }
    if !column.optional && column.default.is_none() {
        return Err(format!(
            "{table}.{name} is new and required, and the rows already there have no value for \
             it. In the schema, make it `{0}?` or give it one: `{name} {0} @default(...)`",
            column.ty.schema()
        ));
    }
    Ok(format!(
        "ALTER TABLE {table} ADD COLUMN {};",
        column_sql(column)?
    ))
}

fn alter_column(
    table: &str,
    old: &Column,
    new: &Column,
    change: &mut Change,
) -> Result<(), String> {
    let name = &new.name;
    let alter = |what: &str| format!("ALTER TABLE {table} ALTER COLUMN \"{name}\" {what};");
    if old.id != new.id {
        return Err(format!("{table}.{name}: write a change of key by hand"));
    }
    if old.ty != new.ty {
        if (old.ty, new.ty) != (ColumnType::Int, ColumnType::BigInt) {
            return Err(format!(
                "{table}.{name}: {} to {} may lose or refuse values. Add a new column, move the \
                 data and drop the old one, or write the migration by hand",
                old.ty.schema(),
                new.ty.schema()
            ));
        }
        change.step(
            format!("widen {table}.{name} to bigint"),
            &alter("TYPE bigint"),
            &alter("TYPE integer"),
        );
    }
    let (was, is) = (default_sql(old)?, default_sql(new)?);
    if was != is {
        let set = |value: &Option<String>| match value {
            Some(value) => alter(&format!("SET DEFAULT {value}")),
            None => alter("DROP DEFAULT"),
        };
        change.step(format!("default of {table}.{name}"), &set(&is), &set(&was));
    }
    match (old.optional, new.optional) {
        (true, false) => {
            let fill = is.map_or(String::new(), |value| {
                format!("UPDATE {table} SET \"{name}\" = {value} WHERE \"{name}\" IS NULL;\n")
            });
            change.step(
                format!("require {table}.{name}"),
                &format!("{fill}{}", alter("SET NOT NULL")),
                &alter("DROP NOT NULL"),
            );
        }
        (false, true) => change.step(
            format!("allow no {table}.{name}"),
            &alter("DROP NOT NULL"),
            &alter("SET NOT NULL"),
        ),
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: &str = "datasource db {\n  provider = \"postgresql\"\n}\n\nnamespace notes {\n  // Owned by notes.\n  model Record {\n    id      Uuid   @id\n    title   String // what it says\n    version Int    @version\n  }\n}\n";

    fn models(body: &str) -> Vec<Model> {
        let schema = format!("namespace notes {{\nmodel Record {{\nid Uuid @id\n{body}\n}}\n}}\n");
        parse_models(&schema, "notes")
            .expect("it parses")
            .expect("a namespace")
    }

    fn rows(models: &[Model]) -> Vec<Row> {
        parse_rust(&render_rust("notes", models)).expect("what is rendered parses")
    }

    #[test]
    fn the_schema_the_lock_and_the_rust_mirror_say_the_same() {
        let all = models("title String @unique @default(\"a // b\")\nn Int?\nat DateTime @default(now()) @ignore\n@@index([title, n])\n@@map(\"old_notes\")");
        let lock = lock_with(None, "notes", &all);
        assert_eq!(
            parse_models(&lock, "notes"),
            Ok(Some(all.clone())),
            "{lock}"
        );
        assert_eq!(lock_with(Some(&lock), "notes", &all), lock);
        let rows = rows(&all);
        assert!(row_is(&all[0], &rows[0]), "{rows:?}");
        let rust = render_rust("notes", &all);
        assert!(is_generated(&rust, &rows, "notes", &all));
        let edited = rust.replace("ORDER BY", "WHERE n > 1 ORDER BY");
        assert!(!is_generated(&edited, &rows, "notes", &all));
    }

    #[test]
    fn what_the_schema_cannot_say_is_refused_with_its_line() {
        for (line, why) in [
            ("title Text", "is not a type"),
            ("title String @check(x)", "is not known here"),
            ("at DateTime", "@ignore"),
            ("at DateTime @ignore", "every INSERT"),
            ("n Int @default(\"1\")", "is not a default"),
            ("@@index([missing])", "is not one of its columns"),
            ("@@fulltext([id])", "is not known here"),
            ("Title String", "is not a column name"),
        ] {
            let schema =
                format!("namespace a {{\n  model B {{\n    id Uuid @id\n    {line}\n  }}\n}}\n");
            let error = parse_models(&schema, "a").expect_err(line);
            assert!(
                error.contains(why) && error.starts_with("line "),
                "{line}: {error}"
            );
        }
    }

    #[test]
    fn a_change_on_either_side_reaches_the_other_and_a_clash_is_refused() {
        let base = models("title String");
        let wider = models("title String\ncolor String?");
        // The schema changed.
        assert_eq!(merge(&base, &wider, Some(&rows(&base))), Ok(wider.clone()));
        // Rust changed.
        assert_eq!(merge(&base, &base, Some(&rows(&wider))), Ok(wider.clone()));
        // Both, the same way.
        assert_eq!(merge(&base, &wider, Some(&rows(&wider))), Ok(wider.clone()));
        // Both, in different columns.
        let schema = models("title String @unique");
        let both = models("title String @unique\ncolor String?");
        assert_eq!(merge(&base, &schema, Some(&rows(&wider))), Ok(both));
        // Both, the same column.
        let other = models("title String\ncolor Int?");
        let clash = merge(&base, &other, Some(&rows(&wider))).expect_err("a clash");
        assert_eq!(
            clash,
            ["Record.color: the schema has Int?, Rust has String?"]
        );
        // Removed in Rust, and its index with it.
        let indexed = models("title String\ncolor String?\n@@index([color])");
        assert_eq!(
            merge(&indexed, &indexed, Some(&rows(&base))),
            Ok(base.clone())
        );
        // An ignored column is not missing from Rust.
        let ignored = models("title String\nat DateTime? @ignore");
        assert_eq!(
            merge(&base, &ignored, Some(&rows(&base))),
            Ok(ignored.clone())
        );
        assert_eq!(merge(&ignored, &ignored, Some(&rows(&base))), Ok(ignored));
    }

    #[test]
    fn the_schema_keeps_the_comments_of_what_did_not_change() {
        let current = parse_models(SCHEMA, "notes").unwrap().unwrap();
        let target = models("title String?\ncolor String?\n@@index([color])");
        let mut with_index = target.clone();
        with_index[0].indexes.clear();
        let out = schema_with(SCHEMA, "notes", &current, &with_index);
        assert_eq!(parse_models(&out, "notes"), Ok(Some(with_index)), "{out}");
        for kept in [
            "// Owned by notes.",
            "// what it says",
            "@version",
            "datasource db",
        ] {
            assert!(out.contains(kept), "{kept}: {out}");
        }
        assert_eq!(schema_with(SCHEMA, "notes", &current, &current), SCHEMA);
        // A whole model comes and goes.
        let mut two = current.clone();
        two.push(Model {
            name: "Tag".into(),
            ..current[0].clone()
        });
        let added = schema_with(SCHEMA, "notes", &current, &two);
        assert_eq!(
            parse_models(&added, "notes"),
            Ok(Some(two.clone())),
            "{added}"
        );
        assert_eq!(schema_with(&added, "notes", &two, &current), SCHEMA);
    }

    #[test]
    fn a_migration_says_what_it_loses_and_refuses_what_it_cannot_decide() {
        let base = models("title String\nn Int");
        let target = models("title String @unique\nn BigInt\ncolor String @default(\"it's\")");
        let change = migration("notes", &base, &target, &[]).expect("a migration");
        assert_eq!(
            change.up,
            "ALTER TABLE notes_records ALTER COLUMN \"n\" TYPE bigint;\n\
             ALTER TABLE notes_records ADD COLUMN \"color\" text DEFAULT 'it''s' NOT NULL;\n\
             CREATE UNIQUE INDEX notes_records_title_key ON notes_records (\"title\");\n"
        );
        assert!(change
            .down
            .starts_with("DROP INDEX notes_records_title_key;\n"));
        assert!(change.losses.is_empty());

        let dropped = migration("notes", &base, &models("title String"), &[]).unwrap();
        assert_eq!(dropped.losses, ["column notes_records.n"]);
        let required = migration("notes", &base, &models("title String\nn Int\nz Int"), &[]);
        assert!(required.unwrap_err()[0].contains("new and required"));
        let narrower = migration("notes", &base, &models("title String\nn String"), &[]);
        assert!(narrower.unwrap_err()[0].contains("may lose"));
        assert_eq!(migration("notes", &base, &base, &[]), Ok(Change::default()));
    }

    #[test]
    fn a_rename_keeps_the_data_and_the_index() {
        let base = models("title String @unique");
        let target = models("name String @unique");
        let rename = Rename::parse("notes.Record.title=name").expect("a rename");
        let change =
            migration("notes", &base, &target, std::slice::from_ref(&rename)).expect("a migration");
        assert_eq!(
            change.up,
            "ALTER TABLE notes_records RENAME COLUMN \"title\" TO \"name\";\n\
             ALTER INDEX notes_records_title_key RENAME TO notes_records_name_key;\n"
        );
        assert!(change.losses.is_empty());
        let mut code = rows(&base);
        rename.in_rows(&mut code);
        assert!(row_is(&target[0], &code[0]));
        assert!(Rename::parse("title=name").is_err());
        assert!(migration("notes", &target, &target, &[rename]).is_err());
    }
}
