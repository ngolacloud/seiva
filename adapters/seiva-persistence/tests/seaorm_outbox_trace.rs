//! Live proof that a trace crosses the outbox (ADR 0027): the subscriber runs in the trace of
//! the request that published the event through SeaORM. Gated on `SEIVA_SEAORM_TEST_DSN`.

#![cfg(feature = "seaorm")]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use opentelemetry::global;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use sea_orm::sqlx::postgres::PgPoolOptions;
use sea_orm::sqlx::{self, AssertSqlSafe, PgPool};
use sea_orm::{DatabaseConnection, SqlxPostgresConnector};
use seiva::events::{EventSubscriber, RelayPolicy, SubscriberRegistry};
use seiva::messaging::CloudEvent;
use seiva::observability::trace_context::{set_parent, TraceContext};
use seiva::persistence::sqlx::SqlxOutboxRelay;
use seiva_core::ports::{EventPublisher, PortResult, Scope, UnitOfWork};
use seiva_persistence::seaorm::{
    idempotency_migrations, outbox_migrations, outbox_relay, SeaOrmOutboxPublisher,
    SeaOrmUnitOfWork,
};
use tracing::subscriber::DefaultGuard;
use tracing::Instrument;
use tracing_subscriber::prelude::*;

const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

/// The outbox as version 0.6 made it.
const OLD_OUTBOX: &str = "CREATE TABLE seiva_outbox (id bigserial PRIMARY KEY, \
    topic text NOT NULL, payload bytea NOT NULL, \
    occurred_at timestamptz NOT NULL DEFAULT now(), forwarded_at timestamptz, \
    attempts integer NOT NULL DEFAULT 0, next_attempt_at timestamptz, \
    last_error text, dead_at timestamptz)";

/// Keeps the trace context each event arrives with.
#[derive(Default)]
struct Seen(Mutex<Vec<TraceContext>>);

#[async_trait]
impl EventSubscriber for Seen {
    fn subscriber_id(&self) -> &str {
        "seen"
    }

    async fn handle(&self, event: &CloudEvent) -> PortResult<()> {
        self.0.lock().unwrap().push(TraceContext {
            traceparent: event.traceparent.clone(),
            tracestate: event.tracestate.clone(),
        });
        Ok(())
    }
}

/// One connection, so a statement it prepared before a migration is met again after it.
async fn pool(schema: &'static str) -> Option<PgPool> {
    let Ok(dsn) = std::env::var("SEIVA_SEAORM_TEST_DSN") else {
        eprintln!("skipping: set SEIVA_SEAORM_TEST_DSN to run the outbox trace proofs");
        return None;
    };
    let pool = PgPoolOptions::new()
        .max_connections(1)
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
    ];
    run(&pool, reset.into_iter().chain(idempotency_migrations())).await;
    Some(pool)
}

async fn run(pool: &PgPool, statements: impl IntoIterator<Item = String>) {
    for sql in statements {
        sqlx::query(AssertSqlSafe(sql)).execute(pool).await.unwrap();
    }
}

struct Traced {
    exporter: InMemorySpanExporter,
    _provider: SdkTracerProvider,
    _guard: DefaultGuard,
}

/// A real tracer for this thread, which keeps the spans it would export.
fn traced() -> Traced {
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    global::set_text_map_propagator(TraceContextPropagator::new());
    let layer = tracing_opentelemetry::layer().with_tracer(provider.tracer("outbox-trace"));
    let guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(layer));
    Traced {
        exporter,
        _provider: provider,
        _guard: guard,
    }
}

impl Traced {
    fn spans(&self, name: &str) -> Vec<SpanData> {
        let spans = self.exporter.get_finished_spans().unwrap();
        spans.into_iter().filter(|s| s.name == name).collect()
    }
}

/// Publishes one event inside the span of a request that belongs to [`TRACE`].
async fn publish_in_a_request(db: &DatabaseConnection) {
    let span = tracing::info_span!("request");
    set_parent(
        &span,
        &TraceContext {
            traceparent: Some(format!("00-{TRACE}-00f067aa0ba902b7-01")),
            tracestate: Some("vendor=1".to_owned()),
        },
    );
    publish(db).instrument(span).await;
}

async fn publish(db: &DatabaseConnection) {
    SeaOrmUnitOfWork::new(db.clone())
        .transaction(Scope::Global, || async {
            SeaOrmOutboxPublisher.publish("test.happened", b"{}").await
        })
        .await
        .unwrap();
}

fn relay(db: &DatabaseConnection, seen: &Arc<Seen>) -> SqlxOutboxRelay {
    let mut registry = SubscriberRegistry::new();
    registry.register("test.happened", Arc::<Seen>::clone(seen));
    outbox_relay(db, "test", registry, RelayPolicy::default()).unwrap()
}

#[tokio::test]
async fn the_subscriber_runs_in_the_trace_of_the_request_that_published() {
    let Some(pool) = pool("seaorm_trace_new").await else {
        return;
    };
    run(&pool, outbox_migrations()).await;
    let db = SqlxPostgresConnector::from_sqlx_postgres_pool(pool.clone());
    let (traced, seen) = (traced(), Arc::new(Seen::default()));

    publish_in_a_request(&db).await;
    assert_eq!(relay(&db, &seen).pass().await.unwrap(), 1);

    let (request, handling) = (
        traced.spans("request"),
        traced.spans("seiva.event.dispatch"),
    );
    assert_eq!((request.len(), handling.len()), (1, 1));
    assert_eq!(handling[0].span_context.trace_id().to_string(), TRACE);
    assert_eq!(
        handling[0].parent_span_id,
        request[0].span_context.span_id()
    );
    assert_eq!(
        seen.0.lock().unwrap()[0].tracestate.as_deref(),
        Some("vendor=1")
    );
}

#[tokio::test]
async fn an_event_published_outside_any_trace_is_delivered() {
    let Some(pool) = pool("seaorm_trace_none").await else {
        return;
    };
    run(&pool, outbox_migrations()).await;
    let db = SqlxPostgresConnector::from_sqlx_postgres_pool(pool.clone());
    let (traced, seen) = (traced(), Arc::new(Seen::default()));

    publish(&db).await;
    assert_eq!(relay(&db, &seen).pass().await.unwrap(), 1);

    assert_eq!(*seen.0.lock().unwrap(), [TraceContext::default()]);
    assert_eq!(traced.spans("seiva.event.dispatch").len(), 1);
}

#[tokio::test]
async fn an_outbox_of_an_older_version_works_and_keeps_traces_once_migrated() {
    let Some(pool) = pool("seaorm_trace_old").await else {
        return;
    };
    run(&pool, [OLD_OUTBOX.to_owned()]).await;
    let db = SqlxPostgresConnector::from_sqlx_postgres_pool(pool.clone());
    let (_traced, seen) = (traced(), Arc::new(Seen::default()));
    let relay = relay(&db, &seen);

    publish_in_a_request(&db).await;
    publish_in_a_request(&db).await;
    assert_eq!(
        relay.pass().await.unwrap(),
        2,
        "delivered, without the trace"
    );

    // The migration runs while the service is up, over events that still wait.
    publish_in_a_request(&db).await;
    run(&pool, outbox_migrations()).await;
    publish_in_a_request(&db).await;
    assert_eq!(relay.pass().await.unwrap(), 2);

    let seen = seen.0.lock().unwrap();
    let traced: Vec<bool> = seen.iter().map(|t| !t.is_empty()).collect();
    assert_eq!(traced, [false, false, false, true]);
}
