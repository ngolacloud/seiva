//! The PostgreSQL data layer over sqlx (ADR 0030), behind the feature `sqlx`.
//!
//! It needs Rust 1.94, which is what sqlx asks for. Four parts come with another feature:
//! the job queue in `jobs` with the feature `jobs`, the vector index in `pgvector` with
//! `rag`, the notification inbox with `notifications`, and the ledger of outgoing webhooks
//! with `webhook-delivery`.
//!
//! This module implements the `seiva-core` service ports over a **bare query
//! layer** — `sqlx::Transaction<'_, Postgres>` — with no ORM in between. It is the
//! living proof that the Seiva data-layer boundary is agnostic even of an ORM:
//! everything the framework needs (a transaction, an outbox, idempotency, audit)
//! is expressible in SQL the user already runs. The user brings their own schema
//! and migrates with `sqlx-cli`; the DDL helpers here (`*_migrations`) cover only
//! the framework's own bookkeeping tables.
//!
//! ## The ambient transaction (the non-trivial part)
//!
//! [`UnitOfWork::transaction`](seiva_core::ports::UnitOfWork::transaction) is
//! **scope-based, not handle-based**: the body runs
//! inside the transaction and receives **no** handle (ADR 0030). So the module's
//! repositories cannot be passed a `&mut Transaction`; they find the current one
//! through a task-local this module owns. [`SqlxUnitOfWork`]'s `transaction` opens a
//! `pool.begin()` transaction, stashes it in the `CURRENT` task-local for the
//! duration of the body, commits on `Ok` and rolls back on `Err`. A repository (or
//! the outbox / idempotency port) reaches the live transaction with
//! [`with_current_tx`]; [`current_scope`] exposes the tenant
//! [`Scope`](seiva_core::ports::Scope) the unit of
//! work was opened for.
//!
//! Unlike `seiva::orm`, this adapter does **not** auto-enforce tenant scoping
//! (a bare query layer has no model metadata to filter on): it *surfaces* the
//! [`Scope`](seiva_core::ports::Scope) via [`current_scope`] so a tenant-aware repository can add its own
//! `WHERE tenant = $n` predicate, but the SQL is the user's. That is the honest
//! contract of "bring your own query layer".
//!
//! ## Row-level security, the second line (ADR 0044)
//!
//! The [`rls`] module adds an opt-in backstop under that predicate: an
//! [`RlsUnitOfWork`] binds the scope to a transaction-local setting (and, if
//! configured, a role that cannot bypass the policies), [`tenant_policy_sql`]
//! writes the forced policies, [`unprotected_tables`] finds a tenant table left
//! without one, and [`RlsUnitOfWork::bypass`] is the one audited way across
//! tenants. A query that forgets its tenant predicate then returns nothing.

mod adapter;
mod audit_chain;
#[cfg(feature = "jobs")]
pub mod jobs;
mod network;
#[cfg(feature = "notifications")]
mod notifications;
#[cfg(feature = "oauth")]
mod oauth;
mod outbox;
#[cfg(feature = "rag")]
pub mod pgvector;
mod refresh_tokens;
pub mod rls;
#[cfg(feature = "webhook-delivery")]
mod webhook_ledger;

#[cfg(feature = "orm")]
pub(crate) use adapter::ambient;
pub use adapter::{
    audit_migrations, connect, connect_with, current_scope, idempotency_migrations,
    outbox_migrations, with_current_tx, CommitOutcomeUnknown, PoolLimits, SqlxAuditLog,
    SqlxAuditSink, SqlxConfig, SqlxIdempotencyStore, SqlxOutboxPublisher, SqlxUnitOfWork,
};
pub use audit_chain::{chained_audit_migrations, SqlxAuditChain, SqlxChainedAuditSink};
#[cfg(feature = "notifications")]
pub use notifications::{
    notification_migrations, SqlxNotificationPreferences, SqlxNotificationStore,
};
#[cfg(feature = "oauth")]
pub use oauth::{oauth_migrations, SqlxOAuthStore};
pub use outbox::{DeadEvent, SqlxOutboxRelay};
pub use refresh_tokens::{refresh_token_migrations, SqlxRefreshTokenStore};
pub use rls::{
    ensure_role, refuse_rls_bypassing_login, tenant_policy_sql, unprotected_tables, verify_tables,
    BypassAccess, RlsConfig, RlsError, RlsGap, RlsProblem, RlsUnitOfWork,
};
#[cfg(feature = "webhook-delivery")]
pub use webhook_ledger::{delivery_migrations, SqlxDeliveryLedger};

/// The pool every type here takes, from the `sqlx` that `seiva` is built on.
pub use ::sqlx::PgPool;
