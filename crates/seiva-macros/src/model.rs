//! `#[derive(Model)]` — the macro that makes a plain struct a model.
//!
//! What it emits, for a struct `Tenant`:
//!
//! * `impl Model for Tenant` — the row decoder, the primary key, the column
//!   values for a write.
//! * `const`/`static` metadata, plus one `inventory::submit!` so the model joins
//!   the registry at link time. That submission is the whole mechanism by which
//!   the dynamic front end discovers models: there is no list to maintain, and a model that
//!   compiles is a model the shell can see.
//! * `pub mod tenant` — the typed field handles, so `tenant::slug.eq("acme")`
//!   compiles and `tenant::slug.icontains(..)` only compiles for text.
//! * `pub struct TenantFields` — the relation accessor, so a foreign key on
//!   another model can expose `…tenant.slug()` without that model's macro
//!   knowing `Tenant`'s fields. This is the piece that lets the two derives run
//!   independently and in any order.
//! * `pub struct NewTenant` — the insert shape, carrying only the columns a
//!   caller supplies.
//!
//! One requirement the macro cannot check: a model with a foreign key must be
//! able to *name* `<Target>Fields`, so the target model has to be in scope where
//! the deriving struct is defined. In practice both live in the same models
//! module, which is also where the dynamic front end expects them.

use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{
    Data, DeriveInput, Error, Fields, GenericArgument, Ident, LitInt, LitStr, PathArguments,
    Result, Type,
};

/// What `#[model(..)]` can say.
struct ModelOpts {
    table: Option<String>,
    ordering: Vec<String>,
    tenant_scoped: bool,
    soft_delete: bool,
    /// Each entry is a composite-unique group of column names.
    unique_together: Vec<Vec<String>>,
    /// Each entry is a composite index — a group of column names to index
    /// together.
    index_together: Vec<Vec<String>>,
    /// Table-level `CHECK` predicates (raw SQL, no `CHECK (...)` wrapper).
    checks: Vec<String>,
}

/// What one `#[m2m(..)]` struct attribute declares: a named accessor onto a
/// many-to-many through an explicit junction model.
struct M2mSpec {
    /// The accessor method to emit — `name = "tags"` gives `post.tags()`.
    name: Ident,
    /// The junction model's registered *name* (not a type), resolved at runtime
    /// through the registry by `ManyToMany::through`.
    through: String,
    /// The junction field pointing back at *this* model — the "left" key.
    via: String,
    /// The junction field pointing at the *other* model — the "right" key.
    to: String,
}

/// What `#[field(..)]` can say, plus what was inferred from the Rust type.
struct FieldSpec {
    ident: Ident,
    /// The declared Rust type, used to decode the column.
    ty: Type,
    /// The type with any `Option<>` peeled off.
    inner_ty: Type,
    column: String,
    field_type: Ident,
    /// Whether `column_type` named the type, instead of the Rust type.
    type_is_stated: bool,
    nullable: bool,
    primary_key: bool,
    unique: bool,
    index: bool,
    max_length: Option<u32>,
    default: Option<String>,
    auto_now_add: bool,
    auto_now: bool,
    /// Marks this column as the model's optimistic-locking version counter
    /// (`#[field(version)]`). Emitted into the `VersionMeta` slice, not onto
    /// `FieldMeta` — the version is read by the write seam, not the compiler.
    version: bool,
    foreign_key: Option<String>,
    on_delete: String,
    related_name: Option<String>,
    /// A native enum type on this field (`#[field(enum_type = "…")]`):
    /// the SQL type name and its variants. When set, the field's `FieldType` is
    /// `Enum(type_name)` and an `EnumMeta` is submitted. The value stays a
    /// `String`.
    enum_type: Option<String>,
    enum_variants: Vec<String>,
}

impl FieldSpec {
    /// Whether the database numbers this column: an integer key that points at nothing. The
    /// key of a row that is also a foreign key is the caller's to give.
    fn is_serial_key(&self) -> bool {
        self.primary_key
            && self.foreign_key.is_none()
            && matches!(self.field_type.to_string().as_str(), "I32" | "I64")
    }

