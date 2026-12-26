//! SeaORM under the suite every data layer runs (ADR 0062). Gated on
//! `SEIVA_SEAORM_TEST_DSN`.

#![cfg(feature = "seaorm")]

use sea_orm::{ConnectionTrait, DatabaseBackend, Statement, Value};
use seiva_core::testing::persistence;
use seiva_persistence::seaorm::{
    audit_migrations, connect, idempotency_migrations, outbox_migrations, SeaOrmAuditLog,
    SeaOrmAuditSink, SeaOrmConfig, SeaOrmIdempotencyStore, SeaOrmOutboxPublisher, SeaOrmUnitOfWork,
};

#[tokio::test]
async fn seaorm_keeps_the_persistence_contract() {
    let Ok(dsn) = std::env::var("SEIVA_SEAORM_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SEAORM_TEST_DSN to run the persistence contract");
        return;
    };
    let conn = connect(&SeaOrmConfig { dsn, pool_max: 4 })
        .await
        .expect("connect to the SeaORM test database");
    for sql in outbox_migrations()
        .into_iter()
        .chain(idempotency_migrations())
        .chain(audit_migrations())
    {
        conn.execute_unprepared(&sql).await.expect("DDL applies");
    }
    let uow = SeaOrmUnitOfWork::new(conn.clone());
    let store = SeaOrmIdempotencyStore::new(conn.clone());
    let published = |topic: String| {
        let conn = conn.clone();
        async move {
            conn.query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT count(*) FROM seiva_outbox WHERE topic = $1",
                vec![Value::String(Some(topic))],
            ))
            .await
            .expect("count the outbox")
            .expect("one row")
            .try_get_by_index::<i64>(0)
            .expect("a count")
        }
    };
    let run = run();
    persistence::transactions(&uow, &store, &SeaOrmOutboxPublisher, published, &run).await;
    persistence::idempotency(&uow, &store, &run).await;
    let (sink, log) = (
        SeaOrmAuditSink::new(conn.clone()),
        SeaOrmAuditLog::new(conn),
    );
    persistence::audit(&sink, &log, &run).await;
}

/// The tables are shared with the other tests and outlive them, so the keys may not be.
fn run() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970");
    format!("run-{}", now.as_nanos())
}
