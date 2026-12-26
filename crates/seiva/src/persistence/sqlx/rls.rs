//! Native PostgreSQL row-level security as a fail-closed backstop (ADR 0044).
//!
//! The application [`Scope`] stays the primary line of tenant isolation: every
//! repository still filters by its tenant. This module adds the **second**,
//! independent line, at the storage layer, so a query that forgets its
//! `WHERE tenant_id = $n` returns **zero rows** instead of another tenant's.
//!
//! Four pieces, all opt-in:
//!
//! - [`RlsUnitOfWork`] — a [`UnitOfWork`] that binds the request's [`Scope`] to a
//!   transaction-local setting (`set_config(name, value, true)`, the function form
//!   of `SET LOCAL`), and optionally drops to a role that cannot bypass the
//!   policies. Nothing outlives the transaction, so a pooled connection carries no
//!   tenant into the next one.
//! - [`tenant_policy_sql`] — the DDL for one tenant-scoped table: `ENABLE` and
//!   `FORCE ROW LEVEL SECURITY` (so not even the owner escapes) and a policy with
//!   `USING` and `WITH CHECK`.
//! - [`unprotected_tables`] / [`verify_tables`] — the tooling pass: every table
//!   with a tenant column that is not enabled, forced and covered by a policy is
//!   reported, so a missing policy fails a test instead of leaking silently.
//! - [`RlsUnitOfWork::bypass`] — the one deliberate way across tenants for
//!   session-less work (jobs, reports). It needs a reason and an [`AuditSink`],
//!   records the entry **before** opening the transaction, and refuses to run if
//!   the entry cannot be recorded.
//!
//! The policy (which tables are tenant-scoped, the setting and role names, what a
//! bypass may touch) is the product's; this module is only the mechanism.
//!
//! ## Fail-closed by construction
//!
//! The generated policy compares the tenant column to
//! `NULLIF(current_setting('<setting>', true), '')`. With no setting the right
//! side is null, the comparison is null and **no row** matches; once a custom
//! setting has been used on a connection PostgreSQL reports it as `''` after the
//! transaction, which `NULLIF` turns back into null. A [`Scope::Global`]
//! transaction sets the tenant setting to `''` explicitly, so it sees no tenant
//! row unless the product wrote a policy for the global marker.
//!
//! ## Superusers
//!
//! A superuser or a `BYPASSRLS` role ignores every policy, `FORCE` included.
//! Configure [`RlsConfig::role`] (a `NOLOGIN NOSUPERUSER NOBYPASSRLS` role, see
//! [`ensure_role`]) so each transaction runs as it whatever the login, and call
//! [`refuse_rls_bypassing_login`] at start-up when a deployment must not even log
//! in as one.

use seiva_core::ports::{AuditEntry, AuditSink, BoxError, PortResult, Scope, UnitOfWork};
use sqlx::postgres::PgPool;
use sqlx::Row;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::persistence::sqlx::adapter::{with_current_tx, SqlxUnitOfWork};

/// The operation name a [`RlsUnitOfWork::bypass`] audit entry carries.
pub const BYPASS_OPERATION: &str = "seiva.rls.bypass";

/// Why an RLS helper refused.
#[derive(Debug)]
#[non_exhaustive]
pub enum RlsError {
    /// A table, column, role or setting name is not a plain lowercase SQL
    /// identifier (settings need a `prefix.name` form). Names are interpolated
    /// into DDL, so anything else is refused rather than quoted.
    InvalidName(String),
    /// [`RlsUnitOfWork::bypass`] without an audit sink.
    MissingAudit,
    /// [`RlsUnitOfWork::bypass`] with an empty reason.
    EmptyReason,
    /// The login is a superuser or has `BYPASSRLS`: every policy is ignored.
    BypassingLogin(String),
    /// The configured role exists but is a superuser or has `BYPASSRLS`.
    RoleBypassesRls(String),
    /// The database refused.
    Database(sqlx::Error),
}

