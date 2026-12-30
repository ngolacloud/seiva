//! Live: an index in pgvector that follows the outbox of a sqlx service (ADR 0062), with
//! several replicas and a model that fails. Gated on `SEIVA_PGVECTOR_TEST_DSN`.

#![cfg(all(feature = "sqlx", feature = "rag", feature = "testing"))]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use seiva::events::{RelayPolicy, SubscriberRegistry};
use seiva::llm::testing::HashEmbedder;
use seiva::llm::{Embedder, Embeddings, LlmError};
use seiva::messaging::CloudEvent;
use seiva::persistence::sqlx::pgvector::{AnnIndex, PgVectorConfig, PgVectorIndex};
use seiva::persistence::sqlx::{
    idempotency_migrations, outbox_migrations, with_current_tx, SqlxOutboxPublisher,
    SqlxOutboxRelay, SqlxUnitOfWork,
};
use seiva::rag::{Access, Document, DocumentSource, IndexSubscriber, Ingestor, Provenance};
use seiva_core::ports::{EventPublisher, PortResult, Scope, UnitOfWork};
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, PgPool};
use tokio::sync::Notify;

struct Articles(PgPool);

#[async_trait]
impl DocumentSource for Articles {
    fn changed(&self, event: &CloudEvent) -> PortResult<Vec<String>> {
        let id = event.data["id"].as_str().ok_or("the event has no id")?;
        Ok(vec![id.to_owned()])
    }

