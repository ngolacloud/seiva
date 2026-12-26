//! The dynamic value, and the bridge from Rust types to SQL parameters.
//!
//! Every value the ORM binds to a statement passes through [`Value`]. That is
//! what makes one compiler serve two front ends: the typed API converts a
//! concrete Rust type into a `Value` on the way in, the dynamic front end converts a
//! caller's value into the same `Value`, and from there the two are indistinguishable.
//!
//! Nothing here ever reaches SQL as text. `Value` implements sqlx's `Encode` and travels
//! as a bound parameter, which is the only reason it is safe for the dynamic front end to
//! accept a value typed by a human.

use std::fmt;
use std::net::IpAddr;

use chrono::{DateTime, Utc};
use sqlx::encode::{Encode, IsNull};
use sqlx::error::BoxDynError;
use sqlx::postgres::{PgArgumentBuffer, PgTypeInfo, Postgres};
use sqlx::types::ipnet::IpNet;
use sqlx::types::mac_address::MacAddress;
use sqlx::types::Decimal;
use sqlx::types::{Json, Uuid};
use sqlx::Type;

use crate::orm::error::{Error, Result};

/// The column types the ORM knows how to store and read back.
///
/// This is deliberately a closed set. An open one (arbitrary `Encode`) would make
/// the migration autodetector unable to name a column's type, and would let the
/// dynamic ask for a column the compiler cannot describe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FieldType {
    I32,
    I64,
    /// A 64-bit IEEE float (`DOUBLE PRECISION`/`REAL`). For money use
    /// [`Decimal`](FieldType::Decimal): a float silently loses cents.
    F64,
    Text,
    Bool,
    Decimal,
    Timestamp,
    Uuid,
    Json,
    /// Raw bytes (`BYTEA`/`BLOB`) — a hash, a key, a small binary blob.
    Bytes,
    /// An IP address, `INET` (PostgreSQL only). The IPAM building block: a host
    /// address stored natively, with network-containment lookups.
    Inet,
    /// `TEXT[]` — a text array (tags), with set lookups `@>`/`&&`/`<@`.
    TextArray,
    /// `BIGINT[]` — an integer array (id lists), same set lookups.
    IntArray,
    /// A native PostgreSQL `ENUM` type, named by its `&'static str` type name.
    /// The Rust side is a string, and it travels as a [`Value::Enum`].
    Enum(&'static str),
    /// A network block, `CIDR` (PostgreSQL only) — `10.0.0.0/24`. The IPAM
    /// companion to [`Inet`](FieldType::Inet): a host is `INET`, a subnet is
    /// `CIDR`, and the same containment lookups span both.
    Cidr,
    /// A MAC address, `MACADDR` (PostgreSQL only) — `08:00:2b:01:02:03`
    ///.
    MacAddr,
}

impl FieldType {
    /// The PostgreSQL type this field is created as.
    pub fn sql_type(self) -> &'static str {
        match self {
            FieldType::I32 => "INTEGER",
            FieldType::I64 => "BIGINT",
            FieldType::F64 => "DOUBLE PRECISION",
            FieldType::Text => "TEXT",
            FieldType::Bool => "BOOLEAN",
            // NUMERIC without precision, on purpose: money columns get their
            // precision from `max_length`-style attributes when they need it,
            // and an unqualified NUMERIC never silently rounds.
            FieldType::Decimal => "NUMERIC",
            FieldType::Timestamp => "TIMESTAMPTZ",
            FieldType::Uuid => "UUID",
            FieldType::Json => "JSONB",
            FieldType::Bytes => "BYTEA",
            FieldType::Inet => "INET",
            FieldType::TextArray => "TEXT[]",
            FieldType::IntArray => "BIGINT[]",
            // The column's SQL type *is* the enum type's name.
            FieldType::Enum(name) => name,
            FieldType::Cidr => "CIDR",
            FieldType::MacAddr => "MACADDR",
        }
    }

    /// Whether a text-shaped lookup (`contains`, `startswith`, …) makes sense.
    /// Used by the dynamic path, where the lookup arrives as a string and there
    /// is no type checker to stop `replicas__icontains`.
    pub fn is_textual(self) -> bool {
        matches!(self, FieldType::Text)
    }

    /// A human name, for error messages.
    pub fn describe(self) -> &'static str {
        match self {
            FieldType::I32 => "integer",
            FieldType::I64 => "bigint",
            FieldType::F64 => "float",
            FieldType::Text => "text",
            FieldType::Bool => "boolean",
            FieldType::Decimal => "decimal",
            FieldType::Timestamp => "timestamp",
            FieldType::Uuid => "uuid",
            FieldType::Json => "json",
            FieldType::Bytes => "bytes",
            FieldType::Inet => "inet",
            FieldType::TextArray => "text[]",
            FieldType::IntArray => "bigint[]",
            FieldType::Enum(name) => name,
            FieldType::Cidr => "cidr",
            FieldType::MacAddr => "macaddr",
        }
    }
}

