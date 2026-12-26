//! Live proof of the chained audit log (ADR 0043) against PostgreSQL: the
//! database chains every entry, the Rust verifier agrees with it, every role
//! is refused a change, a change made behind the triggers' back is found at
//! the entry it touched, and concurrent writers do not fork a chain.
//!
//! Needs `SEIVA_SQLX_TEST_DSN` (a superuser, as in CI); skips without it. Each
//! test writes under a tenant of its own, so the tests share the table.

#![cfg(feature = "sqlx")]

use seiva::persistence::sqlx::{
    chained_audit_migrations, connect, SqlxAuditChain, SqlxChainedAuditSink, SqlxConfig,
};
use seiva_core::ports::{
    audit_canonical, verify_chain, AuditBreak, AuditChainLog, AuditEntry, AuditSink, AUDIT_GENESIS,
};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

async fn pool() -> Option<sqlx::PgPool> {
    let dsn = std::env::var("SEIVA_SQLX_TEST_DSN").ok()?;
    let pool = connect(&SqlxConfig { dsn, pool_max: 16 })
        .await
        .expect("connect to the sqlx test database");
    const MIGRATE_LOCK: i64 = 0x5345_4956_4153_514c; // "SEIVASQL", as live_sqlx.rs
    let mut tx = pool.begin().await.expect("begin the DDL transaction");
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(MIGRATE_LOCK)
        .execute(&mut *tx)
        .await
        .expect("take the DDL lock");
    for stmt in chained_audit_migrations() {
        sqlx::query(sqlx::AssertSqlSafe(stmt))
            .execute(&mut *tx)
            .await
            .expect("DDL applies");
    }
    tx.commit().await.expect("commit the DDL");
    Some(pool)
}

/// A tenant no other test (or earlier run) has written under.
fn fresh_tenant(name: &str) -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{name}-{nanos}-{}", N.fetch_add(1, Ordering::Relaxed))
}

fn entry(tenant: &str, n: u32) -> AuditEntry {
    AuditEntry::new("alice", "POST /v1/users", "201")
        .in_tenant(Some(tenant))
        .on_object(Some(format!("u{n}")))
        .with_request_id(Some(format!("req-{n}")))
        .with_detail("role", "member")
        .with_detail("name", "Conceição")
}

