//! Reading a column of a result row into a Rust type.

use chrono::{DateTime, Utc};
use sqlx::postgres::{PgRow, PgTypeKind, PgValueRef};
use sqlx::types::ipnet::IpNet;
use sqlx::types::mac_address::MacAddress;
use sqlx::types::{Decimal, Uuid};
use sqlx::{Row as _, TypeInfo as _, ValueRef as _};
use std::net::IpAddr;

use crate::orm::error::{Error, Result};

/// One row of a result set.
pub struct Row(PgRow);

impl Row {
    pub(crate) fn new(row: PgRow) -> Self {
        Self(row)
    }

    /// Read column `idx` as `T`: what the generated `Model::from_row` calls.
    ///
    /// # Errors
    ///
    /// When the column is not a `T`. The message is plain: the callers wrap it in an
    /// [`Error::UnexpectedColumnType`] that names the column.
    pub fn try_get<T: Decode>(&self, idx: usize) -> Result<T> {
        T::decode(self, idx)
    }

    /// The row as sqlx sees it, for a `sqlx::Decode` type of your own.
    #[must_use]
    pub fn as_sqlx(&self) -> &PgRow {
        &self.0
    }
}

/// A Rust type a column can be read as: the closed set [`Value`](crate::orm::Value)
/// covers, and the `Option` of each.
pub trait Decode: Sized {
    /// Read column `idx` of `row`.
    ///
    /// # Errors
    ///
    /// When the column holds another type, or `NULL` where `Self` is not an `Option`.
    fn decode(row: &Row, idx: usize) -> Result<Self>;
}

macro_rules! decode {
    ($($t:ty),* $(,)?) => {$(
        impl Decode for $t {
            fn decode(row: &Row, idx: usize) -> Result<Self> {
                row.0.try_get::<$t, _>(idx).map_err(Error::from)
            }
        }
        impl Decode for Option<$t> {
            fn decode(row: &Row, idx: usize) -> Result<Self> {
                row.0.try_get::<Option<$t>, _>(idx).map_err(Error::from)
            }
        }
    )*};
}
decode!(
    i32,
    i64,
    f64,
    bool,
    Decimal,
    DateTime<Utc>,
    Uuid,
    serde_json::Value,
    Vec<u8>,
    IpAddr,
    IpNet,
    MacAddress,
    Vec<String>,
    Vec<i64>,
);

impl Decode for Option<String> {
    fn decode(row: &Row, idx: usize) -> Result<Self> {
        let raw: PgValueRef<'_> = row.0.try_get_raw(idx)?;
        if raw.is_null() {
            return Ok(None);
        }
        // sqlx refuses a native enum as a `String`. Its wire format is the label.
        if matches!(raw.type_info().kind(), PgTypeKind::Enum(_)) {
            return raw
                .as_str()
                .map(|label| Some(label.to_owned()))
                .map_err(|e| Error::Db(e.to_string()));
        }
        row.0.try_get(idx).map_err(Error::from)
    }
}

impl Decode for String {
    fn decode(row: &Row, idx: usize) -> Result<Self> {
        Option::<String>::decode(row, idx)?.ok_or_else(|| {
            let column = row
                .0
                .try_get_raw(idx)
                .map(|v| v.type_info().name().to_owned());
            Error::Db(format!(
                "unexpected NULL reading a non-null {}",
                column.unwrap_or_default()
            ))
        })
    }
}
