//! Live proofs of the outbox relay (ADR 0021). Gated on `SEIVA_SQLX_TEST_DSN`. Each test
//! has a schema of its own, because a relay takes every event of its table.

#![cfg(feature = "sqlx")]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use seiva::events::{EventSubscriber, RelayPolicy, SubscriberRegistry};
use seiva::messaging::CloudEvent;
use seiva::persistence::sqlx::{
    idempotency_migrations, outbox_migrations, with_current_tx, SqlxOutboxPublisher,
    SqlxOutboxRelay, SqlxUnitOfWork,
};
use seiva_core::ports::{EventPublisher, PortResult, Scope, UnitOfWork};
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, PgPool};

async fn pool(schema: &'static str) -> Option<PgPool> {
    let Ok(dsn) = std::env::var("SEIVA_SQLX_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SQLX_TEST_DSN to run the outbox relay proofs");
        return None;
    };
    let pool = PgPoolOptions::new()
        .max_connections(16)
        .after_connect(move |connection, _| {
            Box::pin(async move {
                let path = format!("SET search_path TO {schema}");
                sqlx::query(AssertSqlSafe(path)).execute(connection).await?;
                Ok(())
            })
        })
        .connect(&dsn)
        .await
        .unwrap();
    let reset = [
        format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
        format!("CREATE SCHEMA {schema}"),
        "CREATE TABLE effect (event text NOT NULL)".to_owned(),
    ];
    for sql in reset
        .into_iter()
        .chain(outbox_migrations())
        .chain(outbox_migrations())
        .chain(idempotency_migrations())
    {
        sqlx::query(AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .unwrap();
    }
    Some(pool)
}

/// Writes the event id through the ambient transaction, then fails `failures` times.
struct Writes {
    failures: AtomicUsize,
}

#[async_trait]
impl EventSubscriber for Writes {
    fn subscriber_id(&self) -> &str {
        "writes"
    }

    async fn handle(&self, event: &CloudEvent) -> PortResult<()> {
        let id = event.data["n"].to_string();
        with_current_tx(move |tx| {
            Box::pin(async move {
                sqlx::query("INSERT INTO effect VALUES ($1)")
                    .bind(id)
                    .execute(&mut **tx)
                    .await?;
                Ok(())
            })
        })
        .await?;
        tokio::time::sleep(Duration::from_millis(2)).await;
        let left = self.failures.load(Ordering::SeqCst);
        if left == 0 {
            return Ok(());
        }
        self.failures.store(left - 1, Ordering::SeqCst);
        Err("the subscriber failed".into())
    }
}

fn relay(pool: &PgPool, failures: usize) -> SqlxOutboxRelay {
    let mut registry = SubscriberRegistry::new();
    let failures = AtomicUsize::new(failures);
    registry.register("test.happened", Arc::new(Writes { failures }));
    let policy = RelayPolicy {
        max_attempts: 3,
        // Longer than any test: `make_due` ends the wait, so no test depends on the clock.
        backoff_base_ms: 60_000,
        ..RelayPolicy::default()
    };
    SqlxOutboxRelay::new(pool.clone(), "test", registry, policy)
}

async fn make_due(pool: &PgPool) {
    sqlx::query("UPDATE seiva_outbox SET next_attempt_at = now()")
        .execute(pool)
        .await
        .unwrap();
}

async fn publish(pool: &PgPool, topic: &str, payloads: &[String]) {
    SqlxUnitOfWork::new(pool.clone())
        .transaction(Scope::Global, || async {
            for payload in payloads {
                SqlxOutboxPublisher
                    .publish(topic, payload.as_bytes())
                    .await?;
            }
            Ok(())
        })
        .await
        .unwrap();
}

async fn effects(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT event FROM effect ORDER BY event::int")
        .fetch_all(pool)
        .await
        .unwrap()
}