impl fmt::Display for RlsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(name) => write!(f, "not a plain SQL identifier: {name:?}"),
            Self::MissingAudit => f.write_str("an RLS bypass needs an audit sink"),
            Self::EmptyReason => f.write_str("an RLS bypass needs a reason"),
            Self::BypassingLogin(role) => write!(
                f,
                "the login {role:?} is a superuser or has BYPASSRLS: row-level security would not apply"
            ),
            Self::RoleBypassesRls(role) => write!(
                f,
                "the role {role:?} is a superuser or has BYPASSRLS: it cannot confine a transaction"
            ),
            Self::Database(e) => write!(f, "database: {e}"),
        }
    }
}

impl std::error::Error for RlsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Database(e) => Some(e),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for RlsError {
    fn from(e: sqlx::Error) -> Self {
        Self::Database(e)
    }
}

/// A plain lowercase identifier: `[a-z_][a-z0-9_]*`, at most 63 bytes.
fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c == '_' || c.is_ascii_lowercase())
        && chars.all(|c| c == '_' || c.is_ascii_lowercase() || c.is_ascii_digit())
        && s.len() <= 63
}

fn ident(s: &str) -> Result<&str, RlsError> {
    if is_ident(s) {
        Ok(s)
    } else {
        Err(RlsError::InvalidName(s.to_owned()))
    }
}

/// `table` or `schema.table`.
fn table_name(s: &str) -> Result<&str, RlsError> {
    match s.split_once('.') {
        Some((schema, table)) if is_ident(schema) && is_ident(table) => Ok(s),
        None if is_ident(s) => Ok(s),
        _ => Err(RlsError::InvalidName(s.to_owned())),
    }
}

/// A custom setting: `prefix.name` (PostgreSQL requires the dot).
fn setting(s: &str) -> Result<&str, RlsError> {
    match s.split_once('.') {
        Some((prefix, name)) if is_ident(prefix) && is_ident(name) => Ok(s),
        _ => Err(RlsError::InvalidName(s.to_owned())),
    }
}

/// How the RLS unit of work binds a scope. Built with [`RlsConfig::new`] and the
/// builder methods; checked by [`RlsUnitOfWork::new`] and [`tenant_policy_sql`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RlsConfig {
    tenant_setting: String,
    global_setting: String,
    role: Option<String>,
    mark_global: bool,
    role_in_global: bool,
}

impl Default for RlsConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl RlsConfig {
    /// The defaults: tenant in `app.tenant_id`, the global marker in
    /// `app.global`, no role switch, a [`Scope::Global`] transaction NOT marked
    /// (it sees no tenant row), and the role (once set) used in global
    /// transactions too.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tenant_setting: "app.tenant_id".to_owned(),
            global_setting: "app.global".to_owned(),
            role: None,
            mark_global: false,
            role_in_global: true,
        }
    }

    /// The setting the tenant is bound to (`prefix.name`).
    #[must_use]
    pub fn tenant_setting(mut self, name: impl Into<String>) -> Self {
        self.tenant_setting = name.into();
        self
    }

    /// The setting a global or bypass transaction sets to `'on'` (`prefix.name`).
    #[must_use]
    pub fn global_setting(mut self, name: impl Into<String>) -> Self {
        self.global_setting = name.into();
        self
    }

    /// A role every transaction switches to (`set_config('role', …, true)`). It
    /// must be `NOSUPERUSER NOBYPASSRLS` ([`ensure_role`] creates one), and it is
    /// what keeps the policies in force when the pool logs in as the owner or as
    /// a superuser.
    #[must_use]
    pub fn role(mut self, role: impl Into<String>) -> Self {
        self.role = Some(role.into());
        self
    }

    /// Whether a plain [`Scope::Global`] transaction sets the global marker, so
    /// that policies the product wrote for it (for example a cross-tenant read)
    /// apply. Off by default: a global transaction then sees no tenant row. A
    /// [`RlsUnitOfWork::bypass`] always sets it.
    #[must_use]
    pub fn mark_global(mut self, on: bool) -> Self {
        self.mark_global = on;
        self
    }

    /// Whether global and bypass transactions also switch to [`role`](Self::role).
    /// On by default (only the policies grant what a bypass may touch); off keeps
    /// the login's role for them, as a deployment whose platform work writes
    /// tables the role has no grant on needs.
    #[must_use]
    pub fn role_in_global(mut self, on: bool) -> Self {
        self.role_in_global = on;
        self
    }

    /// The tenant setting's name.
    #[must_use]
    pub fn tenant_setting_name(&self) -> &str {
        &self.tenant_setting
    }

    /// The global marker's name.
    #[must_use]
    pub fn global_setting_name(&self) -> &str {
        &self.global_setting
    }

    fn validate(&self) -> Result<(), RlsError> {
        setting(&self.tenant_setting)?;
        setting(&self.global_setting)?;
        if self.tenant_setting == self.global_setting {
            return Err(RlsError::InvalidName(self.global_setting.clone()));
        }
        if let Some(role) = &self.role {
            ident(role)?;
        }
        Ok(())
    }
}