/// A single bound value.
///
/// There is no `Array` variant: the `in` lookup expands to `IN ($1, $2, $3)`
/// rather than `= ANY($1)`. Expanding costs one placeholder per element but
/// keeps every parameter a scalar, which means no array type has to be inferred
/// server-side for a list the dynamic front end just built out of mixed values.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    I32(i32),
    I64(i64),
    F64(f64),
    Text(String),
    /// A label of the native `ENUM` type named first. PostgreSQL has no comparison between
    /// an enum and a text, so the parameter has to say which type it is.
    Enum(&'static str, String),
    Decimal(Decimal),
    Timestamp(DateTime<Utc>),
    Uuid(Uuid),
    Json(serde_json::Value),
    Bytes(Vec<u8>),
    Inet(IpAddr),
    Cidr(IpNet),
    MacAddr(MacAddress),
    TextArray(Vec<String>),
    IntArray(Vec<i64>),
}

impl Value {
    /// The field type this value would satisfy, or `None` for `Null`, which
    /// satisfies any nullable field.
    pub fn field_type(&self) -> Option<FieldType> {
        Some(match self {
            Value::Null => return None,
            Value::Bool(_) => FieldType::Bool,
            Value::I32(_) => FieldType::I32,
            Value::I64(_) => FieldType::I64,
            Value::F64(_) => FieldType::F64,
            Value::Text(_) => FieldType::Text,
            Value::Enum(name, _) => FieldType::Enum(name),
            Value::Decimal(_) => FieldType::Decimal,
            Value::Timestamp(_) => FieldType::Timestamp,
            Value::Uuid(_) => FieldType::Uuid,
            Value::Json(_) => FieldType::Json,
            Value::Bytes(_) => FieldType::Bytes,
            Value::Inet(_) => FieldType::Inet,
            Value::Cidr(_) => FieldType::Cidr,
            Value::MacAddr(_) => FieldType::MacAddr,
            Value::TextArray(_) => FieldType::TextArray,
            Value::IntArray(_) => FieldType::IntArray,
        })
    }