fn numbered(range: std::ops::Range<usize>) -> Vec<String> {
    range.map(|n| format!("{{\"n\":{n}}}")).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replicas_share_the_events_and_each_takes_effect_once() {
    let Some(pool) = pool("relay_replicas").await else {
        return;
    };
    publish(&pool, "test.happened", &numbered(0..200)).await;
    publish(&pool, "nobody.listens", &numbered(0..1)).await;
    let replicas: Vec<_> = (0..4)
        .map(|_| {
            let relay = relay(&pool, 0);
            tokio::spawn(async move {
                let mut total = 0;
                loop {
                    match relay.pass().await.unwrap() {
                        0 => return total,
                        n => total += n,
                    }
                }
            })
        })
        .collect();
    let mut shares = Vec::new();
    for replica in replicas {
        shares.push(replica.await.unwrap());
    }
    assert_eq!(shares.iter().sum::<u64>(), 201);
    assert!(
        shares.iter().all(|n| *n > 0),
        "one did all the work: {shares:?}"
    );
    let expected: Vec<_> = (0..200).map(|n| n.to_string()).collect();
    assert_eq!(effects(&pool).await, expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_event_that_commits_late_is_not_stepped_over() {
    let Some(pool) = pool("relay_late").await else {
        return;
    };
    let mut slow = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO seiva_outbox (topic, payload) VALUES ('test.happened', $1)")
        .bind(b"{\"n\":1}".as_slice())
        .execute(&mut *slow)
        .await
        .unwrap();
    publish(&pool, "test.happened", &numbered(2..3)).await;
    let relay = relay(&pool, 0);
    assert_eq!(relay.pass().await.unwrap(), 1);
    slow.commit().await.unwrap();
    assert_eq!(relay.pass().await.unwrap(), 1);
    assert_eq!(effects(&pool).await, ["1", "2"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failure_undoes_the_effect_waits_and_lets_others_through() {
    let Some(pool) = pool("relay_retry").await else {
        return;
    };
    publish(&pool, "test.happened", &numbered(1..3)).await;
    let relay = relay(&pool, 1);
    assert_eq!(
        relay.pass().await.unwrap(),
        2,
        "the first fails, the second runs"
    );
    assert_eq!(effects(&pool).await, ["2"], "the failed effect was undone");
    assert_eq!(relay.pass().await.unwrap(), 0, "it is not due yet");
    make_due(&pool).await;
    assert_eq!(relay.pass().await.unwrap(), 1);
    assert_eq!(effects(&pool).await, ["1", "2"]);
    assert!(relay.dead(10).await.unwrap().is_empty());
    assert_eq!(
        relay
            .purge_delivered(Duration::from_secs(60))
            .await
            .unwrap(),
        0
    );
    assert_eq!(relay.purge_delivered(Duration::ZERO).await.unwrap(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_event_out_of_attempts_is_kept_and_can_be_replayed() {
    let Some(pool) = pool("relay_dead").await else {
        return;
    };
    publish(&pool, "test.happened", &numbered(7..8)).await;
    publish(&pool, "test.happened", &["not json".to_owned()]).await;
    let relay = relay(&pool, 3);
    for _ in 0..3 {
        assert_eq!(relay.pass().await.unwrap(), 2);
        make_due(&pool).await;
    }
    assert_eq!(relay.pass().await.unwrap(), 0, "both are out of attempts");
    let dead = relay.dead(10).await.unwrap();
    assert_eq!(dead.len(), 2);
    assert_eq!(
        (dead[0].attempts, dead[0].error.as_str()),
        (3, "the subscriber failed")
    );
    assert!(dead[1].error.contains("not JSON"), "{:?}", dead[1]);
    assert!(effects(&pool).await.is_empty());
    assert!(relay.replay_dead(dead[0].id).await.unwrap());
    assert!(!relay.replay_dead(dead[0].id).await.unwrap());
    assert_eq!(relay.pass().await.unwrap(), 1);
    assert_eq!(effects(&pool).await, ["7"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_event_another_replica_holds_is_skipped_and_not_waited_for() {
    let Some(pool) = pool("relay_skip").await else {
        return;
    };
    publish(&pool, "test.happened", &numbered(1..3)).await;
    let mut other = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM seiva_outbox ORDER BY id LIMIT 1 FOR UPDATE")
        .execute(&mut *other)
        .await
        .unwrap();
    let relay = relay(&pool, 0);
    let pass = tokio::time::timeout(Duration::from_secs(5), relay.pass()).await;
    assert_eq!(pass.expect("it waited for the lock").unwrap(), 1);
    assert_eq!(effects(&pool).await, ["2"]);
    other.rollback().await.unwrap();
}

/// Panics as subscribers do: on the `unwrap` of a statement that failed.
struct Panics;

#[async_trait]
impl EventSubscriber for Panics {
    fn subscriber_id(&self) -> &str {
        "panics"
    }

    async fn handle(&self, _event: &CloudEvent) -> PortResult<()> {
        with_current_tx(|tx| {
            Box::pin(async move {
                sqlx::query("INSERT INTO effect VALUES ('99')")
                    .execute(&mut **tx)
                    .await?;
                sqlx::query("SELECT 1 / 0").execute(&mut **tx).await?;
                Ok(())
            })
        })
        .await
        .unwrap();
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_subscriber_that_panics_uses_up_its_attempts_and_lets_others_through() {
    let Some(pool) = pool("relay_panic").await else {
        return;
    };
    publish(&pool, "test.panics", &numbered(1..2)).await;
    publish(&pool, "test.happened", &numbered(2..3)).await;
    let mut registry = SubscriberRegistry::new();
    registry.register("test.panics", Arc::new(Panics));
    let failures = AtomicUsize::new(0);
    registry.register("test.happened", Arc::new(Writes { failures }));
    let policy = RelayPolicy {
        max_attempts: 2,
        backoff_base_ms: 60_000,
        ..RelayPolicy::default()
    };
    let relay = SqlxOutboxRelay::new(pool.clone(), "test", registry, policy);
    assert_eq!(relay.pass().await.unwrap(), 2);
    assert_eq!(
        effects(&pool).await,
        ["2"],
        "the effect of the one that panicked was undone, and the next event was delivered"
    );
    make_due(&pool).await;
    assert_eq!(relay.pass().await.unwrap(), 1);
    make_due(&pool).await;
    assert_eq!(relay.pass().await.unwrap(), 0, "it is out of attempts");
    let dead = relay.dead(10).await.unwrap();
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].attempts, 2);
    assert!(
        dead[0].error.contains("`panics` panicked") && dead[0].error.contains("division by zero"),
        "the reason is kept: {}",
        dead[0].error
    );
}