/// What a bypass transaction (the global marker set to `'on'`) may do on a table,
/// in the DDL [`tenant_policy_sql`] writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BypassAccess {
    /// Nothing: the table is reachable only within its tenant.
    None,
    /// Read every tenant's rows (a sweep, a report); writes stay per tenant.
    Read,
    /// Read and write every tenant's rows.
    ReadWrite,
}

/// The DDL that puts `table` under the backstop: `ENABLE` and `FORCE ROW LEVEL
/// SECURITY` and a `seiva_tenant` policy whose `USING` and `WITH CHECK` compare
/// `tenant_column` to the tenant setting, plus a `seiva_bypass` policy when
/// `bypass` grants one. `cast` is the column's type when it is not text (for
/// example `Some("uuid")`), so the comparison keeps using the column's index.
///
/// Every name is checked to be a plain lowercase identifier; nothing else is
/// interpolated. The statements are not idempotent (`CREATE POLICY` has no
/// `IF NOT EXISTS`): put them in a migration, which runs once.
pub fn tenant_policy_sql(
    table: &str,
    tenant_column: &str,
    cast: Option<&str>,
    bypass: BypassAccess,
    config: &RlsConfig,
) -> Result<Vec<String>, RlsError> {
    config.validate()?;
    let table = table_name(table)?;
    let column = ident(tenant_column)?;
    let cast = match cast {
        Some(c) => format!("::{}", ident(c)?),
        None => String::new(),
    };
    let tenant = format!(
        "NULLIF(current_setting('{}', true), ''){cast}",
        config.tenant_setting
    );
    let global = format!("current_setting('{}', true) = 'on'", config.global_setting);
    let mut sql = vec![
        format!("ALTER TABLE {table} ENABLE ROW LEVEL SECURITY"),
        format!("ALTER TABLE {table} FORCE ROW LEVEL SECURITY"),
        format!(
            "CREATE POLICY seiva_tenant ON {table} \
             USING ({column} = {tenant}) WITH CHECK ({column} = {tenant})"
        ),
    ];
    match bypass {
        BypassAccess::None => {}
        BypassAccess::Read => sql.push(format!(
            "CREATE POLICY seiva_bypass ON {table} FOR SELECT USING ({global})"
        )),
        BypassAccess::ReadWrite => sql.push(format!(
            "CREATE POLICY seiva_bypass ON {table} USING ({global}) WITH CHECK ({global})"
        )),
    }
    Ok(sql)
}

/// What is wrong with a table the backstop should cover.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RlsProblem {
    /// The table does not exist (in the search path, when unqualified).
    Missing,
    /// `ENABLE ROW LEVEL SECURITY` was never run.
    NotEnabled,
    /// Enabled but not `FORCE`d: the owner (which an application often logs in
    /// as) bypasses it.
    NotForced,
    /// Enabled and forced but with no policy: every query returns nothing. Safe,
    /// but almost certainly a migration that stopped half-way.
    NoPolicy,
}

/// One table the backstop does not cover, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RlsGap {
    /// `schema.table`.
    pub table: String,
    /// What is missing.
    pub problem: RlsProblem,
}

