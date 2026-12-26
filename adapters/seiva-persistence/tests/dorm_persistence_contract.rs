//! DORM under the suite every data layer runs (ADR 0062). Gated on
//! `SEIVA_DORM_TEST_DSN`.

#![cfg(feature = "dorm")]

use std::sync::Arc;

use seiva_core::ports::{BoxError, Scope, UnitOfWork};
use seiva_core::testing::persistence;
use seiva_persistence::dorm::{
    audit_migrations, connect, idempotency_migrations, DormAuditLog, DormAuditSink, DormConfig,
    DormIdempotencyStore, DormOutboxPublisher, DormUnitOfWork,
};

#[tokio::test]
async fn dorm_keeps_the_persistence_contract() {
    let Ok(dsn) = std::env::var("SEIVA_DORM_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_DORM_TEST_DSN to run the persistence contract");
        return;
    };
    let database = || {
        connect(&DormConfig {
            dsn: dsn.clone(),
            replicas: vec![],
            read_only: false,
            schema: None,
            pool_max: 4,
            cursor_key: b"persistence-contract".to_vec(),
        })
        .expect("connect to the DORM test database")
    };
    let uow = Arc::new(DormUnitOfWork::new(database()));
    let ddl: Vec<String> = dorm_outbox::migrations()
        .into_iter()
        .chain(idempotency_migrations())
        .chain(audit_migrations())
        .collect();
    uow.transaction(Scope::Global, || async {
        for sql in &ddl {
            dorm_core::db::execute(sql, &[])
                .await
                .map_err(|e| Box::new(e) as BoxError)?;
        }
        Ok(())
    })
    .await
    .expect("DDL applies");

    let published = |topic: String| {
        let uow = Arc::clone(&uow);
        async move {
            uow.transaction(Scope::Global, || async move {
                let rows = dorm_core::db::sql(
                    "SELECT count(*) FROM dorm_outbox WHERE topic = $1",
                    &[dorm_core::value::Value::Text(topic)],
                )
                .await
                .map_err(|e| Box::new(e) as BoxError)?;
                rows[0]
                    .try_get::<i64>(0)
                    .map_err(|e| Box::new(e) as BoxError)
            })
            .await
            .expect("count the outbox")
        }
    };
    let run = run();
    persistence::transactions(
        &*uow,
        &DormIdempotencyStore,
        &DormOutboxPublisher,
        published,
        &run,
    )
    .await;
    persistence::idempotency(&*uow, &DormIdempotencyStore, &run).await;
    let (sink, log) = (
        DormAuditSink::new(database()),
        DormAuditLog::new(database()),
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
