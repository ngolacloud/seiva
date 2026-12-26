//! `seiva module new <name> --field title:string --field price:u64`: the fields of the
//! generated record, in place of the sample `title`.
//!
//! The layers are generated once, with `title`, and [`with_fields`] rewrites the places
//! that name it, as the lite shape rewrites crate paths. A module without `--field` is
//! therefore untouched, and both shapes take the same edit. A place that is no longer in
//! a template is an error, never a module with half its fields.

use super::{validate_name, GeneratedFile, ScaffoldError};

/// One field of a generated record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    name: String,
    kind: Kind,
    optional: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    String,
    Bool,
    I32,
    I64,
    U32,
    U64,
}

const KINDS: [(&str, Kind); 6] = [
    ("string", Kind::String),
    ("bool", Kind::Bool),
    ("i32", Kind::I32),
    ("i64", Kind::I64),
    ("u32", Kind::U32),
    ("u64", Kind::U64),
];

/// Names the record already has: its identifier, and the version the schema keeps.
const TAKEN: [&str; 2] = ["id", "version"];

/// Reads `name:type` specifications; `name:type:optional` is an optional field. (Not
/// `type?`: zsh takes an unquoted `?` for a file pattern and never runs the command.)
///
/// # Errors
///
/// A message naming the specification that is wrong and what would be right.
pub fn parse_fields(specs: &[String]) -> Result<Vec<Field>, String> {
    let mut fields: Vec<Field> = Vec::new();
    for spec in specs {
        let field = parse_field(spec)?;
        if fields.iter().any(|f| f.name == field.name) {
            return Err(format!("field `{}` is given twice", field.name));
        }
        fields.push(field);
    }
    Ok(fields)
}

fn parse_field(spec: &str) -> Result<Field, String> {
    let (name, kind) = spec
        .split_once(':')
        .ok_or_else(|| format!("`{spec}` is not `name:type` (e.g. `price:u64`)"))?;
    validate_name(name).map_err(|e| e.to_string())?;
    super::validate_operation_name(name).map_err(|e| e.to_string())?;
    if TAKEN.contains(&name) {
        return Err(format!("every record already has a field `{name}`"));
    }
    let (kind, optional) = match kind.strip_suffix(":optional") {
        Some(kind) => (kind, true),
        None => (kind, false),
    };
    let known = KINDS.iter().find(|(word, _)| *word == kind);
    let kind = known.map(|(_, kind)| *kind).ok_or_else(|| {
        format!(
            "`{kind}` is not a field type: use {}, followed by `:optional` when it may be absent. Add any \
             other type to the generated code by hand",
            KINDS.map(|(word, _)| word).join(", ")
        )
    })?;
    Ok(Field {
        name: name.to_owned(),
        kind,
        optional,
    })
}

impl Field {
    /// The name, as the domain and the table write it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn kind(&self) -> Kind {
        self.kind
    }

    pub(super) fn is_optional(&self) -> bool {
        self.optional
    }

    fn base(&self) -> &'static str {
        match self.kind {
            Kind::String => "String",
            Kind::Bool => "bool",
            Kind::I32 => "i32",
            Kind::I64 => "i64",
            Kind::U32 => "u32",
            Kind::U64 => "u64",
        }
    }

    fn rust_type(&self) -> String {
        if self.optional {
            format!("Option<{}>", self.base())
        } else {
            self.base().to_owned()
        }
    }

    /// The type in `schema/<project>.schema`. An unsigned number takes the next wider
    /// one, because no database column is unsigned everywhere.
    pub(super) fn schema_type(&self) -> String {
        let base = match self.kind {
            Kind::String => "String",
            Kind::Bool => "Boolean",
            Kind::I32 => "Int",
            Kind::I64 | Kind::U32 | Kind::U64 => "BigInt",
        };
        format!("{base}{}", if self.optional { "?" } else { "" })
    }

    /// A required text must say something: the one rule that follows from a type.
    fn must_not_be_empty(&self) -> bool {
        self.kind == Kind::String && !self.optional
    }

    /// A Rust expression for tests; `text` is used where the field holds text.
    fn sample(&self, text: &str) -> String {
        let value = match self.kind {
            Kind::String => format!("\"{text}\".into()"),
            Kind::Bool => "true".to_owned(),
            _ => "1".to_owned(),
        };
        if self.optional {
            format!("Some({value})")
        } else {
            value
        }
    }

    /// Reads the field from a CSV row: `Option<T>`, where `None` is absent or unreadable.
    fn csv_reader(&self) -> String {
        let name = &self.name;
        match self.kind {
            Kind::String if self.optional => {
                format!("row.get(\"{name}\").filter(|v| !v.is_empty()).cloned()")
            }
            Kind::String => format!("row.get(\"{name}\").cloned()"),
            _ => format!(
                "row.get(\"{name}\").and_then(|v| v.parse::<{}>().ok())",
                self.base()
            ),
        }
    }

    /// The variable a required field is read into, which no other name in the loader has.
    fn csv_variable(&self) -> String {
        format!("{}_value", self.name)
    }

    fn csv_value(&self, text: &str) -> String {
        match self.kind {
            Kind::String => text.to_owned(),
            Kind::Bool => "true".to_owned(),
            _ => "1".to_owned(),
        }
    }
}