    /// Whether this is SQL `NULL`.
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// Read this value back as text, for the `contains`/`startswith` family,
    /// which has to wrap it in `%`.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Value::Text(s) | Value::Enum(_, s) => Some(s),
            _ => None,
        }
    }

    /// Read this value as an `i64`, widening an `i32`. Used by the optimistic-lock
    /// seam, whose version column may be `INTEGER` or `BIGINT`.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::I64(n) => Some(*n),
            Value::I32(n) => Some(*n as i64),
            _ => None,
        }
    }

    /// Coerce towards a declared field type, so that a dynamic literal `1` lands in
    /// an `i64` column and a `"..."` lands in a `Uuid` one.
    ///
    /// Only widening and parsing that cannot lose information is allowed: an
    /// `i64` that does not fit an `i32` is an error, not a truncation.
    pub fn coerce(self, want: FieldType, column: &str) -> Result<Value> {
        let mismatch = |want: &'static str| Error::UnexpectedColumnType {
            column: column.to_string(),
            want,
        };
        Ok(match (self, want) {
            (Value::Null, _) => Value::Null,
            (v, w) if v.field_type() == Some(w) => v,

            // Integers: widen freely, narrow only when it fits.
            (Value::I32(n), FieldType::I64) => Value::I64(i64::from(n)),
            (Value::I64(n), FieldType::I32) => {
                Value::I32(i32::try_from(n).map_err(|_| mismatch("integer"))?)
            }
            (Value::I32(n), FieldType::Decimal) => Value::Decimal(Decimal::from(n)),
            (Value::I64(n), FieldType::Decimal) => Value::Decimal(Decimal::from(n)),

            // Text into the types whose canonical form is text.
            (Value::Text(s), FieldType::Uuid) => {
                Value::Uuid(s.parse().map_err(|_| mismatch("uuid"))?)
            }
            (Value::Text(s), FieldType::Decimal) => {
                Value::Decimal(s.parse().map_err(|_| mismatch("decimal"))?)
            }
            (Value::Text(s), FieldType::Timestamp) => Value::Timestamp(
                DateTime::parse_from_rfc3339(&s)
                    .map_err(|_| mismatch("RFC 3339 timestamp"))?
                    .with_timezone(&Utc),
            ),
            (Value::Text(s), FieldType::Json) => {
                Value::Json(serde_json::from_str(&s).map_err(|_| mismatch("json"))?)
            }

            // Numbers widen into a float (a dynamic `1` or `19.99` into a `DOUBLE`
            // column). The reverse is never implicit: a float into an integer or a
            // decimal could lose information, so it stays an error.
            (Value::I32(n), FieldType::F64) => Value::F64(f64::from(n)),
            (Value::I64(n), FieldType::F64) => Value::F64(n as f64),
            (Value::Text(s), FieldType::F64) => {
                Value::F64(s.parse().map_err(|_| mismatch("float"))?)
            }

            // A host address typed as text in the dynamic front end (`"10.0.0.1"`).
            (Value::Text(s), FieldType::Inet) => {
                Value::Inet(s.parse().map_err(|_| mismatch("inet address"))?)
            }
            // A subnet / MAC typed as text (`"10.0.0.0/24"`, `"08:00:2b:01:02:03"`).
            (Value::Text(s), FieldType::Cidr) => {
                Value::Cidr(s.parse().map_err(|_| mismatch("cidr network"))?)
            }
            (Value::Text(s), FieldType::MacAddr) => {
                Value::MacAddr(s.parse().map_err(|_| mismatch("mac address"))?)
            }

            // An enum column takes its label as text; the database validates the
            // label against the type's variants.
            (Value::Text(s), FieldType::Enum(name)) => Value::Enum(name, s),

            (_, w) => return Err(mismatch(w.describe())),
        })
    }
}

impl fmt::Display for Value {
    /// How a value is rendered in the dynamic front end's table output. `Null` shows as a
    /// dash rather than an empty cell, because an empty cell and an empty string
    /// are different answers and the operator needs to tell them apart.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => f.write_str("-"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::I32(n) => write!(f, "{n}"),
            Value::I64(n) => write!(f, "{n}"),
            Value::F64(x) => write!(f, "{x}"),
            Value::Text(s) | Value::Enum(_, s) => f.write_str(s),
            Value::Decimal(d) => write!(f, "{d}"),
            Value::Timestamp(t) => write!(f, "{}", t.to_rfc3339()),
            Value::Uuid(u) => write!(f, "{u}"),
            Value::Json(j) => write!(f, "{j}"),
            // A blob is shown `\x`-prefixed hex, PostgreSQL's own rendering, so a
            // dynamic cell is unambiguous and copy-pasteable rather than raw bytes.
            Value::Bytes(b) => {
                f.write_str("\\x")?;
                for byte in b {
                    write!(f, "{byte:02x}")?;
                }
                Ok(())
            }
            Value::Inet(ip) => write!(f, "{ip}"),
            Value::Cidr(c) => write!(f, "{c}"),
            Value::MacAddr(m) => write!(f, "{}", m),
            Value::TextArray(v) => write!(f, "{{{}}}", v.join(",")),
            Value::IntArray(v) => write!(
                f,
                "{{{}}}",
                v.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }
}