    /// The `FieldType` of the column, as an expression.
    fn field_type_tokens(&self) -> TokenStream2 {
        if let Some(name) = &self.enum_type {
            return quote!(::seiva::orm::value::FieldType::Enum(#name));
        }
        match &self.foreign_key {
            // A foreign key holds the key of its target, and only the target's own derive
            // knows what type that is.
            Some(target) if !self.type_is_stated => {
                let target_fields = format_ident!("{}Fields", target);
                quote!(#target_fields::__KEY)
            }
            _ => {
                let ty = &self.field_type;
                quote!(::seiva::orm::value::FieldType::#ty)
            }
        }
    }

    /// Whether the caller may give this column a value in place of its SQL default. The
    /// version of a row starts where the default says, and a serial key is the database's.
    fn caller_may_supply(&self) -> bool {
        self.default.is_some()
            && !(self.auto_now_add || self.auto_now || self.version || self.is_serial_key())
    }

    /// Whether a caller supplies this column, as opposed to the database.
    ///
    /// A serial primary key and the `auto_now` pair are filled in server-side; asking the caller to invent a value
    /// for them is what `NewRow` exists to avoid.
    fn caller_supplied(&self) -> bool {
        // Written as early returns rather than one expression: each clause is a
        // separate reason, and the reasons are what a reader needs.
        if self.auto_now_add || self.auto_now {
            return false;
        }
        if self.default.is_some() {
            return false;
        }
        // A primary key is server-filled only in the serial/identity case: an
        // INTEGER key with no default. A primary key of any other type — a TEXT
        // key like DBaaS `tenant_databases.addon_name` — is the caller's value
        // and must appear in `New<Model>`, or the insert silently drops it.
        if self.primary_key {
            return !self.is_serial_key();
        }
        true
    }
}

pub(crate) fn expand(ast: &DeriveInput) -> Result<TokenStream2> {
    let name = &ast.ident;
    if !ast.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &ast.generics,
            "a model cannot be generic: its metadata is one `static`, and a generic struct would need one per instantiation",
        ));
    }

    let fields = match &ast.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(n) => &n.named,
            _ => {
                return Err(Error::new_spanned(
                    &s.fields,
                    "a model needs named fields: a column has a name, and a tuple struct has none to give it",
                ))
            }
        },
        _ => {
            return Err(Error::new_spanned(
                name,
                "only a struct can be a model",
            ))
        }
    };

    let opts = parse_model_opts(ast)?;
    let table = opts
        .table
        .clone()
        .unwrap_or_else(|| default_table(&name.to_string()));

    let mut specs = Vec::new();
    for f in fields {
        specs.push(parse_field(f)?);
    }

    // Zero or one `primary_key` is the common case; more than one is a *composite*
    // primary key, emitted as a table-level `PRIMARY KEY (a, b)`. Its
    // columns are caller-supplied (never the serial shortcut), so they must not be
    // bare `i32`/`i64` — those would be read as auto-increment keys and dropped
    // from the insert. A composite key is on natural columns (TEXT, etc.).
    let pk_count = specs.iter().filter(|s| s.primary_key).count();
    if pk_count > 1 {
        for s in specs.iter().filter(|s| s.primary_key) {
            if s.is_serial_key() {
                return Err(Error::new_spanned(
                    name,
                    "a composite primary key must be on non-serial columns (e.g. String); a bare \
                     i32/i64 key is treated as auto-increment and cannot be part of a composite key",
                ));
            }
        }
    }

    let m2m = parse_m2m_specs(ast)?;

    let meta_tokens = build_meta(name, &table, &opts, &specs);
    let impl_tokens = build_model_impl(name, &specs, &m2m)?;
    let fields_struct = build_fields_struct(name, &specs);
    let module = build_module(name, &specs);
    let new_row = build_new_row(name, &specs);

    Ok(quote! {
        #meta_tokens
        #impl_tokens
        #fields_struct
        #module
        #new_row
    })
}

fn parse_model_opts(ast: &DeriveInput) -> Result<ModelOpts> {
    let mut opts = ModelOpts {
        table: None,
        ordering: Vec::new(),
        tenant_scoped: false,
        soft_delete: false,
        unique_together: Vec::new(),
        index_together: Vec::new(),
        checks: Vec::new(),
    };
    for attr in &ast.attrs {
        if !attr.path().is_ident("model") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            let key = meta
                .path
                .get_ident()
                .map(ToString::to_string)
                .unwrap_or_default();
            match key.as_str() {
                "table" => {
                    let s: LitStr = meta.value()?.parse()?;
                    opts.table = Some(s.value());
                }
                "ordering" => {
                    let s: LitStr = meta.value()?.parse()?;
                    // Comma-separated, so one attribute can order by several
                    // columns: `ordering = "-created_at, slug"`.
                    opts.ordering = s
                        .value()
                        .split(',')
                        .map(|p| p.trim().to_string())
                        .filter(|p| !p.is_empty())
                        .collect();
                }
                "tenant_scoped" => opts.tenant_scoped = true,
                "soft_delete" => opts.soft_delete = true,
                "unique_together" => {
                    // One group per attribute, columns comma-separated:
                    // `unique_together = "tenant, name"`. Repeat the attribute
                    // for several groups.
                    let s: LitStr = meta.value()?.parse()?;
                    let group: Vec<String> = s
                        .value()
                        .split(',')
                        .map(|p| p.trim().to_string())
                        .filter(|p| !p.is_empty())
                        .collect();
                    if !group.is_empty() {
                        opts.unique_together.push(group);
                    }
                }
                "index_together" => {
                    // One composite index per attribute, columns comma-separated:
                    // `index_together = "tenant, created_at"`. Repeat for several
                    //.
                    let s: LitStr = meta.value()?.parse()?;
                    let group: Vec<String> = s
                        .value()
                        .split(',')
                        .map(|p| p.trim().to_string())
                        .filter(|p| !p.is_empty())
                        .collect();
                    if !group.is_empty() {
                        opts.index_together.push(group);
                    }
                }
                "check" => {
                    // Raw table-level CHECK predicate, from the model definition
                    // (compile time), never a caller. Repeat for several.
                    let s: LitStr = meta.value()?.parse()?;
                    opts.checks.push(s.value());
                }
                other => {
                    return Err(meta.error(format!(
                        "unknown `model` option `{other}`; known: table, ordering, \
                         tenant_scoped, soft_delete, unique_together, index_together, check"
                    )))
                }
            }
            Ok(())
        })?;
    }
    Ok(opts)
}

