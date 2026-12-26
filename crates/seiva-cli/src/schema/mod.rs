//! The project's schema, `schema/<project>.schema`, as models (ADR 0063).
//!
//! ```text
//! namespace orders {
//!   enum Status { open paid }
//!
//!   model Order {
//!     id        Int      @id @default(autoincrement())
//!     tenant    String   @db.VarChar(63)
//!     status    Status   @default(open)
//!     total     Decimal
//!     version   Int      @version
//!     createdAt DateTime @default(now())
//!     lines     Line[]
//!
//!     @@tenantScoped
//!     @@index([tenant, createdAt])
//!   }
//!
//!   model Line {
//!     id    Int   @id @default(autoincrement())
//!     order Order @relation(onDelete: Cascade)
//!     sku   String
//!     @@unique([order, sku])
//!   }
//! }
//! ```
//!
//! [`parse`] reads and checks it, [`migration::diff`] turns two states of it into SQL, and
//! [`rust::models`] writes the structs of `seiva::orm`, and [`rows`] is the Rust side of a
//! module on plain sqlx. All of it is pure: no file, no
//! database, and no build of the project.
//!
//! What the parser does not understand is an error with its line. An attribute skipped in
//! silence is a constraint the author believes the database has.

pub mod migration;
mod parser;
pub mod rows;
pub mod rust;

pub use parser::parse;

/// What is wrong with a schema, and on which line.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("line {line}: {message}")]
pub struct SchemaError {
    /// Counted from 1.
    pub line: usize,
    /// What to change.
    pub message: String,
}

/// The models of a project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Schema {
    /// In the order they are written.
    pub models: Vec<Model>,
    /// In the order they are written.
    pub enums: Vec<Enum>,
}

impl Schema {
    /// What it says of one module, with no trace of where it is written: two of them are
    /// equal when they mean the same.
    #[must_use]
    pub fn of_module(&self, module: &str) -> Self {
        let mut out = self.clone();
        out.models.retain(|m| m.namespace == module);
        out.enums.retain(|e| e.namespace == module);
        for model in &mut out.models {
            model.line = 0;
            model.fields.iter_mut().for_each(|f| f.line = 0);
        }
        out.enums.iter_mut().for_each(|e| e.line = 0);
        out
    }

    /// The model called `name`. [`parse`] has checked that every relation finds one.
    #[must_use]
    pub fn model(&self, name: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.name == name)
    }
}

/// An `enum`, which is a type of its own in PostgreSQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enum {
    /// As written: `OrderStatus`.
    pub name: String,
    /// The module it belongs to.
    pub namespace: String,
    /// In order, which is the order PostgreSQL compares them in.
    pub labels: Vec<String>,
    line: usize,
}

impl Enum {
    /// The name of the type in PostgreSQL: `order_status`.
    #[must_use]
    pub fn sql_name(&self) -> String {
        snake(&self.name)
    }
}

/// A `model`: one table, and one struct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    /// The name of the struct.
    pub name: String,
    /// The module that owns the table.
    pub namespace: String,
    /// `@@map`, or the plural of the name.
    pub table: String,
    /// In the order they are written.
    pub fields: Vec<Field>,
    /// `@@id`: the fields of a composite key.
    pub composite_key: Vec<String>,
    /// `@@unique`, one group each.
    pub uniques: Vec<Vec<String>>,
    /// `@@index`, one group each.
    pub indexes: Vec<Vec<String>>,
    /// `@@check`: the conditions, in SQL.
    pub checks: Vec<String>,
    /// `@@tenantScoped`.
    pub tenant_scoped: bool,
    /// `@@softDelete`.
    pub soft_delete: bool,
    line: usize,
}

impl Model {
    /// The field called `name`.
    #[must_use]
    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// Whether `field` is the key, or part of it.
    #[must_use]
    pub fn is_key(&self, field: &Field) -> bool {
        field.id || self.composite_key.contains(&field.name)
    }

    /// The fields of the key.
    pub fn key(&self) -> impl Iterator<Item = &Field> {
        self.fields.iter().filter(|f| self.is_key(f))
    }
}

/// A line of a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// As written: `createdAt`.
    pub name: String,
    /// `@map`, or the name in snake case.
    pub column: String,
    /// What it holds.
    pub kind: Kind,
    /// `?`.
    pub nullable: bool,
    /// `@id`.
    pub id: bool,
    /// `@unique`.
    pub unique: bool,
    /// `@index`.
    pub index: bool,
    /// `@db.VarChar(n)`.
    pub max_length: Option<u32>,
    /// `@version`: counts the saves of the row.
    pub version: bool,
    /// `@ignore`: the database has it, and the Rust side does not.
    pub ignore: bool,
    /// Who fills it when the insert does not.
    pub default: Option<Filled>,
    line: usize,
}

impl Field {
    /// Whether it is a column: all are, but a list of the rows that point here.
    #[must_use]
    pub fn is_column(&self) -> bool {
        !matches!(self.kind, Kind::Many { .. })
    }
}

/// What a field holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A value.
    Scalar(Scalar),
    /// One label of the enum of this name.
    Enum(String),
    /// The key of a row of another model.
    One {
        /// The other model.
        target: String,
        /// What happens to this row when that one goes.
        on_delete: OnDelete,
    },
    /// The rows of another model that point at this one. Not a column.
    Many {
        /// The other model.
        target: String,
    },
}

/// Who gives a column its value when the insert does not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filled {
    /// `autoincrement()`.
    Identity,
    /// `now()`, once.
    CreatedNow,
    /// `@updatedAt`: at every write.
    UpdatedNow,
    /// A value, as SQL.
    Literal(String),
}

/// The scalar types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scalar {
    /// `i32`.
    Int,
    /// `i64`.
    BigInt,
    /// `f64`.
    Float,
    /// Text.
    String,
    /// `bool`.
    Boolean,
    /// A moment, with its time zone.
    DateTime,
    /// An exact number.
    Decimal,
    /// `JSONB`.
    Json,
    /// `UUID`.
    Uuid,
    /// `BYTEA`.
    Bytes,
    /// The address of a host.
    Inet,
    /// The address of a network.
    Cidr,
    /// The address of a network card.
    MacAddr,
}

/// What happens to a row when the one it points at is deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnDelete {
    /// It goes too.
    Cascade,
    /// The delete is refused.
    Restrict,
    /// It points at nothing.
    SetNull,
    /// The delete is refused at the end of the statement.
    NoAction,
}

/// `createdAt` and `HTTPRoute` as PostgreSQL and Rust spell them: `created_at`,
/// `http_route`.
#[must_use]
pub fn snake(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        let starts_a_word = c.is_ascii_uppercase()
            && i > 0
            && chars[i - 1] != '_'
            && (!chars[i - 1].is_ascii_uppercase()
                || chars.get(i + 1).is_some_and(char::is_ascii_lowercase));
        if starts_a_word {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// The table of a model that names none: `category` gives `categories`.
fn plural(word: &str) -> String {
    let ends = |suffixes: &[&str]| suffixes.iter().any(|s| word.ends_with(s));
    match word.strip_suffix('y') {
        Some(stem) if !stem.ends_with(['a', 'e', 'i', 'o', 'u']) => format!("{stem}ies"),
        _ if ends(&["s", "x", "z", "ch", "sh"]) => format!("{word}es"),
        _ => format!("{word}s"),
    }
}
