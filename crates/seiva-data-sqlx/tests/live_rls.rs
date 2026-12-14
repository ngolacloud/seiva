//! Live proofs of the row-level-security backstop (ADR 0044) against a real
//! PostgreSQL. Gated on `SEIVA_SQLX_TEST_DSN`, like `live_sqlx.rs`; every test
//! skips cleanly when it is unset.
//!
//! The login needs `CREATEROLE` (or to be a superuser) the first time, so
//! [`ensure_role`] can create the confining role. Run the suite twice to cover
//! both kinds of login:
//!
//! - as an owner that is not a superuser: `FORCE ROW LEVEL SECURITY` alone
//!   confines it, and [`refuse_rls_bypassing_login`] lets it through;
//! - as a superuser: only the confining role keeps the policies in force, and
//!   [`refuse_rls_bypassing_login`] refuses it.
//!
//! Each login keeps its tables in its own schema (`seiva_rls_<login>`), so the
//! two runs share one database without dropping each other's tables.

#![cfg(feature = "sqlx")]

use async_trait::async_trait;
use seiva_data_sqlx::{
    ensure_role, refuse_rls_bypassing_login, tenant_policy_sql, unprotected_tables, verify_tables,
    with_current_tx, BypassAccess, RlsConfig, RlsError, RlsProblem, RlsUnitOfWork, SqlxUnitOfWork,
};
use seiva_ports::{AuditEntry, AuditSink, BoxError, PortResult, Scope, UnitOfWork};
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use sqlx::Row;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::OnceCell;

/// The confining role: `NOLOGIN NOSUPERUSER NOBYPASSRLS`.
const ROLE: &str = "seiva_rls_test";

fn dsn() -> Option<String> {
    std::env::var("SEIVA_SQLX_TEST_DSN").ok()
}

async fn pool_of(max: u32) -> Option<PgPool> {
    let dsn = dsn()?;
    Some(
        PgPoolOptions::new()
            .max_connections(max)
            .connect(&dsn)
            .await
            .expect("connect to the RLS test database"),
    )
}

async fn pool() -> Option<PgPool> {
    pool_of(4).await
}