/// Parse every `#[m2m(..)]` struct attribute. Each needs all four of `name`,
/// `through`, `via`, `to`; a missing one is an error naming it, since a
/// half-specified association could not resolve.
fn parse_m2m_specs(ast: &DeriveInput) -> Result<Vec<M2mSpec>> {
    let mut specs = Vec::new();
    for attr in &ast.attrs {
        if !attr.path().is_ident("m2m") {
            continue;
        }
        let (mut name, mut through, mut via, mut to) = (None, None, None, None);
        attr.parse_nested_meta(|meta| {
            let key = meta
                .path
                .get_ident()
                .map(ToString::to_string)
                .unwrap_or_default();
            match key.as_str() {
                "name" => {
                    let s: LitStr = meta.value()?.parse()?;
                    // The accessor's method name — an identifier, not a string.
                    name = Some(Ident::new(&s.value(), s.span()));
                }
                "through" => through = Some(meta.value()?.parse::<LitStr>()?.value()),
                "via" => via = Some(meta.value()?.parse::<LitStr>()?.value()),
                "to" => to = Some(meta.value()?.parse::<LitStr>()?.value()),
                other => {
                    return Err(meta.error(format!(
                        "unknown `m2m` option `{other}`; known: name, through, via, to"
                    )))
                }
            }
            Ok(())
        })?;
        let missing = |what: &str| {
            Error::new_spanned(
                attr,
                format!("`#[m2m(..)]` needs `{what}`; all of name, through, via, to are required"),
            )
        };
        specs.push(M2mSpec {
            name: name.ok_or_else(|| missing("name"))?,
            through: through.ok_or_else(|| missing("through"))?,
            via: via.ok_or_else(|| missing("via"))?,
            to: to.ok_or_else(|| missing("to"))?,
        });
    }
    Ok(specs)
}

fn parse_field(f: &syn::Field) -> Result<FieldSpec> {
    let ident = f
        .ident
        .clone()
        .ok_or_else(|| Error::new_spanned(f, "a model field needs a name"))?;

    let (inner_ty, nullable) = peel_option(&f.ty);
    let mut spec = FieldSpec {
        ident: ident.clone(),
        ty: f.ty.clone(),
        inner_ty: inner_ty.clone(),
        column: ident.to_string(),
        // Filled in below: either inferred from the Rust type, or stated.
        field_type: format_ident!("Text"),
        type_is_stated: false,
        nullable,
        primary_key: false,
        unique: false,
        index: false,
        max_length: None,
        default: None,
        auto_now_add: false,
        auto_now: false,
        version: false,
        foreign_key: None,
        on_delete: "restrict".to_string(),
        related_name: None,
        enum_type: None,
        enum_variants: Vec::new(),
    };

    let mut stated_type: Option<Ident> = None;
    for attr in &f.attrs {
        if !attr.path().is_ident("field") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            let key = meta
                .path
                .get_ident()
                .map(ToString::to_string)
                .unwrap_or_default();
            match key.as_str() {
                "primary_key" => spec.primary_key = true,
                "unique" => spec.unique = true,
                "index" => spec.index = true,
                "auto_now_add" => spec.auto_now_add = true,
                "auto_now" => spec.auto_now = true,
                "version" => spec.version = true,
                "column" => {
                    let s: LitStr = meta.value()?.parse()?;
                    spec.column = s.value();
                }
                "default" => {
                    let s: LitStr = meta.value()?.parse()?;
                    spec.default = Some(s.value());
                }
                "max_length" => {
                    let n: LitInt = meta.value()?.parse()?;
                    spec.max_length = Some(n.base10_parse()?);
                }
                "foreign_key" => {
                    let s: LitStr = meta.value()?.parse()?;
                    spec.foreign_key = Some(s.value());
                }
                "on_delete" => {
                    let s: LitStr = meta.value()?.parse()?;
                    let v = s.value();
                    if !matches!(
                        v.as_str(),
                        "cascade" | "restrict" | "set_null" | "do_nothing"
                    ) {
                        return Err(syn::Error::new(
                            s.span(),
                            "on_delete must be one of: cascade, restrict, set_null, do_nothing",
                        ));
                    }
                    spec.on_delete = v;
                }
                "related_name" => {
                    let s: LitStr = meta.value()?.parse()?;
                    spec.related_name = Some(s.value());
                }
                "column_type" => {
                    let s: LitStr = meta.value()?.parse()?;
                    stated_type = Some(column_type_ident(&s)?);
                }
                "enum_type" => {
                    // The SQL enum type name. Validated as a plain SQL
                    // identifier so it can be quoted into DDL without escaping.
                    let s: LitStr = meta.value()?.parse()?;
                    let name = s.value();
                    if name.is_empty()
                        || !name
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                        || name.chars().next().is_some_and(|c| c.is_ascii_digit())
                    {
                        return Err(syn::Error::new(
                            s.span(),
                            "enum_type must be a lower_snake_case SQL identifier, e.g. \
                             \"order_status\"",
                        ));
                    }
                    spec.enum_type = Some(name);
                }
                "enum_variants" => {
                    // Comma-separated labels, in declaration order.
                    let s: LitStr = meta.value()?.parse()?;
                    spec.enum_variants = s
                        .value()
                        .split(',')
                        .map(|p| p.trim().to_string())
                        .filter(|p| !p.is_empty())
                        .collect();
                }
                other => {
                    return Err(meta.error(format!(
                        "unknown `field` option `{other}`; known: primary_key, unique, index, \
                         column, default, max_length, auto_now_add, auto_now, version, \
                         foreign_key, on_delete, related_name, column_type, enum_type, \
                         enum_variants"
                    )))
                }
            }
            Ok(())
        })?;
    }

    // An enum field needs both halves: the type name and its variants. A type
    // with no variants would compile to `CREATE TYPE … AS ENUM ()`, which is
    // never what was meant.
    if spec.enum_type.is_some() && spec.enum_variants.is_empty() {
        return Err(Error::new_spanned(
            f,
            "a field with `enum_type` needs `enum_variants = \"a, b, …\"`",
        ));
    }
    if spec.enum_type.is_none() && !spec.enum_variants.is_empty() {
        return Err(Error::new_spanned(
            f,
            "`enum_variants` needs `enum_type = \"…\"` to name the SQL type",
        ));
    }

    // A `ForeignKey<T>` in the type position says the same thing as
    // `foreign_key = "T"`; accepting both and reconciling them here means the
    // two cannot contradict each other further down.
    if let Some(target) = foreign_key_target(&inner_ty) {
        if spec.foreign_key.is_none() {
            spec.foreign_key = Some(target);
        }
    }

    spec.type_is_stated = stated_type.is_some();
    spec.field_type = match stated_type {
        Some(t) => t,
        None if spec.foreign_key.is_some() => {
            // Only a placeholder: `field_type_tokens` asks the target.
            format_ident!("I64")
        }
        None => infer_field_type(&inner_ty)?,
    };

    Ok(spec)
}