/// Joins what `each` makes of every field.
pub(super) fn each(fields: &[Field], separator: &str, make: impl Fn(&Field) -> String) -> String {
    fields.iter().map(make).collect::<Vec<_>>().join(separator)
}

/// Struct fields as the templates write them, documented.
fn declarations(fields: &[Field]) -> String {
    each(fields, "", |f| {
        format!(
            "    /// The record's `{}`{}.\n    pub {}: {},\n",
            f.name,
            if f.must_not_be_empty() {
                "; must be non-empty after trimming"
            } else {
                ""
            },
            f.name,
            f.rust_type()
        )
    })
}

/// `files`, as generated for a module of either shape, with `fields` in place of `title`.
/// No field at all leaves them as they are.
///
/// # Errors
///
/// [`ScaffoldError::MissingAnchor`] when a template no longer has a place this edits.
pub fn with_fields(
    mut files: Vec<GeneratedFile>,
    fields: &[Field],
) -> Result<Vec<GeneratedFile>, ScaffoldError> {
    if fields.is_empty() {
        return Ok(files);
    }
    for file in &mut files {
        let is = |layer: &str| {
            file.path.ends_with(&format!("/{layer}/src/lib.rs"))
                || file.path.ends_with(&format!("/src/{layer}.rs"))
        };
        let edits = if is("facade") {
            facade(fields)
        } else if is("domain") {
            domain(fields)
        } else if is("application") {
            application(fields)
        } else if is("infrastructure") {
            infrastructure(fields)
        } else if is("interface") {
            interface(fields, file.contents.contains("search_fields"))
        } else if file.path.ends_with("/seed/record.csv") {
            csv(fields, &[("welcome", "Welcome record")])
        } else if file.path.ends_with("/demo/record.csv") {
            csv(
                fields,
                &[
                    ("demo_first", "First demo record"),
                    ("demo_second", "Second demo record"),
                ],
            )
        } else {
            continue;
        };
        for (from, to) in edits {
            if !file.contents.contains(&from) {
                return Err(ScaffoldError::MissingAnchor {
                    anchor: from,
                    what: file.path.clone(),
                });
            }
            file.contents = file.contents.replace(&from, &to);
        }
    }
    Ok(files)
}

/// The project schema with `fields` in the block [`super::append_namespace_block`] has
/// just added for `module`.
///
/// # Errors
///
/// [`ScaffoldError::MissingAnchor`] when the block is not there.
pub fn schema_with_fields(
    schema: &str,
    module: &str,
    fields: &[Field],
) -> Result<String, ScaffoldError> {
    const TITLE: &str = "    title   String\n";
    if fields.is_empty() {
        return Ok(schema.to_owned());
    }
    let missing = || ScaffoldError::MissingAnchor {
        anchor: format!("namespace {module}"),
        what: "the project schema".to_owned(),
    };
    let start = schema
        .find(&format!("namespace {module} {{"))
        .ok_or_else(missing)?;
    let at = start + schema[start..].find(TITLE).ok_or_else(missing)?;
    let lines = each(fields, "", |f| {
        format!("    {:<7} {}\n", f.name, f.schema_type())
    });
    Ok(format!(
        "{}{lines}{}",
        &schema[..at],
        &schema[at + TITLE.len()..]
    ))
}