    async fn load(&self, id: &str) -> PortResult<Option<Document>> {
        let text: Option<String> = sqlx::query_scalar("SELECT body FROM articles WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.0)
            .await?;
        Ok(text.map(|text| Document {
            id: id.into(),
            title: None,
            text,
            access: Access::default(),
            source: Provenance {
                uri: format!("articles/{id}"),
                writer: "articles".into(),
            },
        }))
    }
}

/// Fails its first `failures` calls, and answers for the text `old` when `finish_old` says so.
#[derive(Default)]
struct Model {
    failures: AtomicIsize,
    busy_with_old: Notify,
    finish_old: Notify,
}

#[async_trait]
impl Embedder for Model {
    async fn embed(&self, model: &str, inputs: &[String]) -> Result<Embeddings, LlmError> {
        if self.failures.fetch_sub(1, Ordering::SeqCst) > 0 {
            return Err(LlmError::status(503, "the model is down"));
        }
        if inputs == ["old"] {
            self.busy_with_old.notify_one();
            self.finish_old.notified().await;
        }
        HashEmbedder::new(8).embed(model, inputs).await
    }
}

async fn database(schema: &'static str) -> Option<PgPool> {
    let Ok(dsn) = std::env::var("SEIVA_PGVECTOR_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_PGVECTOR_TEST_DSN to run the index subscriber proofs");
        return None;
    };
    let pool = PgPoolOptions::new()
        .max_connections(20)
        .after_connect(move |connection, _| {
            Box::pin(async move {
                // `public` too: the extension is one for the whole database.
                let path = format!("SET search_path TO {schema}, public");
                sqlx::query(AssertSqlSafe(path)).execute(connection).await?;
                Ok(())
            })
        })
        .connect(&dsn)
        .await
        .expect("connect");
    let reset = [
        "DO $$ BEGIN PERFORM pg_advisory_xact_lock(62); \
         CREATE EXTENSION IF NOT EXISTS vector SCHEMA public; END $$"
            .to_owned(),
        format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
        format!("CREATE SCHEMA {schema}"),
        "CREATE TABLE articles (id text PRIMARY KEY, body text NOT NULL)".to_owned(),
    ];
    for sql in reset
        .into_iter()
        .chain(outbox_migrations())
        .chain(idempotency_migrations())
    {
        sqlx::query(AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .expect("DDL applies");
    }
    Some(pool)
}

/// A write use case: the row and its event, in one transaction. `None` deletes.
async fn write(pool: &PgPool, id: &str, body: Option<String>) {
    let row = id.to_owned();
    SqlxUnitOfWork::new(pool.clone())
        .transaction(Scope::Global, || async move {
            let event = serde_json::json!({ "id": row }).to_string();
            with_current_tx(move |tx| {
                Box::pin(async move {
                    match body {
                        Some(body) => sqlx::query(
                            "INSERT INTO articles VALUES ($1, $2) \
                             ON CONFLICT (id) DO UPDATE SET body = excluded.body",
                        )
                        .bind(row)
                        .bind(body),
                        None => sqlx::query("DELETE FROM articles WHERE id = $1").bind(row),
                    }
                    .execute(&mut **tx)
                    .await?;
                    Ok(())
                })
            })
            .await?;
            SqlxOutboxPublisher
                .publish("articles.changed.v1", event.as_bytes())
                .await
        })
        .await
        .expect("the article is written");
}

async fn relay(pool: &PgPool, model: Arc<Model>) -> SqlxOutboxRelay {
    let config = PgVectorConfig::new(8)
        .and_then(|config| config.with_ann(AnnIndex::Exact))
        .expect("a valid configuration");
    let index = PgVectorIndex::new(pool.clone(), config);
    index.migrate().await.expect("the index table");
    let ingestor = Ingestor::new(model, "hash-8", Arc::new(index));
    let index = IndexSubscriber::new("articles-index", ingestor, Articles(pool.clone()));
    let mut registry = SubscriberRegistry::new();
    registry.register("articles.changed.v1", Arc::new(index));
    let policy = RelayPolicy {
        // One event a pass, or a retry this soon could be part of the same one.
        batch: 1,
        backoff_base_ms: 1,
        ..RelayPolicy::default()
    };
    SqlxOutboxRelay::new(pool.clone(), "articles", registry, policy)
}

async fn drain(relay: SqlxOutboxRelay, pool: PgPool) {
    loop {
        let tried = relay.pass().await.expect("a pass");
        let left: i64 =
            sqlx::query_scalar("SELECT count(*) FROM seiva_outbox WHERE forwarded_at IS NULL")
                .fetch_one(&pool)
                .await
                .expect("count");
        if left == 0 {
            return;
        }
        if tried == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

async fn table(pool: &PgPool, sql: &'static str) -> BTreeMap<String, String> {
    let rows: Vec<(String, String)> = sqlx::query_as(sql)
        .fetch_all(pool)
        .await
        .expect("read the table");
    rows.into_iter().collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replicas_end_with_the_index_equal_to_the_table() {
    let Some(pool) = database("index_replicas").await else {
        return;
    };
    // Four replicas deliver while three documents keep changing.
    let model = Arc::new(Model::default());
    model.failures.store(4, Ordering::SeqCst);
    let mut replicas = Vec::new();
    for _ in 0..4 {
        let relay = relay(&pool, model.clone()).await;
        replicas.push((relay, pool.clone()));
    }
    write(&pool, "a", Some("the first version".into())).await;
    let workers: Vec<_> = replicas
        .iter()
        .cloned()
        .map(|(relay, pool)| tokio::spawn(drain(relay, pool)))
        .collect();
    for version in 0..60 {
        for id in ["a", "b", "c"] {
            let words = "word ".repeat(1 + (version * 7) % 5);
            write(&pool, id, Some(format!("{words}{id} {version}"))).await;
        }
    }
    write(&pool, "c", None).await;
    for worker in workers {
        worker.await.expect("a replica");
    }
    // A replica stops when it finds nothing pending; the last changes may be later.
    let (relay, _) = replicas.remove(0);
    drain(relay.clone(), pool.clone()).await;

    let dead = relay.dead(10).await.expect("read the events set aside");
    assert!(dead.is_empty(), "{dead:?}");
    let rows = table(&pool, "SELECT id, body FROM articles").await;
    let index = table(&pool, "SELECT document, body FROM seiva_rag_chunks").await;
    assert_eq!(rows.len(), 2);
    assert_eq!(index, rows);
}

#[tokio::test]
async fn a_model_that_is_down_delays_the_index_and_loses_nothing() {
    let Some(pool) = database("index_outage").await else {
        return;
    };
    let model = Arc::new(Model::default());
    model.failures.store(2, Ordering::SeqCst);
    let relay = relay(&pool, model).await;
    write(&pool, "a", Some("a cup".into())).await;
    assert_eq!(relay.pass().await.expect("a pass"), 1);
    let indexed = "SELECT document, body FROM seiva_rag_chunks";
    assert!(table(&pool, indexed).await.is_empty());
    drain(relay, pool.clone()).await;
    assert_eq!(table(&pool, indexed).await["a"], "a cup");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replica_slow_on_the_old_text_does_not_have_the_last_word() {
    let Some(pool) = database("index_slow").await else {
        return;
    };
    let model = Arc::new(Model::default());
    let (slow, fast) = (
        relay(&pool, model.clone()).await,
        relay(&pool, model.clone()).await,
    );
    write(&pool, "a", Some("old".into())).await;
    let slow = tokio::spawn(async move { slow.pass().await.expect("a pass") });
    model.busy_with_old.notified().await;

    write(&pool, "a", Some("new".into())).await;
    assert_eq!(fast.pass().await.expect("a pass"), 1);
    let indexed = "SELECT document, body FROM seiva_rag_chunks";
    assert_eq!(table(&pool, indexed).await["a"], "new");

    model.finish_old.notify_one();
    assert!(slow.await.expect("the slow replica") >= 1);
    assert_eq!(table(&pool, indexed).await["a"], "new");
}