/// `Option<T>` → `(T, true)`; anything else → `(it, false)`.
fn peel_option(ty: &Type) -> (Type, bool) {
    if let Type::Path(p) = ty {
        if let Some(seg) = p.path.segments.last() {
            if seg.ident == "Option" {
                if let PathArguments::AngleBracketed(args) = &seg.arguments {
                    if let Some(GenericArgument::Type(inner)) = args.args.first() {
                        return (inner.clone(), true);
                    }
                }
            }
        }
    }
    (ty.clone(), false)
}

/// The `T` of a `ForeignKey<T>`, as a string.
fn foreign_key_target(ty: &Type) -> Option<String> {
    let Type::Path(p) = ty else { return None };
    let seg = p.path.segments.last()?;
    if seg.ident != "ForeignKey" {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &seg.arguments else {
        return None;
    };
    match args.args.first()? {
        GenericArgument::Type(Type::Path(t)) => Some(t.path.segments.last()?.ident.to_string()),
        _ => None,
    }
}

fn column_type_ident(s: &LitStr) -> Result<Ident> {
    let v = s.value();
    let name = match v.as_str() {
        "int" | "integer" | "i32" => "I32",
        "bigint" | "i64" => "I64",
        "double precision" | "double" | "float8" | "f64" => "F64",
        "text" | "string" => "Text",
        "bool" | "boolean" => "Bool",
        "decimal" | "numeric" => "Decimal",
        "timestamp" | "timestamptz" => "Timestamp",
        "uuid" => "Uuid",
        "json" | "jsonb" => "Json",
        "inet" => "Inet",
        "cidr" => "Cidr",
        "macaddr" => "MacAddr",
        "text[]" => "TextArray",
        "bigint[]" => "IntArray",
        other => {
            return Err(Error::new(
                s.span(),
                format!(
                    "unknown column_type `{other}`; known: int, bigint, double precision, text, \
                     bool, decimal, timestamp, uuid, json, inet, cidr, macaddr, text[], bigint[]"
                ),
            ))
        }
    };
    Ok(format_ident!("{}", name))
}

/// Map a Rust type to a column type.
///
/// Syntactic, by necessity: the metadata is a `const`, and a trait method could
/// not be called to build one. The upside is that an unsupported type fails here
/// with a message naming the field, rather than deep inside a `ToSql` bound.
fn infer_field_type(ty: &Type) -> Result<Ident> {
    let Type::Path(p) = ty else {
        return Err(Error::new_spanned(
            ty,
            "a model field must be a plain named type",
        ));
    };
    let seg = p
        .path
        .segments
        .last()
        .ok_or_else(|| Error::new_spanned(ty, "a model field must be a plain named type"))?;
    let name = seg.ident.to_string();
    // `Vec<T>` → an array column, or `BYTEA` for `Vec<u8>`. The inner
    // type decides; a `Vec` of anything else needs an explicit `column_type`.
    if name == "Vec" {
        let inner = if let PathArguments::AngleBracketed(a) = &seg.arguments {
            a.args.iter().find_map(|g| match g {
                GenericArgument::Type(Type::Path(ip)) => {
                    ip.path.segments.last().map(|s| s.ident.to_string())
                }
                _ => None,
            })
        } else {
            None
        };
        let mapped = match inner.as_deref() {
            Some("String") => "TextArray",
            Some("i64") => "IntArray",
            Some("u8") => "Bytes",
            _ => {
                return Err(Error::new_spanned(
                    ty,
                    "a `Vec` column must be `Vec<String>` (TEXT[]), `Vec<i64>` (BIGINT[]) \
                     or `Vec<u8>` (BYTEA); state anything else with `#[field(column_type = \"...\")]`",
                ))
            }
        };
        return Ok(format_ident!("{}", mapped));
    }
    let mapped = match name.as_str() {
        "i32" => "I32",
        "i64" => "I64",
        // `DOUBLE PRECISION`. For money use `Decimal`: a float loses cents.
        "f64" => "F64",
        "String" => "Text",
        "bool" => "Bool",
        "Decimal" => "Decimal",
        "DateTime" => "Timestamp",
        "Uuid" => "Uuid",
        // `serde_json::Value`, however it was imported.
        "Value" | "JsonValue" => "Json",
        // `std::net::IpAddr` → INET.
        "IpAddr" => "Inet",
        // `IpNet` → CIDR, `MacAddress` → MACADDR.
        "IpNet" => "Cidr",
        "MacAddress" => "MacAddr",
        other => {
            return Err(Error::new_spanned(
                ty,
                format!(
                    "`{other}` is not a column type the ORM knows. Supported: i32, i64, f64, \
                     String, bool, rust_decimal::Decimal, chrono::DateTime<Utc>, uuid::Uuid, \
                     serde_json::Value, Option<T> of any of those, and ForeignKey<T>. \
                     State it explicitly with `#[field(column_type = \"...\")]` if the type is \
                     an alias."
                ),
            ))
        }
    };
    Ok(format_ident!("{}", mapped))
}

/// `Tenant` → `tenants`, `Application` → `applications`.
///
/// A deliberately minimal pluralisation: a `y` becomes `ies`, an `s`/`x`/`z`/
/// `ch`/`sh` ending takes `es`, everything else takes `s`. Anything irregular
/// is spelled out with `#[model(table = "...")]` rather than guessed at.
fn default_table(name: &str) -> String {
    let snake = to_snake_case(name);
    if let Some(stem) = snake.strip_suffix('y') {
        if !stem.ends_with(['a', 'e', 'i', 'o', 'u']) {
            return format!("{stem}ies");
        }
    }
    if snake.ends_with('s')
        || snake.ends_with('x')
        || snake.ends_with('z')
        || snake.ends_with("ch")
        || snake.ends_with("sh")
    {
        return format!("{snake}es");
    }
    format!("{snake}s")
}

fn to_snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (i, c) in name.char_indices() {
        if c.is_uppercase() {
            if i != 0 {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn build_meta(name: &Ident, table: &str, opts: &ModelOpts, specs: &[FieldSpec]) -> TokenStream2 {
    let model_name = name.to_string();
    let fields_const = format_ident!("__{}_FIELDS", name.to_string().to_uppercase());
    let meta_const = format_ident!("__{}_META", name.to_string().to_uppercase());
    let meta_static = format_ident!("__{}_META_STATIC", name.to_string().to_uppercase());

    let field_entries = specs.iter().map(|s| {
        let fname = s.ident.to_string();
        let column = &s.column;
        let ty_tok = s.field_type_tokens();
        let nullable = s.nullable;
        let pk = s.primary_key;
        let unique = s.unique;
        let index = s.index;
        let max_length = match s.max_length {
            Some(n) => quote!(::core::option::Option::Some(#n)),
            None => quote!(::core::option::Option::None),
        };
        let default = match &s.default {
            Some(d) => quote!(::core::option::Option::Some(#d)),
            None => quote!(::core::option::Option::None),
        };
        let auto_now_add = s.auto_now_add;
        let auto_now = s.auto_now;
        let relation = match &s.foreign_key {
            Some(target) => {
                let on_delete = match s.on_delete.as_str() {
                    "cascade" => quote!(Cascade),
                    "set_null" => quote!(SetNull),
                    "do_nothing" => quote!(DoNothing),
                    _ => quote!(Restrict),
                };
                let related = match &s.related_name {
                    Some(r) => quote!(::core::option::Option::Some(#r)),
                    None => quote!(::core::option::Option::None),
                };
                quote!(::core::option::Option::Some(::seiva::orm::meta::Relation {
                    model: #target,
                    on_delete: ::seiva::orm::meta::OnDelete::#on_delete,
                    related_name: #related,
                }))
            }
            None => quote!(::core::option::Option::None),
        };

        quote! {
            ::seiva::orm::meta::FieldMeta {
                name: #fname,
                column: #column,
                ty: #ty_tok,
                nullable: #nullable,
                primary_key: #pk,
                unique: #unique,
                index: #index,
                max_length: #max_length,
                default: #default,
                auto_now_add: #auto_now_add,
                auto_now: #auto_now,
                relation: #relation,
            }
        }
    });

    let ordering = opts.ordering.iter().map(|o| quote!(#o));
    let tenant_scoped = opts.tenant_scoped;
    // Each group becomes a `&[&str]`; the whole thing a `&[&[&str]]`.
    let unique_together = opts.unique_together.iter().map(|group| {
        let cols = group.iter().map(|c| quote!(#c));
        quote!(&[#(#cols),*] as &[&'static str])
    });
    let checks = opts.checks.iter().map(|c| quote!(#c));

    // One `VersionMeta` submission per `#[field(version)]` column (normally zero
    // or one). Kept out of `FieldMeta` so the compiler never sees it; the write
    // seam reads it through `ModelMeta::version_field`.
    let version_submits = specs.iter().filter(|s| s.version).map(|s| {
        let field_name = s.ident.to_string();
        quote! {
            ::seiva::inventory::submit! {
                ::seiva::orm::meta::VersionMeta { model: #model_name, field: #field_name }
            }
        }
    });

    // `#[model(soft_delete)]` registers the model's `deleted_at` column (by
    // convention) in the `SoftDeleteMeta` slice. The scope seam hides deleted rows
    // by default.
    let soft_delete_submit = if opts.soft_delete {
        quote! {
            ::seiva::inventory::submit! {
                ::seiva::orm::meta::SoftDeleteMeta { model: #model_name, field: "deleted_at" }
            }
        }
    } else {
        quote! {}
    };

    // One `IndexMeta` submission per `index_together` group. Kept out
    // of `ModelMeta` so the compiler never sees it and no literal constructor
    // changes; the migrator reads it through `ModelMeta::composite_indexes`.
    let index_submits = opts.index_together.iter().map(|group| {
        let cols = group.iter().map(|c| quote!(#c));
        quote! {
            ::seiva::inventory::submit! {
                ::seiva::orm::meta::IndexMeta {
                    model: #model_name,
                    columns: &[#(#cols),*],
                }
            }
        }
    });

    // One `EnumMeta` submission per enum field: the SQL type name and
    // its variants, for the migrator's `CREATE TYPE`. The type carried on
    // `FieldType::Enum` is only the name.
    let enum_submits = specs.iter().filter_map(|s| {
        let type_name = s.enum_type.as_ref()?;
        let variants = s.enum_variants.iter().map(|v| quote!(#v));
        Some(quote! {
            ::seiva::inventory::submit! {
                ::seiva::orm::meta::EnumMeta {
                    type_name: #type_name,
                    variants: &[#(#variants),*],
                }
            }
        })
    });

    quote! {
        #[doc(hidden)]
        const #fields_const: &[::seiva::orm::meta::FieldMeta] = &[#(#field_entries),*];

        // A `const` first, because `inventory::submit!` needs a const-evaluable
        // expression and a `static` cannot be read from one. The `static` then
        // borrows it, which is what `Model::meta()` returns.
        #[doc(hidden)]
        const #meta_const: ::seiva::orm::meta::ModelMeta =
            ::seiva::orm::meta::ModelMeta {
                name: #model_name,
                table: #table,
                fields: #fields_const,
                ordering: &[#(#ordering),*],
                tenant_scoped: #tenant_scoped,
                unique_together: &[#(#unique_together),*],
                checks: &[#(#checks),*],
            };

        #[doc(hidden)]
        static #meta_static: ::seiva::orm::meta::ModelMeta = #meta_const;

        // This is the line that makes the model visible to the dynamic front end. The linker
        // gathers every submission; nothing enumerates models by hand.
        ::seiva::inventory::submit! { #meta_const }

        #(#version_submits)*
        #soft_delete_submit
        #(#index_submits)*
        #(#enum_submits)*
    }
}

fn build_model_impl(name: &Ident, specs: &[FieldSpec], m2m: &[M2mSpec]) -> Result<TokenStream2> {
    let meta_static = format_ident!("__{}_META_STATIC", name.to_string().to_uppercase());

    // The decoder reads columns by position, in metadata order, offset by where
    // this model's columns start in the row.
    let decoders = specs.iter().enumerate().map(|(i, s)| {
        let ident = &s.ident;
        let inner = &s.inner_ty;
        let column = &s.column;
        if s.foreign_key.is_some() {
            // The key of the target may be of any column type, so it is read as the metadata
            // says and not as an integer.
            let ty = s.field_type_tokens();
            let key = quote! {
                ::seiva::orm::value::read_column(
                    row,
                    offset + #i,
                    #ty,
                    #column,
                )?
            };
            if s.nullable {
                quote! {
                    #ident: match #key {
                        ::seiva::orm::value::Value::Null => ::core::option::Option::None,
                        key => ::core::option::Option::Some(
                            ::seiva::orm::field::ForeignKey::from_id(key),
                        ),
                    },
                }
            } else {
                quote! { #ident: ::seiva::orm::field::ForeignKey::from_id(#key), }
            }
        } else if s.nullable {
            quote! {
                #ident: row
                    .try_get::<::core::option::Option<#inner>>(offset + #i)
                    .map_err(|_| ::seiva::orm::Error::UnexpectedColumnType {
                        column: #column.to_string(),
                        want: ::core::stringify!(#inner),
                    })?,
            }
        } else {
            quote! {
                #ident: row
                    .try_get::<#inner>(offset + #i)
                    .map_err(|_| ::seiva::orm::Error::UnexpectedColumnType {
                        column: #column.to_string(),
                        want: ::core::stringify!(#inner),
                    })?,
            }
        }
    });

    let pk_expr = match specs.iter().find(|s| s.primary_key) {
        Some(s) => {
            let ident = &s.ident;
            quote!(::seiva::orm::value::ToValue::to_value(&self.#ident))
        }
        // No primary key declared: the instance operations that need one report
        // it by name. Returning NULL here is what makes `save()` insert.
        None => quote!(::seiva::orm::value::Value::Null),
    };

    // What `save()` writes. A column with a SQL default is in it: the default is for a row
    // that gives no value, and this one has it. So is the version column, which the write
    // seam reads for its optimistic guard; it stays out of `NewRow` below, so an insert
    // still lets the database initialise it. A key with a default is not: `save()` takes a
    // null one as a row to insert, and the database makes the key.
    let column_values = specs
        .iter()
        .filter(|s| s.caller_supplied() || s.version || (s.caller_may_supply() && !s.primary_key))
        .map(|s| {
            let ident = &s.ident;
            let fname = s.ident.to_string();
            quote! {
                (
                    #fname.to_string(),
                    ::seiva::orm::value::ToValue::to_value(&self.#ident),
                )
            }
        });

    let attach_arms = specs
        .iter()
        .filter(|s| s.foreign_key.is_some() && !s.nullable)
        .map(|s| {
            let ident = &s.ident;
            let fname = s.ident.to_string();
            let target = foreign_key_type(&s.inner_ty);
            quote! {
                #fname => {
                    let loaded = <#target as ::seiva::orm::model::Model>::from_row(row, offset)?;
                    self.#ident.attach(loaded);
                    ::core::result::Result::Ok(())
                }
            }
        });

    // One accessor per `#[m2m(..)]`: a method named by `name`, returning the
    // association with this instance's key already bound. Fallible because the
    // junction and its fields resolve through the registry at runtime — a
    // misspelt `through`/`via`/`to` surfaces here, not at compile time.
    let m2m_accessors = m2m.iter().map(|s| {
        let method = &s.name;
        let through = &s.through;
        let via = &s.via;
        let to = &s.to;
        let doc = format!(
            "The `{method}` many-to-many association, through the `{through}` junction \
             (`{via}` → this model, `{to}` → the other).\n\n\
             Returns the association with this instance's key already bound, so \
             `self.{method}()?.add(other_pk)` and `.all_keys()` need no repetition of \
             this key. Fallible: the junction resolves through the registry."
        );
        quote! {
            #[doc = #doc]
            pub fn #method(
                &self,
            ) -> ::seiva::orm::Result<::seiva::orm::m2m::BoundManyToMany> {
                ::core::result::Result::Ok(
                    ::seiva::orm::m2m::ManyToMany::through(#through, #via, #to)?
                        .bind(::seiva::orm::model::Model::pk(self)),
                )
            }
        }
    });

    Ok(quote! {
        impl ::seiva::orm::model::Model for #name {
            fn meta() -> &'static ::seiva::orm::meta::ModelMeta {
                &#meta_static
            }

            fn from_row(
                row: &::seiva::orm::row::Row,
                offset: usize,
            ) -> ::seiva::orm::Result<Self> {
                ::core::result::Result::Ok(Self { #(#decoders)* })
            }

            fn pk(&self) -> ::seiva::orm::value::Value {
                #pk_expr
            }

            fn column_values(
                &self,
            ) -> ::std::vec::Vec<(::std::string::String, ::seiva::orm::value::Value)> {
                ::std::vec![#(#column_values),*]
            }

            fn attach_related(
                &mut self,
                field: &str,
                row: &::seiva::orm::row::Row,
                offset: usize,
            ) -> ::seiva::orm::Result<()> {
                match field {
                    #(#attach_arms)*
                    // A name that is not a foreign key of this model is not an
                    // error here: the query layer already rejected it.
                    _ => ::core::result::Result::Ok(()),
                }
            }
        }

        impl #name {
            /// Insert this instance, or update it if it already has a key.
            pub async fn save(&mut self) -> ::seiva::orm::Result<()> {
                ::seiva::orm::model::save_instance(self).await
            }

            /// Delete this instance by primary key.
            pub async fn delete(&self) -> ::seiva::orm::Result<u64> {
                ::seiva::orm::model::delete_instance(self).await
            }

            /// Re-read this instance, discarding local changes.
            pub async fn refresh(&mut self) -> ::seiva::orm::Result<()> {
                ::seiva::orm::model::refresh_instance(self).await
            }

            /// A foreign key pointing at this instance, for use in a `New…`
            /// struct. Saves spelling `ForeignKey::from_id(x.pk())` at every
            /// call site that relates one row to another.
            pub fn as_fk(&self) -> ::seiva::orm::field::ForeignKey<Self> {
                ::seiva::orm::field::ForeignKey::from_id(
                    ::seiva::orm::model::Model::pk(self),
                )
            }

            #(#m2m_accessors)*
        }
    })
}

/// The `T` of a `ForeignKey<T>` as a type, for generated code to name.
fn foreign_key_type(ty: &Type) -> TokenStream2 {
    if let Type::Path(p) = ty {
        if let Some(seg) = p.path.segments.last() {
            if seg.ident == "ForeignKey" {
                if let PathArguments::AngleBracketed(args) = &seg.arguments {
                    if let Some(GenericArgument::Type(inner)) = args.args.first() {
                        return quote!(#inner);
                    }
                }
            }
        }
    }
    quote!(#ty)
}

/// The relation accessor: `TenantFields`, with one method per field.
fn build_fields_struct(name: &Ident, specs: &[FieldSpec]) -> TokenStream2 {
    let struct_name = format_ident!("{}Fields", name);
    // A foreign key is one column, so it can only point at a key of one column.
    let key = specs.iter().find(|s| s.primary_key).map_or_else(
        || quote!(::seiva::orm::value::FieldType::I64),
        FieldSpec::field_type_tokens,
    );
    let doc = format!(
        "Field accessors for [`{name}`], reached through a foreign key.\n\n\
         A foreign key on another model exposes this, so `…{}.slug()` builds the \
         path `{}__slug` without the other model's macro knowing this one's fields.",
        to_snake_case(&name.to_string()),
        to_snake_case(&name.to_string()),
    );

    let accessors = specs.iter().map(|s| {
        let ident = &s.ident;
        let fname = s.ident.to_string();
        if let Some(target) = &s.foreign_key {
            // Traversing further: hand back the target's accessor with this
            // field appended to the prefix.
            let target_fields = format_ident!("{}Fields", target);
            let doc = format!("Continue the path through the `{fname}` relation.");
            quote! {
                #[doc = #doc]
                pub fn #ident(&self) -> #target_fields {
                    #target_fields::nested(::std::format!("{}__{}", self.prefix, #fname))
                }
            }
        } else {
            let inner = &s.inner_ty;
            let doc = format!("The `{fname}` field, as reached through this relation.");
            quote! {
                #[doc = #doc]
                pub fn #ident(&self) -> ::seiva::orm::field::Field<#inner> {
                    ::seiva::orm::field::Field::owned(
                        ::std::format!("{}__{}", self.prefix, #fname),
                    )
                }
            }
        }
    });

    quote! {
        #[doc = #doc]
        #[derive(Debug, Clone)]
        pub struct #struct_name {
            // `Cow`, so `at` can be `const` for a literal path while `nested`
            // still builds one at runtime.
            prefix: ::std::borrow::Cow<'static, str>,
        }

        impl #struct_name {
            /// The type of the primary key: what a foreign key to this model holds.
            #[doc(hidden)]
            pub const __KEY: ::seiva::orm::value::FieldType = #key;

            /// Anchor at a literal path.
            pub const fn __at(prefix: &'static str) -> Self {
                Self {
                    prefix: ::std::borrow::Cow::Borrowed(prefix),
                }
            }

            /// Anchor at a path assembled while traversing.
            pub fn nested(prefix: ::std::string::String) -> Self {
                Self {
                    prefix: ::std::borrow::Cow::Owned(prefix),
                }
            }

            /// Compare the foreign key itself against a referenced key.
            pub fn eq(&self, v: impl ::seiva::orm::value::ToValue) -> ::seiva::orm::expr::Q {
                ::seiva::orm::expr::Q::new(self.prefix.to_string(), v)
            }

            /// Whether the foreign key is unset.
            pub fn isnull(&self, yes: bool) -> ::seiva::orm::expr::Q {
                ::seiva::orm::expr::Q::new(
                    ::std::format!("{}__isnull", self.prefix),
                    yes,
                )
            }

            #(#accessors)*
        }
    }
}

/// The per-model module of typed handles: `tenant::slug`.
fn build_module(name: &Ident, specs: &[FieldSpec]) -> TokenStream2 {
    let module = format_ident!("{}", to_snake_case(&name.to_string()));
    let doc = format!("Typed field handles for [`{name}`].");

    let items = specs.iter().map(|s| {
        let ident = &s.ident;
        let fname = s.ident.to_string();
        if let Some(target) = &s.foreign_key {
            let target_fields = format_ident!("{}Fields", target);
            let doc = format!(
                "The `{fname}` relation. Call a field on it to traverse: \
                 `{fname}.<field>()`."
            );
            quote! {
                #[doc = #doc]
                pub const #ident: super::#target_fields = super::#target_fields::__at(#fname);
            }
        } else {
            let inner = &s.inner_ty;
            let doc = format!("The `{fname}` column.");
            quote! {
                #[doc = #doc]
                pub const #ident: ::seiva::orm::field::Field<#inner> =
                    ::seiva::orm::field::Field::borrowed(#fname);
            }
        }
    });

    quote! {
        #[doc = #doc]
        // Lower case on purpose: `tenant::slug` is the spelling the dynamic front end uses
        // too, and matching it is worth one lint exemption.
        #[allow(non_upper_case_globals)]
        pub mod #module {
            // The handles are typed with the struct's own field types —
            // `DateTime<Utc>`, `Decimal`, a foreign key's target — and none of
            // those names exist inside a nested module. Re-importing the parent
            // scope is what makes the generated types resolve to the same ones
            // the author wrote.
            #[allow(unused_imports)]
            use super::*;

            #(#items)*
        }
    }
}

/// The insert shape: `NewTenant`.
fn build_new_row(name: &Ident, specs: &[FieldSpec]) -> TokenStream2 {
    let new_name = format_ident!("New{}", name);
    let supplied: Vec<&FieldSpec> = specs
        .iter()
        .filter(|s| s.caller_supplied() || s.caller_may_supply())
        .collect();

    let decls = supplied.iter().map(|s| {
        let ident = &s.ident;
        let (ty, doc) = if s.caller_may_supply() {
            let inner = &s.inner_ty;
            (
                quote! { ::std::option::Option<#inner> },
                format!("The `{ident}` column. `None` leaves it to the SQL default."),
            )
        } else {
            let ty = &s.ty;
            (quote! { #ty }, format!("The `{ident}` column."))
        };
        quote! {
            #[doc = #doc]
            pub #ident: #ty,
        }
    });

    let values = supplied.iter().map(|s| {
        let ident = &s.ident;
        let fname = s.ident.to_string();
        let push = quote! {
            __row.push((#fname.to_string(), ::seiva::orm::value::ToValue::to_value(__value)));
        };
        if s.caller_may_supply() {
            quote! { if let ::std::option::Option::Some(__value) = &self.#ident { #push } }
        } else {
            quote! { { let __value = &self.#ident; #push } }
        }
    });

    let doc = format!(
        "The columns a caller supplies when creating a [`{name}`].\n\n\
         Columns the database fills in — a serial primary key, `auto_now_add`/`auto_now` \
         stamps — are absent on purpose: there is no value for the caller to invent. One \
         with a SQL default is optional."
    );

    quote! {
        #[doc = #doc]
        #[derive(Debug, Clone)]
        pub struct #new_name {
            #(#decls)*
        }

        impl ::seiva::orm::model::NewRow<#name> for #new_name {
            fn column_values(
                &self,
            ) -> ::std::vec::Vec<(::std::string::String, ::seiva::orm::value::Value)> {
                let mut __row = ::std::vec::Vec::new();
                #(#values)*
                __row
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proc_macro2::Span;

    #[test]
    fn camel_case_becomes_snake_case() {
        assert_eq!(to_snake_case("Tenant"), "tenant");
        assert_eq!(to_snake_case("Application"), "application");
        assert_eq!(to_snake_case("DeploymentLog"), "deployment_log");
    }

    #[test]
    fn the_default_table_pluralises_the_regular_cases() {
        assert_eq!(default_table("Tenant"), "tenants");
        assert_eq!(default_table("Application"), "applications");
        assert_eq!(default_table("Deployment"), "deployments");
        // Consonant + y.
        assert_eq!(default_table("Policy"), "policies");
        // Vowel + y stays a plain plural.
        assert_eq!(default_table("Day"), "days");
        // Sibilant endings take `es`.
        assert_eq!(default_table("Address"), "addresses");
        assert_eq!(default_table("Box"), "boxes");
        assert_eq!(default_table("Branch"), "branches");
    }

    #[test]
    fn a_multi_word_model_pluralises_only_its_last_word() {
        assert_eq!(default_table("DeploymentPolicy"), "deployment_policies");
    }

    #[test]
    fn column_type_accepts_both_the_sql_and_the_rust_spelling() {
        let parse = |s: &str| {
            column_type_ident(&LitStr::new(s, Span::call_site()))
                .map(|i| i.to_string())
                .ok()
        };
        assert_eq!(parse("bigint").as_deref(), Some("I64"));
        assert_eq!(parse("i64").as_deref(), Some("I64"));
        assert_eq!(parse("jsonb").as_deref(), Some("Json"));
        assert_eq!(parse("timestamptz").as_deref(), Some("Timestamp"));
        assert_eq!(parse("blob"), None);
    }
}
