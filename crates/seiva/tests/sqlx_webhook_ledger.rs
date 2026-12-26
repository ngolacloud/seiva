//! Live proofs of the PostgreSQL webhook ledger (ADR 0033). Gated on
//! `SEIVA_SQLX_TEST_DSN`, like the other live tests of this crate. That the deliveries go
//! out over HTTPS is proved in `apps/webhook-delivery-service`.

#![cfg(all(feature = "sqlx", feature = "webhook-delivery"))]

use std::collections::HashSet;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use seiva::events::{dispatch, SubscriberRegistry};
use seiva::messaging::CloudEvent;
use seiva::persistence::sqlx::{
    delivery_migrations, idempotency_migrations, SqlxDeliveryLedger, SqlxIdempotencyStore,
    SqlxUnitOfWork,
};
use seiva::webhooks::delivery::{
    delivery_id, ClaimToken, DeliveryId, DeliveryLedger, DeliveryStatus, DeliverySubscriber,
    DeliveryUpdate, InMemorySubscriptions, LedgerError, NewDelivery, Subscription,
};
use seiva_core::ports::{BoxError, Scope, UnitOfWork};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;

const LEASE: Duration = Duration::from_secs(30);

/// A schema of the test alone: a claim takes what is due in the whole table.
async fn pool(schema: &'static str) -> Option<PgPool> {
    let Ok(dsn) = std::env::var("SEIVA_SQLX_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the webhook ledger proofs");
        return None;
    };
    let options = PgConnectOptions::from_str(&dsn)
        .unwrap()
        .options([("search_path", schema)]);
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await
        .unwrap();
    let reset = [
        format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
        format!("CREATE SCHEMA {schema}"),
    ];
    // Twice: the DDL has to be repeatable.
    for sql in reset
        .into_iter()
        .chain(idempotency_migrations())
        .chain(delivery_migrations())
        .chain(delivery_migrations())
    {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .unwrap();
    }
    Some(pool)
}

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn owed(id: &str, scope: Option<Scope>) -> NewDelivery {
    NewDelivery {
        id: DeliveryId::new(id),
        subscription: "sub_1".to_owned(),
        event_id: format!("evt-{id}"),
        endpoint: "https://webhook.test/ingest".to_owned(),
        payload: b"\x00{}\xff".to_vec(),
        scope,
    }
}

async fn enqueue(pool: &PgPool, deliveries: Vec<NewDelivery>) {
    let ledger = SqlxDeliveryLedger::new(pool.clone());
    SqlxUnitOfWork::new(pool.clone())
        .transaction(Scope::Global, || async {
            for delivery in deliveries {
                ledger.enqueue(delivery).await?;
            }
            Ok(())
        })
        .await
        .unwrap();
}