fn gap(table: String, enabled: bool, forced: bool, policies: i64) -> Option<RlsGap> {
    let problem = if !enabled {
        RlsProblem::NotEnabled
    } else if !forced {
        RlsProblem::NotForced
    } else if policies == 0 {
        RlsProblem::NoPolicy
    } else {
        return None;
    };
    Some(RlsGap { table, problem })
}

/// Every table in the search path that has a `tenant_column` and is not enabled,
/// forced and covered by at least one policy. Partitions are listed on their own:
/// querying one directly skips the parent's policies. An empty result is the
/// pass; run it in a test after the migrations so a new table without its policy
/// fails the build.
pub async fn unprotected_tables(
    pool: &PgPool,
    tenant_column: &str,
) -> Result<Vec<RlsGap>, RlsError> {
    let column = ident(tenant_column)?;
    let rows = sqlx::query(
        "SELECT n.nspname || '.' || c.relname AS name, c.relrowsecurity, \
                c.relforcerowsecurity, \
                (SELECT count(*) FROM pg_policy p WHERE p.polrelid = c.oid) AS policies \
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE c.relkind IN ('r', 'p') \
           AND n.nspname = ANY (current_schemas(false)) \
           AND EXISTS (SELECT 1 FROM pg_attribute a \
                       WHERE a.attrelid = c.oid AND a.attname = $1 \
                         AND a.attnum > 0 AND NOT a.attisdropped) \
         ORDER BY 1",
    )
    .bind(column)
    .fetch_all(pool)
    .await?;
    let mut gaps = Vec::new();
    for row in rows {
        if let Some(g) = gap(
            row.try_get("name")?,
            row.try_get("relrowsecurity")?,
            row.try_get("relforcerowsecurity")?,
            row.try_get("policies")?,
        ) {
            gaps.push(g);
        }
    }
    Ok(gaps)
}

/// The same check for a named list of tables (`table` or `schema.table`), for a
/// product that keeps its tenant-scoped tables in a list rather than by column.
/// A name that does not resolve is [`RlsProblem::Missing`].
pub async fn verify_tables(pool: &PgPool, tables: &[&str]) -> Result<Vec<RlsGap>, RlsError> {
    let mut gaps = Vec::new();
    for &name in tables {
        let name = table_name(name)?;
        let row = sqlx::query(
            "SELECT c.relrowsecurity, c.relforcerowsecurity, \
                    (SELECT count(*) FROM pg_policy p WHERE p.polrelid = c.oid) AS policies \
             FROM pg_class c WHERE c.oid = to_regclass($1)",
        )
        .bind(name)
        .fetch_optional(pool)
        .await?;
        match row {
            None => gaps.push(RlsGap {
                table: name.to_owned(),
                problem: RlsProblem::Missing,
            }),
            Some(row) => {
                if let Some(g) = gap(
                    name.to_owned(),
                    row.try_get("relrowsecurity")?,
                    row.try_get("relforcerowsecurity")?,
                    row.try_get("policies")?,
                ) {
                    gaps.push(g);
                }
            }
        }
    }
    Ok(gaps)
}

