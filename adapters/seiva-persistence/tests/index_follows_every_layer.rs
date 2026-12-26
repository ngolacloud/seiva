//! One index subscriber, fed by the outbox of each layer (ADR 0062, decision 5). Gated on
//! `SEIVA_SEAORM_TEST_DSN`, whose server has to have pgvector, and `SEIVA_DORM_TEST_DSN`.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use seiva::ai_gateway::Caller;
use seiva::events::SubscriberRegistry;
use seiva::identity::Principal;
use seiva::llm::testing::HashEmbedder;
use seiva::messaging::CloudEvent;
use seiva::rag::{
    Access, Document, DocumentSource, IndexSubscriber, Ingestor, Provenance, Retriever, VectorIndex,
};
use seiva_core::ports::{EventPublisher, PortResult, Scope, UnitOfWork};

const TOPIC: &str = "articles.changed.v1";

/// The module's rows. What is under test is the way from the outbox to the index.
#[derive(Clone, Default)]
struct Articles(Arc<Mutex<HashMap<String, String>>>);

#[async_trait]
impl DocumentSource for Articles {
    fn changed(&self, event: &CloudEvent) -> PortResult<Vec<String>> {
        let id = event.data["id"].as_str().ok_or("the event has no id")?;
        Ok(vec![id.to_owned()])
    }

    async fn load(&self, id: &str) -> PortResult<Option<Document>> {
        let text = self.0.lock().expect("the rows").get(id).cloned();
        Ok(text.map(|text| Document {
            id: id.into(),
            title: None,
            text,
            access: Access {
                tenant: Some("acme".into()),
                requires: None,
            },
            source: Provenance {
                uri: format!("articles/{id}"),
                writer: "articles".into(),
            },
        }))
    }
}

/// Changes an article through `uow` and `events`, lets `relay` deliver, and searches.
async fn the_index_follows<U, E, D, Fut>(
    uow: &U,
    events: &E,
    index: Arc<dyn VectorIndex>,
    mut deliver: D,
) where
    U: UnitOfWork,
    E: EventPublisher,
    D: FnMut(SubscriberRegistry) -> Fut,
    Fut: Future<Output = ()>,
{
    let articles = Articles::default();
    let embedder = Arc::new(HashEmbedder::new(8));
    let ingestor = Ingestor::new(embedder.clone(), "hash-8", index.clone());
    let subscriber = IndexSubscriber::new("articles-index", ingestor, articles.clone());
    let mut registry = SubscriberRegistry::new();
    registry.register(TOPIC, Arc::new(subscriber));
    let search = Retriever::new(embedder, "hash-8", index);

    for body in [Some("a cup"), Some("a saucer"), None] {
        {
            let mut rows = articles.0.lock().expect("the rows");
            match body {
                Some(body) => rows.insert("a".into(), body.into()),
                None => rows.remove("a"),
            };
        }
        uow.transaction(Scope::Global, || async {
            events.publish(TOPIC, br#"{"id":"a"}"#).await
        })
        .await
        .expect("the event is published");
        deliver(registry.clone()).await;

        for (tenant, expected) in [("acme", body), ("zeta", None)] {
            let who = Principal::in_tenant("ana", tenant, Vec::<String>::new());
            let hits = search.search(&Caller::new(who), "a cup", 5).await;
            let found: Vec<String> = hits
                .expect("a search")
                .into_iter()
                .map(|hit| hit.chunk.text)
                .collect();
            assert_eq!(found, Vec::from_iter(expected), "{tenant}");
        }
    }
}

#[cfg(feature = "seaorm")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn seaorm_feeds_an_index_in_its_own_database() {
    use sea_orm::sqlx::{self, postgres::PgPoolOptions, AssertSqlSafe};
    use sea_orm::SqlxPostgresConnector;
    use seiva::events::RelayPolicy;
    use seiva::persistence::sqlx::pgvector::{PgVectorConfig, PgVectorIndex};
    use seiva_persistence::seaorm::{
        idempotency_migrations, outbox_migrations, outbox_relay, pg_pool, SeaOrmOutboxPublisher,
        SeaOrmUnitOfWork,
    };

    let Ok(dsn) = std::env::var("SEIVA_SEAORM_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SEAORM_TEST_DSN to run the index over SeaORM");
        return;
    };
    // A schema of its own: a relay takes every event of its table.
    let pool = PgPoolOptions::new()
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query("SET search_path TO svc_index, public")
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect(&dsn)
        .await
        .expect("connect");
    let reset = [
        "CREATE EXTENSION IF NOT EXISTS vector SCHEMA public".to_owned(),
        "DROP SCHEMA IF EXISTS svc_index CASCADE".to_owned(),
        "CREATE SCHEMA svc_index".to_owned(),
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
    let connection = SqlxPostgresConnector::from_sqlx_postgres_pool(pool);
    let vectors = pg_pool(&connection).expect("a PostgreSQL connection");
    let index = PgVectorIndex::new(vectors.clone(), PgVectorConfig::new(8).expect("a width"));
    index.migrate().await.expect("the index table");

    the_index_follows(
        &SeaOrmUnitOfWork::new(connection.clone()),
        &SeaOrmOutboxPublisher,
        Arc::new(index),
        |registry| {
            let relay = outbox_relay(&connection, "articles", registry, RelayPolicy::default());
            async move {
                let relay = relay.expect("a PostgreSQL connection");
                assert_eq!(relay.pass().await.expect("a pass"), 1);
                let dead = relay.dead(1).await.expect("read the events set aside");
                assert!(dead.is_empty(), "{dead:?}");
            }
        },
    )
    .await;
}

#[cfg(feature = "dorm")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dorm_feeds_the_same_index_subscriber() {
    use seiva::events::{InMemoryDeadLetters, RelayPolicy};
    use seiva::rag::InMemoryIndex;
    use seiva_core::ports::BoxError;
    use seiva_persistence::dorm::relay::{drain_in_process_exclusive, DormOutboxReader};
    use seiva_persistence::dorm::{
        connect, idempotency_migrations, scoped_session, DormConfig, DormIdempotencyStore,
        DormOutboxPublisher, DormUnitOfWork,
    };

    let Ok(dsn) = std::env::var("SEIVA_DORM_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_DORM_TEST_DSN to run the index over DORM");
        return;
    };
    let database = || {
        connect(&DormConfig {
            dsn: dsn.clone(),
            replicas: vec![],
            read_only: false,
            schema: None,
            pool_max: 4,
            cursor_key: b"index-subscriber".to_vec(),
        })
        .expect("connect to the DORM test database")
    };
    let uow = DormUnitOfWork::new(database());
    let clean = format!("DELETE FROM dorm_outbox WHERE topic = '{TOPIC}'");
    let ddl: Vec<String> = dorm_outbox::migrations()
        .into_iter()
        .chain(idempotency_migrations())
        .chain([clean])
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

    let relay = Arc::new(database());
    the_index_follows(
        &uow,
        &DormOutboxPublisher,
        Arc::new(InMemoryIndex::new()),
        |registry| {
            let relay = relay.clone();
            async move {
                let dead = InMemoryDeadLetters::new();
                let reader = DormOutboxReader::new("articles-index", TOPIC);
                let settled = scoped_session(
                    Scope::Global,
                    relay,
                    drain_in_process_exclusive(
                        &reader,
                        &registry,
                        &DormIdempotencyStore,
                        RelayPolicy::default(),
                        &dead,
                    ),
                )
                .await
                .expect("a pass");
                assert_eq!(settled, 1);
                assert!(dead.is_empty(), "{:?}", dead.captured());
            }
        },
    )
    .await;
}
