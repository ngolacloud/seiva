//! DORM, the native ORM (ADR 0063), behind the feature `orm`.
//!
//! The query API of Django, typed at compile time, asynchronous, over sqlx:
//!
//! ```ignore
//! use seiva::orm::prelude::*;
//!
//! #[derive(Model, Debug, Clone)]
//! #[model(table = "accounts", tenant_scoped)]
//! pub struct Account {
//!     #[field(primary_key)]
//!     pub id: i64,
//!     #[field(index)]
//!     pub tenant: String,
//!     #[field(unique)]
//!     pub email: String,
//!     pub balance: i64,
//! }
//!
//! let rich = Account::objects()
//!     .filter(account::balance.gte(1_000))
//!     .order_by([account::email.asc()])
//!     .limit(10)
//!     .all()
//!     .await?;
//! ```
//!
//! A query is lazy: nothing runs until a terminal method (`all`, `get`, `count`, `update`,
//! …) is awaited. No value and no name of a caller is ever written into the SQL. Values are
//! bound, and a name that is not in the metadata of a model is an error.
//!
//! # It runs in the transaction of the unit of work
//!
//! The ORM has no transaction, outbox, idempotency store or audit trail of its own. It joins
//! the transaction [`SqlxUnitOfWork`](crate::persistence::sqlx::SqlxUnitOfWork) opens, and the rest of
//! [`seiva::persistence::sqlx`](crate::persistence::sqlx) serves it unchanged: the outbox and its relay, the job
//! queue, row-level security. A repository may mix it with raw sqlx over
//! [`with_current_tx`](crate::persistence::sqlx::with_current_tx), in one transaction: one after
//! the other, because a query inside that closure is refused.
//!
//! The [`Scope`](seiva_core::ports::Scope) of the unit of work filters every
//! `#[model(tenant_scoped)]`, and a query on one with no scope is refused. The filter covers
//! the model the query starts from. It does not reach the tables it joins, nor SQL you
//! write; row-level security does (ADR 0044).
//!
//! # Concurrent writers
//!
//! | to protect | use |
//! | --- | --- |
//! | a counter or a balance | `update([balance.set(F::col("balance") - 10)])`, with the rule in the `filter` |
//! | a row read, changed and saved | `#[field(version)]`: the second save is an [`Error::Conflict`] |
//! | a row while you decide | [`select_for_update`](QuerySet::select_for_update) |
//! | a queue shared by workers | `select_for_update().skip_locked()` |
//! | one row per key | a unique constraint and [`get_or_create`](Manager::get_or_create) |
//! | a rule over several rows | [`serializable`] |
//!
//! Where a statement runs, and what runs at the same time, is in [`db`].

pub mod compiler;
pub mod cursor;
pub mod db;
pub mod error;
pub mod expr;
pub mod field;
pub mod lookup;
pub mod m2m;
pub mod meta;
pub mod model;
pub mod prefetch;
pub mod queryset;
pub mod registry;
pub mod row;
pub mod scope;
pub mod value;

pub use db::{atomic, serializable, with_scope, Database};
pub use error::{Error, Result};
pub use model::Model;
pub use queryset::{Manager, QuerySet};
pub use value::Value;

/// Makes a struct a model: its metadata, its decoder, `objects()`, the typed field handles
/// (`account::balance`) and the insert shape (`NewAccount`).
pub use seiva_macros::Model;

/// The column types that are not in the standard library, from the crates sqlx is built
/// with. A model that names them from here cannot disagree with sqlx about the version.
pub mod types {
    pub use chrono::{DateTime, Utc};
    pub use sqlx::types::ipnet::IpNet;
    pub use sqlx::types::mac_address::MacAddress;
    pub use sqlx::types::{Decimal, Uuid};
}

/// What a model and its queries need.
pub mod prelude {
    pub use super::db::{atomic, serializable, with_scope, Database};
    pub use super::error::{Error, Result};
    pub use super::expr::{AggKind, Aggregate, Assignment, OrderBy, F, Q};
    pub use super::field::{Field, ForeignKey};
    pub use super::m2m::{BoundManyToMany, ManyToMany};
    pub use super::model::NewRow;
    pub use super::prefetch::{prefetch, Prefetched};
    pub use super::queryset::{Manager, Page, QuerySet, ValueRow};
    pub use super::value::{ToValue, Value};
    /// The trait and the derive.
    pub use super::Model;
}