/// Refuses a pool whose login is a superuser or has `BYPASSRLS`: on such a
/// connection no policy applies unless every transaction switches to a confining
/// [`RlsConfig::role`]. Call it at start-up (and in the test harness) when the
/// deployment must never log in as one.
pub async fn refuse_rls_bypassing_login(pool: &PgPool) -> Result<(), RlsError> {
    let row = sqlx::query(
        "SELECT current_user::text AS name, rolsuper, rolbypassrls \
         FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(pool)
    .await?;
    let name: String = row.try_get("name")?;
    if row.try_get::<bool, _>("rolsuper")? || row.try_get::<bool, _>("rolbypassrls")? {
        return Err(RlsError::BypassingLogin(name));
    }
    Ok(())
}

/// The advisory lock [`ensure_role`] holds while it creates and grants: every
/// caller on one database takes the same key ("SEIVA_RL" in ASCII).
const ENSURE_ROLE_LOCK: i64 = 0x5345_4956_415f_524c;

/// Makes sure `role` exists as `NOLOGIN NOSUPERUSER NOBYPASSRLS` and that the
/// login may switch to it. Creating it needs `CREATEROLE` (or a superuser) the
/// first time; afterwards the call only checks. An existing role that is a
/// superuser or has `BYPASSRLS` is refused: it would confine nothing.
///
/// From PostgreSQL 16 membership and the right to `SET ROLE` are separate, so the
/// grant names `WITH SET TRUE` there; before 16 membership is enough.
///
/// The whole of it runs in one transaction, behind an advisory lock: callers on
/// the same database go one at a time. Without it, a connection that checked its
/// membership while another was granting could keep believing it may not switch
/// to the role, for as long as it lived, with the grant already in the catalogue
/// (measured on PostgreSQL 17.12, when the login owns the database: about 2 in
/// 100 rounds of twelve concurrent first calls; never on another's). The lock
/// belongs to the database and the role to the server, so two databases of one
/// server that call this for the first time at the same instant are not covered.
pub async fn ensure_role(pool: &PgPool, role: &str) -> Result<(), RlsError> {
    let role = ident(role)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ENSURE_ROLE_LOCK)
        .execute(&mut *tx)
        .await?;
    // Roles belong to the server: another database may create it at once, hence
    // the duplicate guard. `role` is a checked identifier.
    let create = format!(
        "DO $$ BEGIN \
           IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = '{role}') THEN \
             CREATE ROLE {role} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
           END IF; \
         EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
         END $$"
    );
    sqlx::query(sqlx::AssertSqlSafe(create))
        .execute(&mut *tx)
        .await?;
    let row = sqlx::query("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = $1")
        .bind(role)
        .fetch_one(&mut *tx)
        .await?;
    if row.try_get::<bool, _>("rolsuper")? || row.try_get::<bool, _>("rolbypassrls")? {
        return Err(RlsError::RoleBypassesRls(role.to_owned()));
    }
    let version: i32 = sqlx::query_scalar("SELECT current_setting('server_version_num')::int")
        .fetch_one(&mut *tx)
        .await?;
    let grant = if version >= 160_000 {
        format!(
            "DO $$ BEGIN \
               IF NOT pg_has_role(current_user, '{role}', 'SET') THEN \
                 GRANT {role} TO CURRENT_USER WITH SET TRUE; \
               END IF; \
             END $$"
        )
    } else {
        format!(
            "DO $$ BEGIN \
               IF NOT pg_has_role(current_user, '{role}', 'MEMBER') THEN \
                 GRANT {role} TO CURRENT_USER; \
               END IF; \
             END $$"
        )
    };
    sqlx::query(sqlx::AssertSqlSafe(grant))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// What the current transaction is bound to.
#[derive(Clone, Copy)]
enum Binding {
    Tenant,
    Global { marked: bool },
}

/// The [`UnitOfWork`] with the backstop: [`SqlxUnitOfWork`]'s transaction, opened
/// by binding its [`Scope`] (see the [module docs](self)).
///
/// - `Scope::Tenant(t)`: the tenant setting is `t`, the global marker `'off'`,
///   and the role (if configured) is switched to.
/// - `Scope::Global`: the tenant setting is `''` (no tenant row matches); the
///   global marker is `'on'` only with [`RlsConfig::mark_global`].
///
/// The repositories change nothing: they keep reaching the transaction through
/// [`with_current_tx`] and keep their own tenant predicate.
pub struct RlsUnitOfWork {
    inner: SqlxUnitOfWork,
    config: Arc<RlsConfig>,
    audit: Option<Arc<dyn AuditSink>>,
}

impl RlsUnitOfWork {
    /// Over `pool`, bound as `config` says. Refuses a config with an invalid
    /// name; it does not touch the database (see [`ensure_role`] and
    /// [`refuse_rls_bypassing_login`] for the start-up checks).
    pub fn new(pool: PgPool, config: RlsConfig) -> Result<Self, RlsError> {
        config.validate()?;
        Ok(Self {
            inner: SqlxUnitOfWork::new(pool),
            config: Arc::new(config),
            audit: None,
        })
    }

    /// The sink every [`bypass`](Self::bypass) is recorded to (ADR 0043's
    /// append-only log, when the deployment has it). Without one a bypass is
    /// refused.
    #[must_use]
    pub fn with_bypass_audit(mut self, sink: Arc<dyn AuditSink>) -> Self {
        self.audit = Some(sink);
        self
    }

    /// Runs `work` in a transaction across tenants: the global marker is `'on'`
    /// (so the product's bypass policies apply, see [`BypassAccess`]) and the
    /// tenant setting is `''`.
    ///
    /// The deliberate path for session-less work (a job, a cross-tenant report),
    /// never an accident: `reason` must not be empty, a sink must be configured,
    /// and the entry (operation [`BYPASS_OPERATION`], the `actor`, the `reason`)
    /// is recorded **before** the transaction opens. If it cannot be recorded,
    /// `work` does not run.
    pub async fn bypass<'a, T, F, Fut>(
        &'a self,
        actor: &str,
        reason: &str,
        work: F,
    ) -> PortResult<T>
    where
        F: FnOnce() -> Fut + Send + 'a,
        Fut: Future<Output = PortResult<T>> + Send + 'a,
        T: Send + 'a,
    {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(Box::new(RlsError::EmptyReason));
        }
        let sink = self
            .audit
            .as_ref()
            .ok_or_else(|| Box::new(RlsError::MissingAudit) as BoxError)?;
        let entry =
            AuditEntry::new(actor, BYPASS_OPERATION, "allowed").with_detail("reason", reason);
        sink.record(&entry.redacted()).await?;
        self.bound(Scope::Global, Binding::Global { marked: true }, work)
            .await
    }

    fn bound<'a, T, F, Fut>(
        &'a self,
        scope: Scope,
        binding: Binding,
        work: F,
    ) -> Pin<Box<dyn Future<Output = PortResult<T>> + Send + 'a>>
    where
        F: FnOnce() -> Fut + Send + 'a,
        Fut: Future<Output = PortResult<T>> + Send + 'a,
        T: Send + 'a,
    {
        let config = Arc::clone(&self.config);
        let tenant = scope.tenant_id().map(|t| t.as_str().to_owned());
        self.inner.transaction(scope, move || async move {
            bind(&config, binding, tenant).await?;
            work().await
        })
    }
}