/// Each variant travels as the type it is, and the server is told which. A value against a
/// column of another type is then a type error of the server, never bytes read as something
/// else.
impl Type<Postgres> for Value {
    fn type_info() -> PgTypeInfo {
        // Only for `NULL`: what the server infers from where the parameter stands. Every
        // other variant answers through `produces`.
        PgTypeInfo::with_name("unknown")
    }
}

impl Encode<'_, Postgres> for Value {
    fn encode_by_ref(
        &self,
        buf: &mut PgArgumentBuffer,
    ) -> std::result::Result<IsNull, BoxDynError> {
        match self {
            Value::Null => Ok(IsNull::Yes),
            Value::Bool(v) => v.encode_by_ref(buf),
            Value::I32(v) => v.encode_by_ref(buf),
            Value::I64(v) => v.encode_by_ref(buf),
            Value::F64(v) => v.encode_by_ref(buf),
            // The wire format of an enum is its label.
            Value::Text(v) | Value::Enum(_, v) => v.encode_by_ref(buf),
            Value::Decimal(v) => v.encode_by_ref(buf),
            Value::Timestamp(v) => v.encode_by_ref(buf),
            Value::Uuid(v) => v.encode_by_ref(buf),
            Value::Json(v) => Json(v).encode_by_ref(buf),
            Value::Bytes(v) => v.encode_by_ref(buf),
            Value::Inet(v) => v.encode_by_ref(buf),
            Value::Cidr(v) => v.encode_by_ref(buf),
            Value::MacAddr(v) => v.encode_by_ref(buf),
            Value::TextArray(v) => v.encode_by_ref(buf),
            Value::IntArray(v) => v.encode_by_ref(buf),
        }
    }

    fn produces(&self) -> Option<PgTypeInfo> {
        fn of<T: Type<Postgres>>() -> PgTypeInfo {
            T::type_info()
        }
        Some(match self {
            Value::Null => return None,
            Value::Bool(_) => of::<bool>(),
            Value::I32(_) => of::<i32>(),
            Value::I64(_) => of::<i64>(),
            Value::F64(_) => of::<f64>(),
            Value::Text(_) => of::<String>(),
            Value::Enum(name, _) => PgTypeInfo::with_name(name),
            Value::Decimal(_) => of::<Decimal>(),
            Value::Timestamp(_) => of::<DateTime<Utc>>(),
            Value::Uuid(_) => of::<Uuid>(),
            Value::Json(_) => of::<serde_json::Value>(),
            Value::Bytes(_) => of::<Vec<u8>>(),
            Value::Inet(_) => of::<IpAddr>(),
            Value::Cidr(_) => of::<IpNet>(),
            Value::MacAddr(_) => of::<MacAddress>(),
            Value::TextArray(_) => of::<Vec<String>>(),
            Value::IntArray(_) => of::<Vec<i64>>(),
        })
    }
}

/// Anything the typed API can bind as a parameter.
///
/// Deliberately separate from [`ColumnType`]: `Value` itself can be bound but
/// has no single column type to declare, and folding the two together would
/// force a meaningless answer out of it.
pub trait ToValue {
    fn to_value(&self) -> Value;
}

/// A Rust type that names the column type it maps to.
///
/// This is what lets the derive macro fill in a field's `FieldType` from the
/// struct field's declared type, instead of making the author restate it in an
/// attribute where the two could drift apart.
pub trait ColumnType {
    fn field_type() -> FieldType;
}

/// Binding a `Value` is the identity. The dynamic front end has already done
/// the conversion, and this impl is what lets it share every typed entry point.
impl ToValue for Value {
    fn to_value(&self) -> Value {
        self.clone()
    }
}

macro_rules! to_value {
    ($t:ty, $variant:ident, $ft:ident, |$v:ident| $conv:expr) => {
        impl ToValue for $t {
            fn to_value(&self) -> Value {
                let $v = self;
                Value::$variant($conv)
            }
        }
        impl ColumnType for $t {
            fn field_type() -> FieldType {
                FieldType::$ft
            }
        }
    };
}