fn outcome(status: DeliveryStatus, next_attempt_at: SystemTime) -> DeliveryUpdate {
    DeliveryUpdate {
        status,
        attempt: 1,
        next_attempt_at,
        last_http_status: Some(503),
        last_response_excerpt: Some("busy".to_owned()),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delivery_is_owed_only_if_the_event_is_consumed() {
    let Some(pool) = pool("webhook_atomic").await else {
        return;
    };
    let ledger = SqlxDeliveryLedger::new(pool.clone());
    let uow = SqlxUnitOfWork::new(pool.clone());
    let inbox = SqlxIdempotencyStore::new(pool.clone());
    let mut subscriptions = InMemorySubscriptions::new();
    subscriptions.register(
        "order.placed",
        Subscription {
            id: "sub_1".to_owned(),
            endpoint: "https://webhook.test/ingest".to_owned(),
            scope: Scope::tenant("acme").unwrap(),
        },
    );
    let mut registry = SubscriberRegistry::new();
    let subscriber = DeliverySubscriber::new("webhooks", ledger.clone(), subscriptions);
    registry.register("order.placed", Arc::new(subscriber));
    let event = CloudEvent::new(
        "evt-1",
        "/shop/orders",
        "order.placed",
        serde_json::json!({ "order": 7 }),
    );
    let id = delivery_id("sub_1", "evt-1");

    let failed = uow
        .transaction(Scope::Global, || async {
            dispatch(&event, &registry, &inbox).await?;
            Err::<(), BoxError>("the change fails after the dispatch".into())
        })
        .await;
    assert!(failed.is_err());
    assert!(ledger.get(&id).await.unwrap().is_none());

    // The inbox mark went with it, so the same event is still to be consumed. The second
    // round is a redelivery.
    for _ in 0..2 {
        uow.transaction(Scope::Global, || async {
            dispatch(&event, &registry, &inbox).await
        })
        .await
        .unwrap();
        let row = ledger.get(&id).await.unwrap().expect("the owed row");
        assert_eq!(row.status, DeliveryStatus::Pending);
        assert_eq!(row.scope, Scope::tenant("acme").unwrap());
        assert_eq!((row.attempt, row.claim), (0, ClaimToken::UNCLAIMED));
    }
    let due = ledger.claim_due(SystemTime::now(), 10, LEASE).await;
    assert_eq!(due.unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delivery_comes_back_whole_and_a_replay_changes_nothing() {
    let Some(pool) = pool("webhook_whole").await else {
        return;
    };
    let ledger = SqlxDeliveryLedger::new(pool.clone());
    let acme = Scope::tenant("acme");
    enqueue(
        &pool,
        vec![
            owed("a", acme),
            owed("b", Some(Scope::Global)),
            owed("b", Scope::tenant("zeta")),
        ],
    )
    .await;

    let a = ledger.get(&DeliveryId::new("a")).await.unwrap().unwrap();
    assert_eq!(a.payload, b"\x00{}\xff");
    assert_eq!(
        (a.subscription.as_str(), a.event_id.as_str()),
        ("sub_1", "evt-a")
    );
    assert_eq!(a.endpoint, "https://webhook.test/ingest");
    assert_eq!(a.next_attempt_at, UNIX_EPOCH);
    let b = ledger.get(&DeliveryId::new("b")).await.unwrap().unwrap();
    assert_eq!(b.scope, Scope::Global, "the first enqueue stands");

    // Neither without a tenant nor outside a transaction.
    assert_eq!(
        ledger.enqueue(owed("c", None)).await,
        Err(LedgerError::MissingScope)
    );
    let outside = ledger.enqueue(owed("c", Some(Scope::Global))).await;
    assert!(
        matches!(outside, Err(LedgerError::Backend(_))),
        "{outside:?}"
    );
    assert!(ledger.get(&DeliveryId::new("c")).await.unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replicas_never_hold_the_same_delivery() {
    let Some(pool) = pool("webhook_replicas").await else {
        return;
    };
    let ledger = SqlxDeliveryLedger::new(pool.clone());
    let all = (0..60).map(|n| owed(&format!("d{n}"), Some(Scope::Global)));
    enqueue(&pool, all.collect()).await;

    // A row that another transaction holds is skipped, not waited for.
    let mut other = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM seiva_webhook_deliveries WHERE id = 'd0' FOR UPDATE")
        .execute(&mut *other)
        .await
        .unwrap();
    let replicas: Vec<_> = (0..6)
        .map(|_| {
            let ledger = ledger.clone();
            tokio::spawn(async move { ledger.claim_due(at(1), 10, LEASE).await.unwrap() })
        })
        .collect();
    let mut held = Vec::new();
    for replica in replicas {
        let claimed = tokio::time::timeout(Duration::from_secs(10), replica).await;
        let claimed = claimed.expect("a claim does not wait").unwrap();
        assert!(claimed.len() <= 10);
        held.extend(claimed.into_iter().map(|row| row.id.as_str().to_owned()));
    }
    other.rollback().await.unwrap();
    // Replicas that race may leave some behind for the next pass, but take none twice.
    held.extend(
        ledger
            .claim_due(at(1), 100, LEASE)
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id.as_str().to_owned()),
    );
    assert_eq!(held.len(), 60);
    assert_eq!(held.iter().collect::<HashSet<_>>().len(), 60);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_write_from_a_lost_claim_changes_nothing() {
    let Some(pool) = pool("webhook_fence").await else {
        return;
    };
    let ledger = SqlxDeliveryLedger::new(pool.clone());
    let id = DeliveryId::new("a");
    enqueue(&pool, vec![owed("a", Scope::tenant("acme"))]).await;
    let claim = |now| {
        let ledger = ledger.clone();
        async move {
            let rows = ledger.claim_due(now, 10, LEASE).await.unwrap();
            rows.first().map(|row| row.claim)
        }
    };

    let lost = claim(at(1)).await.expect("due");
    assert_eq!(claim(at(30)).await, None, "the lease still holds");
    let current = claim(at(31)).await.expect("the lease lapsed");
    assert!(current > lost);

    let release = outcome(DeliveryStatus::Pending, UNIX_EPOCH);
    let late = ledger.record(&id, lost, release.clone()).await;
    assert_eq!(late, Err(LedgerError::Fenced));
    let row = ledger.get(&id).await.unwrap().unwrap();
    assert_eq!((row.status, row.claim), (DeliveryStatus::InFlight, current));

    // The holder reschedules it, and it is due then and not before.
    let retry = outcome(DeliveryStatus::Pending, at(100));
    ledger.record(&id, current, retry).await.unwrap();
    let row = ledger.get(&id).await.unwrap().unwrap();
    assert_eq!((row.attempt, row.last_http_status), (1, Some(503)));
    assert_eq!(row.last_response_excerpt.as_deref(), Some("busy"));
    assert_eq!(claim(at(99)).await, None);
    let last = claim(at(100)).await.expect("due again");

    let done = outcome(DeliveryStatus::Delivered, at(100));
    ledger.record(&id, last, done).await.unwrap();
    let again = ledger.record(&id, last, release.clone()).await;
    assert_eq!(again, Err(LedgerError::Fenced), "one write for one claim");
    assert_eq!(
        claim(at(10_000)).await,
        None,
        "a delivered row is never due"
    );

    let unknown = ledger.record(&DeliveryId::new("z"), last, release).await;
    assert_eq!(unknown, Err(LedgerError::NotFound));
}
