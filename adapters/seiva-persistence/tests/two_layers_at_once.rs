//! Two services of one system, each with its own data layer and its own database (ADR
//! 0062): orders runs on SeaORM, inventory on sqlx, and an event is all they share.
//! Gated on `SEIVA_SEAORM_TEST_DSN`; the two databases are two schemas of it.

#![cfg(feature = "seaorm")]

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use sea_orm::sqlx::{self, postgres::PgPoolOptions, AssertSqlSafe, PgPool};
use sea_orm::{ConnectionTrait, DatabaseConnection, SqlxPostgresConnector};
use seiva::events::{EventSubscriber, RelayPolicy, SubscriberRegistry};
use seiva::messaging::CloudEvent;
use seiva::persistence::sqlx::{SqlxIdempotencyStore, SqlxUnitOfWork};
use seiva_core::ports::{
    BoxError, EventPublisher, IdempotencyOutcome, IdempotencyStore, PortResult, Scope, UnitOfWork,
};
use seiva_persistence::seaorm::{
    idempotency_migrations, outbox_migrations, outbox_relay, with_current_tx,
    SeaOrmOutboxPublisher, SeaOrmUnitOfWork,
};

/// A use case, as an `application` layer writes it: over the ports, naming no data layer.
async fn place_order<U: UnitOfWork, E: EventPublisher>(
    uow: &U,
    events: &E,
    save: impl Future<Output = PortResult<()>> + Send,
) -> PortResult<()> {
    uow.transaction(Scope::Global, || async {
        save.await?;
        events
            .publish("orders.placed.v1", br#"{"sku":"cup","units":2}"#)
            .await
    })
    .await
}

/// Inventory: reacts in its own database, through sqlx, once per event.
struct Reserve {
    pool: PgPool,
}

#[async_trait]
impl EventSubscriber for Reserve {
    fn subscriber_id(&self) -> &str {
        "inventory"
    }

    async fn handle(&self, event: &CloudEvent) -> PortResult<()> {
        let units = event.data["units"].as_i64().ok_or("no units")?;
        let inbox = SqlxIdempotencyStore::new(self.pool.clone());
        SqlxUnitOfWork::new(self.pool.clone())
            .transaction(Scope::Global, || async {
                let day = Duration::from_secs(86_400);
                let seen = inbox.begin(&event.id, "reserve", day).await?;
                if seen != IdempotencyOutcome::Fresh {
                    return Ok(());
                }
                seiva::persistence::sqlx::with_current_tx(move |tx| {
                    Box::pin(async move {
                        sqlx::query("UPDATE stock SET units = units - $1")
                            .bind(units)
                            .execute(&mut **tx)
                            .await?;
                        Ok(())
                    })
                })
                .await?;
                inbox.finish(&event.id, b"done").await
            })
            .await
    }
}

async fn database(dsn: &str, schema: &'static str, tables: &[&str]) -> PgPool {
    let pool = PgPoolOptions::new()
        .after_connect(move |connection, _| {
            Box::pin(async move {
                sqlx::query(AssertSqlSafe(format!("SET search_path TO {schema}")))
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect(dsn)
        .await
        .expect("connect");
    let reset = [
        format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
        format!("CREATE SCHEMA {schema}"),
    ];
    for sql in reset
        .into_iter()
        .chain(tables.iter().map(|&sql| sql.to_owned()))
        .chain(idempotency_migrations())
    {
        sqlx::query(AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .expect("DDL applies");
    }
    pool
}

async fn save_order() -> PortResult<()> {
    with_current_tx(|txn| {
        Box::pin(async move {
            txn.execute_unprepared("INSERT INTO orders (sku) VALUES ('cup')")
                .await
                .map(|_| ())
                .map_err(|e| Box::new(e) as BoxError)
        })
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seaorm_service_and_a_sqlx_service_cooperate_through_an_event() {
    let Ok(dsn) = std::env::var("SEIVA_SEAORM_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SEAORM_TEST_DSN to run two data layers at once");
        return;
    };
    let old_outbox = "CREATE TABLE seiva_outbox (id bigserial PRIMARY KEY, topic text NOT NULL, \
         payload bytea NOT NULL, occurred_at timestamptz NOT NULL DEFAULT now(), \
         forwarded_at timestamptz)";
    let orders_pool = database(
        &dsn,
        "svc_orders",
        // The outbox as an older version made it: the migration has to bring it up to date.
        &["CREATE TABLE orders (sku text)", old_outbox],
    )
    .await;
    let inventory = database(
        &dsn,
        "svc_inventory",
        &[
            "CREATE TABLE stock (units bigint NOT NULL)",
            "INSERT INTO stock VALUES (10)",
        ],
    )
    .await;
    let orders: DatabaseConnection =
        SqlxPostgresConnector::from_sqlx_postgres_pool(orders_pool.clone());
    for sql in outbox_migrations() {
        orders.execute_unprepared(&sql).await.expect("DDL applies");
    }

    let uow = SeaOrmUnitOfWork::new(orders.clone());
    place_order(&uow, &SeaOrmOutboxPublisher, save_order())
        .await
        .expect("the order is placed");
    let refused = place_order(&uow, &SeaOrmOutboxPublisher, async {
        save_order().await?;
        Err("out of credit".into())
    })
    .await;
    assert!(refused.is_err());

    let mut registry = SubscriberRegistry::new();
    let reserve = Reserve {
        pool: inventory.clone(),
    };
    registry.register("orders.placed.v1", Arc::new(reserve));
    let relay = outbox_relay(&orders, "orders", registry, RelayPolicy::default())
        .expect("a PostgreSQL connection");
    assert_eq!(
        relay.pass().await.expect("a pass"),
        1,
        "one order, one event"
    );
    assert_eq!(relay.pass().await.expect("a pass"), 0, "delivered once");

    let placed: i64 = sqlx::query_scalar("SELECT count(*) FROM orders")
        .fetch_one(&orders_pool)
        .await
        .expect("count");
    let left: i64 = sqlx::query_scalar("SELECT units FROM stock")
        .fetch_one(&inventory)
        .await
        .expect("read");
    assert_eq!((placed, left), (1, 8));
}