type Edits = Vec<(String, String)>;

fn edits<const N: usize>(pairs: [(&str, String); N]) -> Edits {
    pairs.map(|(from, to)| (from.to_owned(), to)).into()
}

fn facade(fields: &[Field]) -> Edits {
    let checks = each(fields, "", |f| {
        if f.must_not_be_empty() {
            format!(
                "        if self.{0}.trim().is_empty() {{\n            return \
                 Err(ValidationError::new(\"{0} must not be empty\"));\n        }}\n",
                f.name
            )
        } else if f.kind == Kind::U64 {
            let value = if f.optional {
                format!("self.{}.unwrap_or_default()", f.name)
            } else {
                format!("self.{}", f.name)
            };
            // Said to the caller here, because no signed database column holds more.
            format!(
                "        if i64::try_from({value}).is_err() {{\n            return \
                 Err(ValidationError::new(\"{} is too large\"));\n        }}\n",
                f.name
            )
        } else {
            String::new()
        }
    });
    edits([
        (
            "Rename `Record`/`title` to the real shape.",
            "Rename `Record` to what the module keeps.".to_owned(),
        ),
        (
            "    /// The record's title; must be non-empty after trimming.\n    pub title: String,\n",
            declarations(fields),
        ),
        (
            "        if self.title.trim().is_empty() {\n            return Err(ValidationError::new(\"title must not be empty\"));\n        }\n",
            checks,
        ),
        (
            "    /// The record's title.\n    pub title: String,\n",
            declarations(fields),
        ),
        (
            "(e.g. an empty title)",
            "(e.g. an empty required text)".to_owned(),
        ),
    ])
}

fn domain(fields: &[Field]) -> Edits {
    let ruled: Vec<&Field> = fields.iter().filter(|f| f.must_not_be_empty()).collect();
    let checks: String = ruled
        .iter()
        .map(|f| {
            format!(
                "        if {0}.trim().is_empty() {{\n            return \
                 Err(DomainError::Empty(\"{0}\"));\n        }}\n",
                f.name
            )
        })
        .collect();
    // Clippy's limit is seven arguments, and `id` is one of them.
    let allow = if fields.len() > 6 {
        "    #[allow(clippy::too_many_arguments)] // one per field\n"
    } else {
        ""
    };
    let arguments = each(fields, ", ", |f| f.sample("hello"));
    let refused: String = ruled
        .iter()
        .map(|empty| {
            let arguments = each(fields, ", ", |f| {
                f.sample(if f.name == empty.name { "   " } else { "hello" })
            });
            format!(
                "        assert_eq!(Record::new(1, {arguments}), Err(DomainError::Empty(\"{}\")));\n",
                empty.name
            )
        })
        .collect();
    edits([
        (
            "The rule — a record's title\n//! must not be empty — lives here",
            "The rules — a required text\n//! must not be empty — live here".to_owned(),
        ),
        (
            "    /// The record's title.\n    pub title: String,\n",
            declarations(fields),
        ),
        (
            "    /// Creates a record, rejecting an empty or whitespace-only title.\n    pub fn new(id: u128, title: impl Into<String>) -> Result<Self, DomainError> {\n        let title = title.into();\n        if title.trim().is_empty() {\n            return Err(DomainError::EmptyTitle);\n        }\n        Ok(Self { id, title })\n",
            format!(
                "    /// Creates a record, rejecting a required text that is empty or only\n    \
                 /// whitespace. Add the module's own rules here.\n{allow}    \
                 pub fn new(id: u128, {}) -> Result<Self, DomainError> {{\n{checks}        \
                 Ok(Self {{ id, {} }})\n",
                each(fields, ", ", |f| format!("{}: {}", f.name, f.rust_type())),
                each(fields, ", ", |f| f.name.clone())
            ),
        ),
        (
            "    /// The record's title was empty or whitespace only.\n    EmptyTitle,\n",
            "    /// The named field was empty or whitespace only.\n    Empty(&'static str),\n"
                .to_owned(),
        ),
        (
            "DomainError::EmptyTitle => write!(f, \"record title must not be empty\")",
            "DomainError::Empty(field) => write!(f, \"record {field} must not be empty\")"
                .to_owned(),
        ),
        (
            "    fn rejects_empty_title() {\n        assert_eq!(Record::new(1, \"   \"), Err(DomainError::EmptyTitle));\n        assert!(Record::new(1, \"hello\").is_ok());\n",
            format!(
                "    fn new_enforces_the_rules() {{\n{refused}        \
                 assert!(Record::new(1, {arguments}).is_ok());\n"
            ),
        ),
    ])
}