/// Binds the ambient transaction. Every value — the names too — goes in as a
/// parameter of `set_config`, never into the SQL text.
async fn bind(config: &RlsConfig, binding: Binding, tenant: Option<String>) -> PortResult<()> {
    let (tenant_value, global_value, switch_role) = match binding {
        Binding::Tenant => (tenant.unwrap_or_default(), "off", true),
        Binding::Global { marked } => (
            String::new(),
            if marked { "on" } else { "off" },
            config.role_in_global,
        ),
    };
    let tenant_setting = config.tenant_setting.clone();
    let global_setting = config.global_setting.clone();
    let role = config.role.clone().filter(|_| switch_role);
    with_current_tx(move |tx| {
        Box::pin(async move {
            sqlx::query("SELECT set_config($1, $2, true), set_config($3, $4, true)")
                .bind(tenant_setting)
                .bind(tenant_value)
                .bind(global_setting)
                .bind(global_value)
                .execute(&mut **tx)
                .await
                .map_err(|e| Box::new(e) as BoxError)?;
            if let Some(role) = role {
                sqlx::query("SELECT set_config('role', $1, true)")
                    .bind(role)
                    .execute(&mut **tx)
                    .await
                    .map_err(|e| Box::new(e) as BoxError)?;
            }
            Ok(())
        })
    })
    .await
}