to_value!(bool, Bool, Bool, |v| *v);
to_value!(i32, I32, I32, |v| *v);
to_value!(i64, I64, I64, |v| *v);
to_value!(f64, F64, F64, |v| *v);
to_value!(String, Text, Text, |v| v.clone());
to_value!(Decimal, Decimal, Decimal, |v| *v);
to_value!(DateTime<Utc>, Timestamp, Timestamp, |v| *v);
to_value!(Uuid, Uuid, Uuid, |v| *v);
to_value!(serde_json::Value, Json, Json, |v| v.clone());
to_value!(Vec<u8>, Bytes, Bytes, |v| v.clone());
// An `IpAddr` field maps to `INET`; the derive infers `FieldType::Inet` from it,
// and the typed API binds it natively.
to_value!(IpAddr, Inet, Inet, |v| *v);
// A `sqlx::types::ipnet::IpNet`/`sqlx::types::mac_address::MacAddress` field maps to `CIDR`/`MACADDR`; the derive
// infers the `FieldType` from the Rust type.
to_value!(IpNet, Cidr, Cidr, |v| *v);
to_value!(MacAddress, MacAddr, MacAddr, |v| *v);
// Arrays map to `TEXT[]`/`BIGINT[]` and bind as one native array parameter
//.
to_value!(Vec<String>, TextArray, TextArray, |v| v.clone());
to_value!(Vec<i64>, IntArray, IntArray, |v| v.clone());

impl ToValue for &str {
    fn to_value(&self) -> Value {
        Value::Text((*self).to_string())
    }
}

impl ColumnType for &str {
    fn field_type() -> FieldType {
        FieldType::Text
    }
}

/// `Option<T>` is how a nullable column is written in the typed API; `None`
/// becomes SQL `NULL`.
impl<T: ToValue> ToValue for Option<T> {
    fn to_value(&self) -> Value {
        match self {
            Some(v) => v.to_value(),
            None => Value::Null,
        }
    }
}

/// A nullable column's type is the inner one; the nullability is recorded
/// separately in [`crate::orm::meta::FieldMeta`].
impl<T: ColumnType> ColumnType for Option<T> {
    fn field_type() -> FieldType {
        T::field_type()
    }
}