fn application(fields: &[Field]) -> Edits {
    const EMPTY_TITLE_TEST: &str = "    #[tokio::test]\n    async fn empty_title_is_rejected_before_any_transaction() {\n        let service = service();\n        let result = service.create(CreateRecord { title: \"   \".into() }).await;\n        assert!(result.is_err());\n        // Nothing committed or emitted when the domain rule rejected the command.\n        assert!(service.uow.outcomes().is_empty());\n        assert!(service.events.topics().is_empty());\n    }\n\n";
    let command = |text: &str, empty: Option<&str>| {
        format!(
            "CreateRecord {{ {} }}",
            each(fields, ", ", |f| {
                let text = if Some(f.name.as_str()) == empty {
                    "   "
                } else {
                    text
                };
                format!("{}: {}", f.name, f.sample(text))
            })
        )
    };
    let empty_test = fields
        .iter()
        .find(|f| f.must_not_be_empty())
        .map(|f| {
            EMPTY_TITLE_TEST
                .replace("empty_title", "an_empty_text")
                .replace(
                    "CreateRecord { title: \"   \".into() }",
                    &command("hello", Some(&f.name)),
                )
        })
        .unwrap_or_default();
    let mapped = each(fields, " ", |f| format!("{0}: record.{0},", f.name));
    edits([
        (
            "    title: &'a str,\n",
            each(fields, "", |f| {
                format!("    {}: &'a {},\n", f.name, f.rust_type())
            }),
        ),
        (
            "Record::new(id, cmd.title)",
            format!(
                "Record::new(id, {})",
                each(fields, ", ", |f| format!("cmd.{}", f.name))
            ),
        ),
        (
            "            title: &record.title,\n",
            each(fields, "", |f| {
                format!("            {0}: &record.{0},\n", f.name)
            }),
        ),
        (
            "            title: record.title,\n",
            format!("            {mapped}\n"),
        ),
        ("title: record.title }", format!("{mapped} }}")),
        (EMPTY_TITLE_TEST, empty_test),
        (
            "        assert_eq!(dto.title, \"hello\");\n",
            each(fields, "", |f| match (f.kind, f.optional) {
                (Kind::Bool, false) => format!("        assert!(dto.{});\n", f.name),
                (Kind::String, false) => {
                    format!("        assert_eq!(dto.{}, \"hello\");\n", f.name)
                }
                _ => format!(
                    "        assert_eq!(dto.{}, {});\n",
                    f.name,
                    f.sample("hello")
                ),
            }),
        ),
        (
            "CreateRecord { title: \"hello\".into() }",
            command("hello", None),
        ),
        ("CreateRecord { title: \"a\".into() }", command("a", None)),
        ("CreateRecord { title: \"b\".into() }", command("b", None)),
    ])
}

/// `let (Some(..), ..) = (..) else`, for the columns a row cannot do without. `key` is
/// the row's own `id`, which only the seed data uses.
fn required_columns(fields: &[Field], key: bool) -> String {
    let required: Vec<&Field> = fields.iter().filter(|f| !f.optional).collect();
    let mut variables: Vec<String> = required.iter().map(|f| f.csv_variable()).collect();
    let mut values: Vec<String> = required.iter().map(|f| f.csv_reader()).collect();
    if key {
        variables.insert(0, "key".to_owned());
        values.insert(0, "row.get(\"id\")".to_owned());
    }
    if variables.is_empty() {
        return String::new();
    }
    let variables: Vec<String> = variables.iter().map(|v| format!("Some({v})")).collect();
    let tuple = |parts: &[String]| match parts {
        [one] => one.clone(),
        many => format!("({})", many.join(", ")),
    };
    format!(
        "        let {} = {} else {{\n            eprintln!(\"seiva: skipping a row with a \
         missing or wrong value: {{row:?}}\");\n            continue;\n        }};\n",
        tuple(&variables),
        tuple(&values)
    )
}

