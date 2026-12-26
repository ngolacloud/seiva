//! `seiva::persistence::sqlx` under the suite every data layer runs (ADR 0062). Gated on
//! `SEIVA_SQLX_TEST_DSN`.

#![cfg(feature = "sqlx")]

use seiva::persistence::sqlx::{
    audit_migrations, idempotency_migrations, outbox_migrations, SqlxAuditLog, SqlxAuditSink,
    SqlxIdempotencyStore, SqlxOutboxPublisher, SqlxUnitOfWork,
};
use seiva_core::testing::persistence;
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, PgPool};

/// A schema of its own: `purge_expired` and the outbox count take the whole table.
const SCHEMA: &str = "seiva_persistence_contract";

async fn pool() -> Option<PgPool> {
    let Ok(dsn) = std::env::var("SEIVA_SQLX_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the persistence contract");
        return None;
    };
    let pool = PgPoolOptions::new()
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query(AssertSqlSafe(format!("SET search_path TO {SCHEMA}")))
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect(&dsn)
        .await
        .expect("connect to the sqlx test database");
    let reset = [
        format!("DROP SCHEMA IF EXISTS {SCHEMA} CASCADE"),
        format!("CREATE SCHEMA {SCHEMA}"),
    ];
    for sql in reset
        .into_iter()
        .chain(outbox_migrations())
        .chain(idempotency_migrations())
        .chain(audit_migrations())
    {
        sqlx::query(AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .expect("DDL applies");
    }
    Some(pool)
}

#[tokio::test]
async fn sqlx_keeps_the_persistence_contract() {
    let Some(pool) = pool().await else { return };
    let uow = SqlxUnitOfWork::new(pool.clone());
    let store = SqlxIdempotencyStore::new(pool.clone());
    let published = |topic: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar("SELECT count(*) FROM seiva_outbox WHERE topic = $1")
                .bind(topic)
                .fetch_one(&pool)
                .await
                .expect("count the outbox")
        }
    };
    persistence::transactions(&uow, &store, &SqlxOutboxPublisher, published, "tx").await;
    persistence::idempotency(&uow, &store, "idem").await;
    let (sink, log) = (SqlxAuditSink::new(pool.clone()), SqlxAuditLog::new(pool));
    persistence::audit(&sink, &log, "audit").await;
}