async fn exec(pool: &PgPool, sql: impl Into<String>) {
    let sql = sql.into();
    sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
        .execute(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// Whether the login ignores every policy (superuser or `BYPASSRLS`).
async fn login_bypasses(pool: &PgPool) -> bool {
    sqlx::query_scalar("SELECT rolsuper OR rolbypassrls FROM pg_roles WHERE rolname = current_user")
        .fetch_one(pool)
        .await
        .expect("read the login's attributes")
}

/// The role and this login's schema, made once per test binary (the tests run in
/// parallel, and two concurrent `GRANT`s on one role can collide).
async fn setup(pool: &PgPool) -> String {
    static SCHEMA: OnceCell<String> = OnceCell::const_new();
    SCHEMA
        .get_or_init(|| async {
            ensure_role(pool, ROLE)
                .await
                .expect("ensure the confining role");
            let login: String = sqlx::query_scalar("SELECT current_user::text")
                .fetch_one(pool)
                .await
                .expect("read the login");
            let schema = format!("seiva_rls_{login}");
            exec(pool, format!("CREATE SCHEMA IF NOT EXISTS {schema}")).await;
            exec(pool, format!("GRANT USAGE ON SCHEMA {schema} TO {ROLE}")).await;
            schema
        })
        .await
        .clone()
}

/// A new tenant-scoped table `schema.name` (`id`, `tenant_id`, `body`) under the
/// policies [`tenant_policy_sql`] writes, with the confining role granted on it.
async fn fresh_table(pool: &PgPool, name: &str, bypass: BypassAccess) -> String {
    let schema = setup(pool).await;
    let table = format!("{schema}.{name}");
    exec(pool, format!("DROP TABLE IF EXISTS {table}")).await;
    exec(
        pool,
        format!("CREATE TABLE {table} (id int PRIMARY KEY, tenant_id text NOT NULL, body text NOT NULL)"),
    )
    .await;
    exec(
        pool,
        format!("GRANT SELECT, INSERT, UPDATE, DELETE ON {table} TO {ROLE}"),
    )
    .await;
    for stmt in
        tenant_policy_sql(&table, "tenant_id", None, bypass, &RlsConfig::new()).expect("policy DDL")
    {
        exec(pool, stmt).await;
    }
    table
}

fn tenant(t: &str) -> Scope {
    Scope::tenant(t).expect("a tenant id")
}

/// Runs `sql` on the ambient transaction; the rows it touched.
async fn tx_exec(sql: String) -> PortResult<u64> {
    with_current_tx(move |tx| {
        Box::pin(async move {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&mut **tx)
                .await
                .map(|r| r.rows_affected())
                .map_err(|e| Box::new(e) as BoxError)
        })
    })
    .await
}

/// Runs `sql` on the ambient transaction; the first column of every row.
async fn tx_ids(sql: String) -> PortResult<Vec<i32>> {
    with_current_tx(move |tx| {
        Box::pin(async move {
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
                .fetch_all(&mut **tx)
                .await
                .map_err(|e| Box::new(e) as BoxError)?;
            rows.iter()
                .map(|r| r.try_get::<i32, _>(0).map_err(|e| Box::new(e) as BoxError))
                .collect()
        })
    })
    .await
}

async fn exec_in<U: UnitOfWork>(uow: &U, scope: Scope, sql: String) -> PortResult<u64> {
    uow.transaction(scope, move || async move { tx_exec(sql).await })
        .await
}

async fn ids_in<U: UnitOfWork>(uow: &U, scope: Scope, sql: String) -> PortResult<Vec<i32>> {
    uow.transaction(scope, move || async move { tx_ids(sql).await })
        .await
}

/// Rows 1 and 2 for tenant `a`, row 3 for tenant `b`, each written in its own
/// tenant's transaction (the policies' `WITH CHECK` lets them through).
async fn seed<U: UnitOfWork>(uow: &U, table: &str) {
    for (id, t) in [(1, "a"), (2, "a"), (3, "b")] {
        exec_in(
            uow,
            tenant(t),
            format!("INSERT INTO {table} (id, tenant_id, body) VALUES ({id}, '{t}', 'v{id}')"),
        )
        .await
        .expect("a tenant writes its own row");
    }
}

/// Every row's id, in order, with no tenant predicate.
fn all_ids(table: &str) -> String {
    format!("SELECT id FROM {table} ORDER BY id")
}

/// Whether `e` is PostgreSQL refusing a row under a policy (SQLSTATE 42501).
fn is_policy_violation(e: &BoxError) -> bool {
    e.downcast_ref::<sqlx::Error>()
        .and_then(|e| e.as_database_error())
        .and_then(|d| d.code())
        .is_some_and(|c| c == "42501")
}

/// An audit sink that keeps what it receives, or refuses everything.
#[derive(Default)]
struct MemorySink {
    entries: Mutex<Vec<AuditEntry>>,
    fail: bool,
}

#[async_trait]
impl AuditSink for MemorySink {
    async fn record(&self, entry: &AuditEntry) -> PortResult<()> {
        if self.fail {
            return Err("the audit store is down".into());
        }
        self.entries.lock().unwrap().push(entry.clone());
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_query_without_a_tenant_predicate_sees_only_the_bound_tenant() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the RLS proofs");
        return;
    };
    let table = fresh_table(&pool, "forgotten_predicate", BypassAccess::None).await;
    let uow = RlsUnitOfWork::new(pool.clone(), RlsConfig::new().role(ROLE)).unwrap();
    seed(&uow, &table).await;

    // The repository "forgot" its WHERE tenant_id: the database adds it.
    assert_eq!(
        ids_in(&uow, tenant("a"), all_ids(&table)).await.unwrap(),
        [1, 2]
    );
    assert_eq!(
        ids_in(&uow, tenant("b"), all_ids(&table)).await.unwrap(),
        [3]
    );
    assert!(ids_in(&uow, tenant("c"), all_ids(&table))
        .await
        .unwrap()
        .is_empty());
    // An unmarked global transaction sees no tenant row at all.
    assert!(ids_in(&uow, Scope::Global, all_ids(&table))
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn force_confines_the_owner_without_a_role() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the RLS proofs");
        return;
    };
    if login_bypasses(&pool).await {
        // The case the confining role exists for: such a login ignores even
        // FORCE, and the start-up check says so instead of running unconfined.
        assert!(matches!(
            refuse_rls_bypassing_login(&pool).await,
            Err(RlsError::BypassingLogin(_))
        ));
        eprintln!("skipping the owner proof: the login is a superuser or has BYPASSRLS");
        return;
    }
    refuse_rls_bypassing_login(&pool)
        .await
        .expect("an owner that respects RLS");
    let table = fresh_table(&pool, "owner_forced", BypassAccess::None).await;
    // The login owns the table and no role is switched to: FORCE alone applies.
    let uow = RlsUnitOfWork::new(pool.clone(), RlsConfig::new()).unwrap();
    seed(&uow, &table).await;

    assert_eq!(
        ids_in(&uow, tenant("a"), all_ids(&table)).await.unwrap(),
        [1, 2]
    );
    // The plain unit of work binds nothing, so nothing matches.
    let plain = SqlxUnitOfWork::new(pool.clone());
    assert!(ids_in(&plain, tenant("a"), all_ids(&table))
        .await
        .unwrap()
        .is_empty());
    let count: i64 =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 0, "outside any unit of work the owner sees no row");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writes_into_another_tenant_are_refused() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the RLS proofs");
        return;
    };
    let table = fresh_table(&pool, "cross_writes", BypassAccess::None).await;
    let uow = RlsUnitOfWork::new(pool.clone(), RlsConfig::new().role(ROLE)).unwrap();
    seed(&uow, &table).await;

    // Inserting a row for another tenant fails the WITH CHECK.
    let err = exec_in(
        &uow,
        tenant("a"),
        format!("INSERT INTO {table} (id, tenant_id, body) VALUES (9, 'b', 'planted')"),
    )
    .await
    .unwrap_err();
    assert!(is_policy_violation(&err), "{err}");
    // So does moving one's own row into another tenant.
    let err = exec_in(
        &uow,
        tenant("a"),
        format!("UPDATE {table} SET tenant_id = 'b' WHERE id = 1"),
    )
    .await
    .unwrap_err();
    assert!(is_policy_violation(&err), "{err}");

    // An UPDATE and a DELETE without a predicate reach only the bound tenant.
    let touched = exec_in(&uow, tenant("a"), format!("UPDATE {table} SET body = 'x'"))
        .await
        .unwrap();
    assert_eq!(touched, 2);
    let deleted = exec_in(&uow, tenant("a"), format!("DELETE FROM {table}"))
        .await
        .unwrap();
    assert_eq!(deleted, 2);
    let left = ids_in(
        &uow,
        tenant("b"),
        format!("SELECT id FROM {table} WHERE body = 'v3'"),
    )
    .await
    .unwrap();
    assert_eq!(left, [3], "tenant b's row is untouched");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pooled_connection_carries_no_tenant_into_the_next_transaction() {
    // One connection, so every step below reuses it.
    let Some(pool) = pool_of(1).await else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the RLS proofs");
        return;
    };
    let table = fresh_table(&pool, "pooled_reuse", BypassAccess::None).await;
    let uow = RlsUnitOfWork::new(pool.clone(), RlsConfig::new().role(ROLE)).unwrap();
    seed(&uow, &table).await;
    assert_eq!(
        ids_in(&uow, tenant("a"), all_ids(&table)).await.unwrap(),
        [1, 2]
    );

    // After that transaction the setting and the role are gone…
    let row = sqlx::query(
        "SELECT coalesce(current_setting('app.tenant_id', true), '') AS t, \
                current_user::text AS who, session_user::text AS login",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.get::<String, _>("t"), "");
    assert_eq!(row.get::<String, _>("who"), row.get::<String, _>("login"));

    // …so the next transaction under the role, with nothing bound, sees nothing.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("SET LOCAL ROLE {ROLE}")))
        .execute(&mut *tx)
        .await
        .unwrap();
    let ids: Vec<i32> = sqlx::query_scalar(sqlx::AssertSqlSafe(all_ids(&table)))
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    assert!(ids.is_empty(), "a reused connection kept a tenant: {ids:?}");
    tx.rollback().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bypass_is_audited_first_and_grants_only_what_the_policy_says() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the RLS proofs");
        return;
    };
    let table = fresh_table(&pool, "bypass_read", BypassAccess::Read).await;
    let config = RlsConfig::new().role(ROLE);
    let seeder = RlsUnitOfWork::new(pool.clone(), config.clone()).unwrap();
    seed(&seeder, &table).await;

    // No sink: refused, and the work never runs.
    let ran = AtomicBool::new(false);
    let err = seeder
        .bypass("job:report", "nightly report", || async {
            ran.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await
        .unwrap_err();
    assert!(matches!(err.downcast_ref(), Some(RlsError::MissingAudit)));
    assert!(!ran.load(Ordering::SeqCst));

    // A sink that cannot record: the work never runs either.
    let down = Arc::new(MemorySink {
        fail: true,
        ..MemorySink::default()
    });
    let uow = RlsUnitOfWork::new(pool.clone(), config.clone())
        .unwrap()
        .with_bypass_audit(down);
    let result = uow
        .bypass("job:report", "nightly report", || async {
            ran.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await;
    assert!(result.is_err());
    assert!(!ran.load(Ordering::SeqCst));

    let sink = Arc::new(MemorySink::default());
    let uow = RlsUnitOfWork::new(pool.clone(), config)
        .unwrap()
        .with_bypass_audit(sink.clone());
    // A blank reason is refused before anything is recorded.
    let err = uow
        .bypass("job:report", "   ", || async { Ok(()) })
        .await
        .unwrap_err();
    assert!(matches!(err.downcast_ref(), Some(RlsError::EmptyReason)));
    assert!(sink.entries.lock().unwrap().is_empty());

    // A read across tenants, as the Read bypass policy allows, recorded once.
    let sql = all_ids(&table);
    let ids = uow
        .bypass("job:report", "nightly report", move || async move {
            tx_ids(sql).await
        })
        .await
        .unwrap();
    assert_eq!(ids, [1, 2, 3]);
    {
        let entries = sink.entries.lock().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].operation, "seiva.rls.bypass");
        assert_eq!(entries[0].actor, "job:report");
        assert!(entries[0]
            .details
            .iter()
            .any(|(k, v)| k == "reason" && v == "nightly report"));
    }

    // The policy grants reads only: a write under the bypass is still refused.
    let sql = format!("INSERT INTO {table} (id, tenant_id, body) VALUES (8, 'a', 'w')");
    let err = uow
        .bypass("job:report", "try a write", move || async move {
            tx_exec(sql).await
        })
        .await
        .unwrap_err();
    assert!(is_policy_violation(&err), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_marked_global_transaction_applies_the_bypass_policy() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the RLS proofs");
        return;
    };
    let read = fresh_table(&pool, "marked_read", BypassAccess::Read).await;
    let closed = fresh_table(&pool, "marked_closed", BypassAccess::None).await;
    let uow =
        RlsUnitOfWork::new(pool.clone(), RlsConfig::new().role(ROLE).mark_global(true)).unwrap();
    seed(&uow, &read).await;
    seed(&uow, &closed).await;

    assert_eq!(
        ids_in(&uow, Scope::Global, all_ids(&read)).await.unwrap(),
        [1, 2, 3]
    );
    // A table whose policy grants no bypass stays closed to it.
    assert!(ids_in(&uow, Scope::Global, all_ids(&closed))
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_table_left_without_its_policy_is_reported() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the RLS proofs");
        return;
    };
    let schema = setup(&pool).await;
    let protected = fresh_table(&pool, "gap_protected", BypassAccess::None).await;
    let open = format!("{schema}.gap_open");
    let enabled = format!("{schema}.gap_enabled");
    let empty = format!("{schema}.gap_no_policy");
    for t in [&open, &enabled, &empty] {
        exec(&pool, format!("DROP TABLE IF EXISTS {t}")).await;
        exec(&pool, format!("CREATE TABLE {t} (id int, tenant_id text)")).await;
    }
    exec(
        &pool,
        format!("ALTER TABLE {enabled} ENABLE ROW LEVEL SECURITY"),
    )
    .await;
    exec(
        &pool,
        format!("ALTER TABLE {empty} ENABLE ROW LEVEL SECURITY"),
    )
    .await;
    exec(
        &pool,
        format!("ALTER TABLE {empty} FORCE ROW LEVEL SECURITY"),
    )
    .await;

    let missing = format!("{schema}.gap_missing");
    let gaps = verify_tables(&pool, &[&protected, &open, &enabled, &empty, &missing])
        .await
        .unwrap();
    let problems: Vec<(&str, &RlsProblem)> = gaps
        .iter()
        .map(|g| (g.table.as_str(), &g.problem))
        .collect();
    assert_eq!(
        problems,
        [
            (open.as_str(), &RlsProblem::NotEnabled),
            (enabled.as_str(), &RlsProblem::NotForced),
            (empty.as_str(), &RlsProblem::NoPolicy),
            (missing.as_str(), &RlsProblem::Missing),
        ]
    );

    // The same three, found by column, on a pool whose search path is the schema.
    let dsn = dsn().unwrap();
    let scoped = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(
            PgConnectOptions::from_str(&dsn)
                .unwrap()
                .options([("search_path", schema.as_str())]),
        )
        .await
        .unwrap();
    let found = unprotected_tables(&scoped, "tenant_id").await.unwrap();
    let names: Vec<&str> = found.iter().map(|g| g.table.as_str()).collect();
    for t in [&open, &enabled, &empty] {
        assert!(names.contains(&t.as_str()), "{t} not reported in {names:?}");
    }
    assert!(!names.contains(&protected.as_str()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_login_that_bypasses_rls_is_refused() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the RLS proofs");
        return;
    };
    setup(&pool).await;
    let result = refuse_rls_bypassing_login(&pool).await;
    if !login_bypasses(&pool).await {
        result.expect("a login that respects RLS passes");
        eprintln!("note: run with a superuser DSN too, to cover the refusing branch");
        return;
    }
    assert!(matches!(result, Err(RlsError::BypassingLogin(_))));

    // The same login, confined to the role from the first statement, passes.
    let confined = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(
            PgConnectOptions::from_str(&dsn().unwrap())
                .unwrap()
                .options([("role", ROLE)]),
        )
        .await
        .unwrap();
    refuse_rls_bypassing_login(&confined)
        .await
        .expect("a confined connection passes");

    // And a role that bypasses RLS is refused as the confining role.
    exec(
        &pool,
        "DO $$ BEGIN \
           IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'seiva_rls_bypasser') THEN \
             CREATE ROLE seiva_rls_bypasser NOLOGIN BYPASSRLS; \
           END IF; \
         EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
         END $$",
    )
    .await;
    assert!(matches!(
        ensure_role(&pool, "seiva_rls_bypasser").await,
        Err(RlsError::RoleBypassesRls(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ensure_role_refuses_a_name_it_would_interpolate() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the RLS proofs");
        return;
    };
    assert!(matches!(
        ensure_role(&pool, "x; DROP ROLE postgres").await,
        Err(RlsError::InvalidName(_))
    ));
}