fn csv_argument(field: &Field) -> String {
    if field.optional {
        field.csv_reader()
    } else {
        field.csv_variable()
    }
}

fn infrastructure(fields: &[Field]) -> Edits {
    edits([
        (
            "        let (Some(key), Some(title)) = (row.get(\"id\"), row.get(\"title\")) else {\n            continue;\n        };\n",
            required_columns(fields, true),
        ),
        (
            "Record::new(id, title.clone())",
            format!("Record::new(id, {})", each(fields, ", ", csv_argument)),
        ),
    ])
}

fn interface(fields: &[Field], admin: bool) -> Edits {
    let mut out = edits([
        (
            "        let Some(title) = row.get(\"title\") else {\n            continue;\n        };\n",
            required_columns(fields, false),
        ),
        (
            "CreateRecord { title: title.clone() }",
            format!(
                "CreateRecord {{ {} }}",
                each(fields, ", ", |f| format!("{}: {}", f.name, csv_argument(f)))
            ),
        ),
    ]);
    if admin {
        let quoted = |fields: Vec<&Field>| {
            fields
                .iter()
                .map(|f| format!("\"{}\"", f.name))
                .collect::<Vec<_>>()
                .join(", ")
        };
        out.extend(edits([
            (
                "list_fields: &[\"id\", \"title\"]",
                format!(
                    "list_fields: &[\"id\", {}]",
                    quoted(fields.iter().collect())
                ),
            ),
            (
                "search_fields: &[\"title\"]",
                format!(
                    "search_fields: &[{}]",
                    quoted(fields.iter().filter(|f| f.kind == Kind::String).collect())
                ),
            ),
        ]));
    }
    out
}

fn csv(fields: &[Field], rows: &[(&str, &str)]) -> Edits {
    let mut out = edits([(
        "id,title\n",
        format!("id,{}\n", each(fields, ",", |f| f.name.clone())),
    )]);
    for (key, text) in rows {
        out.push((
            format!("{key},{text}\n"),
            format!("{key},{}\n", each(fields, ",", |f| f.csv_value(text))),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{append_namespace_block, lite_module_files, module_files};
    use super::*;

    fn parse(specs: &[&str]) -> Result<Vec<Field>, String> {
        parse_fields(&specs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn a_wrong_field_is_refused_by_name() {
        for (specs, says) in [
            (&["price"][..], "name:type"),
            (&["price:money"], "`money` is not a field type"),
            (&["Price:u64"], "snake_case"),
            (&["type:string"], "Rust keyword"),
            (&["price:u64?"], ":optional"),
            (&["id:u64"], "already has a field `id`"),
            (&["a:bool", "a:u64"], "given twice"),
        ] {
            let error = parse(specs).unwrap_err();
            assert!(error.contains(says), "{specs:?}: {error}");
        }
    }

    #[test]
    fn the_fields_replace_the_sample_in_every_layer_of_both_shapes() {
        let fields = parse(&["name:string", "price:u64", "note:string:optional"]).unwrap();
        for files in [
            module_files("orders", true),
            lite_module_files("orders", true),
        ] {
            let before = files.unwrap();
            assert_eq!(with_fields(before.clone(), &[]).unwrap(), before);
            for file in with_fields(before, &fields).unwrap() {
                let left = file.contents.replace("title: \"orders API\"", "");
                assert!(!left.contains("title"), "{}: {left}", file.path);
            }
        }
        let schema = append_namespace_block("namespace notes {\n    title   String\n}\n", "orders");
        let schema = schema_with_fields(&schema.unwrap(), "orders", &fields).unwrap();
        assert!(schema.contains("namespace notes {\n    title   String\n"));
        assert!(schema.contains("    name    String\n    price   BigInt\n    note    String?\n"));
    }
}