/// Read one column out of a row as a dynamic [`Value`], as the type the metadata declares.
///
/// Every read goes through `Option`: a column declared `NOT NULL` still arrives `NULL` from
/// a `LEFT JOIN`, or from an aggregate over no rows.
///
/// # Errors
///
/// [`Error::UnexpectedColumnType`] when the column holds another type.
pub fn read_column(
    row: &crate::orm::row::Row,
    idx: usize,
    ty: FieldType,
    column: &str,
) -> Result<Value> {
    fn read<T: crate::orm::row::Decode>(
        row: &crate::orm::row::Row,
        idx: usize,
        into: impl FnOnce(T) -> Value,
    ) -> Result<Value>
    where
        Option<T>: crate::orm::row::Decode,
    {
        Ok(row.try_get::<Option<T>>(idx)?.map_or(Value::Null, into))
    }
    match ty {
        FieldType::I32 => read(row, idx, Value::I32),
        FieldType::I64 => read(row, idx, Value::I64),
        FieldType::F64 => read(row, idx, Value::F64),
        FieldType::Text => read(row, idx, Value::Text),
        FieldType::Bool => read(row, idx, Value::Bool),
        FieldType::Decimal => read(row, idx, Value::Decimal),
        FieldType::Timestamp => read(row, idx, Value::Timestamp),
        FieldType::Uuid => read(row, idx, Value::Uuid),
        FieldType::Json => read(row, idx, Value::Json),
        FieldType::Bytes => read(row, idx, Value::Bytes),
        FieldType::Inet => read(row, idx, Value::Inet),
        FieldType::Cidr => read(row, idx, Value::Cidr),
        FieldType::MacAddr => read(row, idx, Value::MacAddr),
        FieldType::TextArray => read(row, idx, Value::TextArray),
        FieldType::IntArray => read(row, idx, Value::IntArray),
        FieldType::Enum(name) => read(row, idx, |label| Value::Enum(name, label)),
    }
    .map_err(|_| Error::UnexpectedColumnType {
        column: column.to_string(),
        want: ty.describe(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widening_an_integer_is_allowed_and_narrowing_only_when_it_fits() {
        assert_eq!(
            Value::I32(7).coerce(FieldType::I64, "n").unwrap(),
            Value::I64(7)
        );
        assert_eq!(
            Value::I64(7).coerce(FieldType::I32, "n").unwrap(),
            Value::I32(7)
        );
        // This is the case that must not silently truncate.
        assert!(Value::I64(i64::from(i32::MAX) + 1)
            .coerce(FieldType::I32, "n")
            .is_err());
    }

    #[test]
    fn text_parses_into_the_types_whose_canonical_form_is_text() {
        let u = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";
        assert_eq!(
            Value::Text(u.into()).coerce(FieldType::Uuid, "id").unwrap(),
            Value::Uuid(u.parse().unwrap())
        );
        assert!(Value::Text("not-a-uuid".into())
            .coerce(FieldType::Uuid, "id")
            .is_err());
    }

    #[test]
    fn a_decimal_from_text_keeps_its_cents() {
        // The whole reason `Decimal` is in the closed set rather than `f64`.
        let v = Value::Text("19.99".into())
            .coerce(FieldType::Decimal, "price")
            .unwrap();
        assert_eq!(v.to_string(), "19.99");
    }

    #[test]
    fn null_satisfies_any_field_type_and_renders_as_a_dash() {
        assert_eq!(
            Value::Null.coerce(FieldType::Uuid, "id").unwrap(),
            Value::Null
        );
        assert_eq!(Value::Null.to_string(), "-");
        // An empty string is a different answer and must look different.
        assert_eq!(Value::Text(String::new()).to_string(), "");
    }

    #[test]
    fn option_none_binds_as_null_and_keeps_the_inner_field_type() {
        let none: Option<i64> = None;
        assert_eq!(none.to_value(), Value::Null);
        assert_eq!(<Option<i64> as ColumnType>::field_type(), FieldType::I64);
    }

    #[test]
    fn numbers_widen_into_a_float_but_never_the_other_way() {
        assert_eq!(
            Value::I32(3).coerce(FieldType::F64, "x").unwrap(),
            Value::F64(3.0)
        );
        assert_eq!(
            Value::I64(5).coerce(FieldType::F64, "x").unwrap(),
            Value::F64(5.0)
        );
        assert_eq!(
            Value::Text("19.5".into())
                .coerce(FieldType::F64, "x")
                .unwrap(),
            Value::F64(19.5)
        );
        // A float is never silently narrowed into an integer or a decimal.
        assert!(Value::F64(1.5).coerce(FieldType::I64, "x").is_err());
        assert!(Value::F64(1.5).coerce(FieldType::Decimal, "x").is_err());
        assert!(Value::Text("not-a-float".into())
            .coerce(FieldType::F64, "x")
            .is_err());
    }

    #[test]
    fn the_new_types_map_to_their_sql_and_rust_shapes() {
        assert_eq!(FieldType::F64.sql_type(), "DOUBLE PRECISION");
        assert_eq!(FieldType::Bytes.sql_type(), "BYTEA");
        assert_eq!(<f64 as ColumnType>::field_type(), FieldType::F64);
        assert_eq!(<Vec<u8> as ColumnType>::field_type(), FieldType::Bytes);
        assert_eq!(1.5_f64.to_value(), Value::F64(1.5));
        assert_eq!(vec![1u8, 2, 255].to_value(), Value::Bytes(vec![1, 2, 255]));
        assert_eq!(Value::F64(2.5).field_type(), Some(FieldType::F64));
        assert_eq!(Value::Bytes(vec![0]).field_type(), Some(FieldType::Bytes));
    }

    #[test]
    fn a_blob_renders_as_backslash_x_hex() {
        assert_eq!(
            Value::Bytes(vec![0x00, 0x0f, 0xff]).to_string(),
            "\\x000fff"
        );
        assert_eq!(Value::Bytes(vec![]).to_string(), "\\x");
    }

    #[test]
    fn only_text_accepts_textual_lookups() {
        assert!(FieldType::Text.is_textual());
        assert!(!FieldType::I64.is_textual());
        assert!(!FieldType::Json.is_textual());
    }
}