impl UnitOfWork for RlsUnitOfWork {
    fn transaction<'a, T, F, Fut>(
        &'a self,
        scope: Scope,
        work: F,
    ) -> Pin<Box<dyn Future<Output = PortResult<T>> + Send + 'a>>
    where
        F: FnOnce() -> Fut + Send + 'a,
        Fut: Future<Output = PortResult<T>> + Send + 'a,
        T: Send + 'a,
    {
        let binding = match scope {
            Scope::Tenant(_) => Binding::Tenant,
            Scope::Global => Binding::Global {
                marked: self.config.mark_global,
            },
            // A scope kind this module does not know yet fails closed: bound as a
            // tenant with no tenant, it gets the confining role and an empty
            // setting, so every tenant policy matches no row.
            _ => Binding::Tenant,
        };
        self.bound(scope, binding, work)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked() {
        assert!(is_ident("tenant_id"));
        assert!(is_ident("_x9"));
        assert!(!is_ident("Tenant"));
        assert!(!is_ident("9x"));
        assert!(!is_ident("a-b"));
        assert!(!is_ident("a; DROP TABLE t"));
        assert!(!is_ident(""));
        assert!(table_name("public.notes").is_ok());
        assert!(table_name("a.b.c").is_err());
        assert!(setting("app.tenant_id").is_ok());
        assert!(setting("tenant_id").is_err());
        assert!(setting("app.x' OR '1").is_err());
    }

    #[test]
    fn config_refuses_bad_names_and_a_shared_setting() {
        assert!(RlsConfig::new().validate().is_ok());
        assert!(RlsConfig::new().tenant_setting("x").validate().is_err());
        assert!(RlsConfig::new().role("Admin").validate().is_err());
        assert!(RlsConfig::new()
            .global_setting("app.tenant_id")
            .validate()
            .is_err());
    }

    #[test]
    fn the_policy_is_forced_and_checks_writes_too() {
        let sql = tenant_policy_sql(
            "notes",
            "tenant_id",
            Some("uuid"),
            BypassAccess::None,
            &RlsConfig::new(),
        )
        .unwrap();
        assert_eq!(sql.len(), 3);
        assert_eq!(sql[0], "ALTER TABLE notes ENABLE ROW LEVEL SECURITY");
        assert_eq!(sql[1], "ALTER TABLE notes FORCE ROW LEVEL SECURITY");
        assert!(sql[2].contains(
            "USING (tenant_id = NULLIF(current_setting('app.tenant_id', true), '')::uuid)"
        ));
        assert!(sql[2].contains("WITH CHECK (tenant_id = NULLIF("));
    }

    #[test]
    fn a_bypass_policy_only_when_asked() {
        let read = tenant_policy_sql(
            "t",
            "tenant_id",
            None,
            BypassAccess::Read,
            &RlsConfig::new(),
        )
        .unwrap();
        assert!(read[3].contains("FOR SELECT USING (current_setting('app.global', true) = 'on')"));
        let rw = tenant_policy_sql(
            "t",
            "tenant_id",
            None,
            BypassAccess::ReadWrite,
            &RlsConfig::new(),
        )
        .unwrap();
        assert!(rw[3].contains("WITH CHECK (current_setting('app.global', true) = 'on')"));
    }

    #[test]
    fn the_policy_refuses_what_it_would_interpolate() {
        let c = RlsConfig::new();
        assert!(tenant_policy_sql("t; --", "tenant_id", None, BypassAccess::None, &c).is_err());
        assert!(tenant_policy_sql("t", "x)", None, BypassAccess::None, &c).is_err());
        assert!(
            tenant_policy_sql("t", "tenant_id", Some("uuid;"), BypassAccess::None, &c).is_err()
        );
    }

    #[test]
    fn gaps_name_the_first_missing_step() {
        assert_eq!(
            gap("t".into(), false, false, 0).unwrap().problem,
            RlsProblem::NotEnabled
        );
        assert_eq!(
            gap("t".into(), true, false, 1).unwrap().problem,
            RlsProblem::NotForced
        );
        assert_eq!(
            gap("t".into(), true, true, 0).unwrap().problem,
            RlsProblem::NoPolicy
        );
        assert!(gap("t".into(), true, true, 1).is_none());
    }
}