/// Runs `sql` with the triggers off for this transaction (a superuser's
/// `session_replication_role`): the tampering the chain must reveal.
async fn behind_the_back(pool: &sqlx::PgPool, sql: &'static str, tenant: &str) {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(sql)
        .bind(tenant)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_database_chains_entries_and_rust_agrees() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the chained audit proof");
        return;
    };
    let sink = SqlxChainedAuditSink::new(pool.clone());
    let log = SqlxAuditChain::new(pool.clone());
    let t = fresh_tenant("chain");
    for n in 1..=5 {
        sink.record(&entry(&t, n)).await.unwrap();
    }
    // A global entry and another tenant's do not join this chain.
    sink.record(&AuditEntry::new("root", "POST /v1/tenants", "201"))
        .await
        .unwrap();
    sink.record(&entry(&fresh_tenant("other"), 1))
        .await
        .unwrap();

    let rows = log.chain(Some(&t), 0, 100).await.unwrap();
    assert_eq!(
        rows.iter().map(|r| r.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5]
    );
    assert_eq!(rows[0].prev_hash, AUDIT_GENESIS);
    for pair in rows.windows(2) {
        assert_eq!(pair[1].prev_hash, pair[0].entry_hash);
    }
    // The SQL hash is the Rust one, byte for byte.
    for r in &rows {
        let ours = sha256(&audit_canonical(
            &r.prev_hash,
            r.seq,
            r.id,
            r.at_ms,
            &r.entry,
        ));
        assert_eq!(ours, r.entry_hash, "entry {}", r.seq);
    }
    assert_eq!(rows[2].entry.details.len(), 2);

    let v = verify_chain(&log, Some(&t), sha256).await.unwrap();
    assert!(v.is_whole());
    assert_eq!((v.entries, v.head), (5, rows[4].entry_hash));

    // Pages: after a seq, at most a limit.
    let page = log.chain(Some(&t), 2, 2).await.unwrap();
    assert_eq!(page.iter().map(|r| r.seq).collect::<Vec<_>>(), vec![3, 4]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_role_changes_an_entry_not_even_the_owner() {
    let Some(pool) = pool().await else {
        return;
    };
    let sink = SqlxChainedAuditSink::new(pool.clone());
    let t = fresh_tenant("refuse");
    sink.record(&entry(&t, 1)).await.unwrap();
    for sql in [
        "UPDATE seiva_audit_chain SET outcome = '403' WHERE tenant = $1",
        "DELETE FROM seiva_audit_chain WHERE tenant = $1",
    ] {
        let err = sqlx::query(sql).bind(&t).execute(&pool).await.unwrap_err();
        assert!(err.to_string().contains("append-only"), "{sql}: {err}");
    }
    let err = sqlx::query("TRUNCATE seiva_audit_chain")
        .execute(&pool)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("append-only"), "{err}");

    // A writer cannot choose its place or its hash: the trigger overwrites them.
    sqlx::query(
        "INSERT INTO seiva_audit_chain (actor, tenant, operation, outcome, seq, at_ms, prev_hash, entry_hash) \
         VALUES ('mallory', $1, 'op', '200', 99, 1, '\\x0101010101010101010101010101010101010101010101010101010101010101', \
                 '\\x0202020202020202020202020202020202020202020202020202020202020202')",
    )
    .bind(&t)
    .execute(&pool)
    .await
    .unwrap();
    let log = SqlxAuditChain::new(pool.clone());
    let rows = log.chain(Some(&t), 0, 10).await.unwrap();
    assert_eq!(rows[1].seq, 2);
    assert_eq!(rows[1].prev_hash, rows[0].entry_hash);
    assert!(rows[1].at_ms > 1);
    assert!(verify_chain(&log, Some(&t), sha256)
        .await
        .unwrap()
        .is_whole());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tampering_behind_the_triggers_is_found_where_it_happened() {
    let Some(pool) = pool().await else {
        return;
    };
    let sink = SqlxChainedAuditSink::new(pool.clone());
    let log = SqlxAuditChain::new(pool.clone());

    let edited = fresh_tenant("edited");
    for n in 1..=4 {
        sink.record(&entry(&edited, n)).await.unwrap();
    }
    behind_the_back(
        &pool,
        "UPDATE seiva_audit_chain SET details = details || '{\"role\": \"admin\"}' WHERE tenant = $1 AND seq = 3",
        &edited,
    )
    .await;
    let v = verify_chain(&log, Some(&edited), sha256).await.unwrap();
    assert_eq!(v.broken, Some((3, AuditBreak::Edited)));
    assert_eq!(v.entries, 2);

    let removed = fresh_tenant("removed");
    for n in 1..=4 {
        sink.record(&entry(&removed, n)).await.unwrap();
    }
    behind_the_back(
        &pool,
        "DELETE FROM seiva_audit_chain WHERE tenant = $1 AND seq = 2",
        &removed,
    )
    .await;
    let v = verify_chain(&log, Some(&removed), sha256).await.unwrap();
    assert_eq!(v.broken, Some((3, AuditBreak::Missing)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_writers_do_not_fork_a_chain() {
    let Some(pool) = pool().await else {
        return;
    };
    let sink = Arc::new(SqlxChainedAuditSink::new(pool.clone()));
    let t = fresh_tenant("race");
    let mut tasks = Vec::new();
    for w in 0..8u32 {
        let sink = Arc::clone(&sink);
        let t = t.clone();
        tasks.push(tokio::spawn(async move {
            for n in 0..10u32 {
                sink.record(&entry(&t, w * 100 + n)).await.unwrap();
            }
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    let log = SqlxAuditChain::new(pool.clone());
    let v = verify_chain(&log, Some(&t), sha256).await.unwrap();
    assert!(v.is_whole(), "{v:?}");
    assert_eq!(v.entries, 80);
}
