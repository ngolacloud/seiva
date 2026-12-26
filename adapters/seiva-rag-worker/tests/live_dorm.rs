//! G8 end to end against a real Postgres + pgvector (ADR 0048): a DORM
//! `#[derive(Model, Rag)]` model is indexed by DORM's `run_once` with embeddings
//! that go through a real in-process AI gateway (budget, masking, audit) via
//! [`LlmEmbedder`], then searched through [`DormRagIndex`] by `seiva::rag`'s
//! `Retriever` as different readers.
//!
//! Reads `SEIVA_RAG_WORKER_TEST_DSN` (a DORM/tokio-postgres DSN, e.g.
//! `host=localhost port=5432 user=postgres password=postgres dbname=seiva::rag`) and
//! skips without it. One test function: DORM's pool is process-global and bound to
//! the runtime that opened it, and the outbox is shared by every RAG model.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use dorm_core::db;
use dorm_core::model::Model;
use dorm_core::value::Value;
use dorm_derive::Model;
use dorm_migrations::ddl::{self, Backend};
use dorm_rag::worker::{run_once, WorkerConfig};
use dorm_rag::Rag;
use seiva::ai_gateway::{BudgetScope, Caller, Gateway, InMemoryBudget};
use seiva::identity::Principal;
use seiva::llm::testing::HashEmbedder;
use seiva::llm::{Embedder, Embeddings, LlmError, Residency, Route, RouteKind, Router};
use seiva::rag::{cosine, Hit, RagError, Retriever, VectorIndex};
use seiva_core::testing::{FixedClock, RecordingAuditSink};
use seiva_rag_worker::{DormIndexConfig, DormRagIndex, LlmEmbedder};

const DSN_ENV: &str = "SEIVA_RAG_WORKER_TEST_DSN";
const DIM: u32 = 64;
const NIF: &str = "5417123456";
const QUERY: &str = "email webmail palavra-passe recusa";

#[derive(Model, Rag, Debug, Clone)]
#[model(table = "g8_tickets", tenant_scoped)]
#[rag(
    fields = ["title", "body"],
    template = "{title}\n\n{body}",
    embedder = "docs-embed",
    metadata = ["tenant", "needs"]
)]
#[allow(dead_code)]
struct Ticket {
    #[field(primary_key)]
    id: i64,
    #[field(column_type = "text")]
    tenant: String,
    title: String,
    body: String,
    needs: Option<String>,
    author: Option<String>,
}

#[derive(Model, Rag, Debug, Clone)]
#[model(table = "g8_notes")]
#[rag(fields = ["body"], template = "{body}", embedder = "docs-embed")]
#[allow(dead_code)]
struct Note {
    #[field(primary_key)]
    id: i64,
    body: String,
}

/// The embedding provider behind the gateway: [`HashEmbedder`]'s vectors, and a
/// record of every text it was sent.
#[derive(Clone, Default)]
struct Provider {
    seen: Arc<Mutex<Vec<String>>>,
}

impl Provider {
    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

#[async_trait]
impl Embedder for Provider {
    async fn embed(&self, model: &str, inputs: &[String]) -> Result<Embeddings, LlmError> {
        self.seen.lock().unwrap().extend(inputs.iter().cloned());
        HashEmbedder::new(DIM as usize).embed(model, inputs).await
    }
}

fn gateway(provider: &Provider, audit: &RecordingAuditSink) -> Gateway {
    let route = |name: &str| {
        Route::new(name, Residency::InCountry)
            .with_kind(RouteKind::Embedding)
            .requires("llm.embed")
            .upstream("local", "hash-64")
    };
    let router = Router::builder()
        .embedder("local", Arc::new(provider.clone()), Residency::InCountry)
        .route(route("docs-embed"))
        .route(route("docs-embed-v2"))
        .build()
        .expect("router");
    Gateway::builder(router)
        .budget(Arc::new(
            InMemoryBudget::new(
                Arc::new(FixedClock::at_unix_secs(0)),
                Duration::from_secs(86_400),
            )
            .per(BudgetScope::Principal, 100_000_000),
        ))
        .audit(Arc::new(audit.clone()))
        .build()
        .expect("gateway")
}

async fn insert_ticket(
    tenant: &str,
    title: &str,
    body: &str,
    needs: Option<&str>,
    author: Option<&str>,
) -> i64 {
    let opt = |v: Option<&str>| v.map_or(Value::Null, |s| Value::Text(s.into()));
    db::fetch(
        "INSERT INTO g8_tickets (tenant, title, body, needs, author) VALUES ($1, $2, $3, $4, $5) \
         RETURNING id",
        &[
            Value::Text(tenant.into()),
            Value::Text(title.into()),
            Value::Text(body.into()),
            opt(needs),
            opt(author),
        ],
    )
    .await
    .expect("insert ticket")[0]
        .try_get::<i64>(0)
        .expect("id")
}

async fn scalar(sql: &str) -> i64 {
    db::fetch(sql, &[]).await.expect(sql)[0]
        .try_get::<i64>(0)
        .expect("i64")
}

/// Drain the outbox with `embedder`; returns (upserts, deletes, failed).
async fn drain(embedder: &LlmEmbedder) -> (u64, u64, u64) {
    let cfg = WorkerConfig {
        max_attempts: 50,
        ..WorkerConfig::default()
    };
    let (mut up, mut del, mut failed) = (0, 0, 0);
    loop {
        let s = run_once(embedder, &cfg).await.expect("run_once");
        up += s.upserts;
        del += s.deletes;
        failed += s.failed;
        if s.processed == 0 {
            return (up, del, failed);
        }
    }
}

fn reader(subject: &str, tenant: Option<&str>, permissions: &[&str]) -> Caller {
    let perms: Vec<String> = permissions.iter().map(|p| (*p).to_owned()).collect();
    Caller::new(match tenant {
        Some(t) => Principal::in_tenant(subject, t, perms),
        None => Principal::new(subject, perms),
    })
}

fn documents(hits: &[Hit]) -> Vec<String> {
    hits.iter().map(|h| h.chunk.document.clone()).collect()
}

/// [`HashEmbedder`]'s vector of `text`: what the provider gives for it.
async fn hash(text: &str) -> Vec<f32> {
    HashEmbedder::new(DIM as usize)
        .embed("x", &[text.to_owned()])
        .await
        .expect("hash")
        .vectors
        .remove(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dorm_model_indexed_through_the_gateway_is_searched_with_the_readers_filter() {
    let Ok(dsn) = std::env::var(DSN_ENV) else {
        eprintln!("skipped: set {DSN_ENV} to a Postgres + pgvector (>= 0.8) database");
        return;
    };
    std::env::set_var(db::DSN_ENV, &dsn);

    // ---- Schema: the model tables, then DORM's RAG objects sized to DIM. ----
    db::run_ddl("DROP TABLE IF EXISTS g8_tickets, g8_notes CASCADE")
        .await
        .expect("drop models");
    db::run_ddl("DROP TABLE IF EXISTS dorm_rag_g8_tickets, dorm_rag_g8_notes CASCADE")
        .await
        .expect("drop shadows");
    db::run_ddl(&ddl::schema_for(&[Ticket::meta(), Note::meta()]).expect("ddl"))
        .await
        .expect("model tables");
    db::run_ddl(
        &dorm_rag::migrations::up_for_registered(DIM, Backend::Postgres)
            .expect("rag ddl")
            .join(";\n"),
    )
    .await
    .expect("rag up");
    db::run("TRUNCATE dorm_rag_outbox", &[])
        .await
        .expect("truncate outbox");

    // ---- The gateway, and DORM's embedder over one of its routes. ----
    let provider = Provider::default();
    let audit = RecordingAuditSink::new();
    let gw = gateway(&provider, &audit);
    let indexer = reader("rag-indexer", None, &["llm.embed"]);
    let gw_embedder: Arc<dyn Embedder> = Arc::new(gw.embedder(indexer.clone()));
    let bridge = LlmEmbedder::new(gw_embedder.clone(), "docs-embed", DIM)
        .expect("bridge")
        .pin_upstream("local/hash-64");

    // ---- Rows. 150 of tenant zeta are nearer the query than any of acme's. ----
    let email = insert_ticket(
        "acme",
        "Não consigo aceder ao email",
        &format!("o webmail recusa a palavra-passe do NIF {NIF}"),
        None,
        Some("ana"),
    )
    .await;
    let hr = insert_ticket(
        "acme",
        "Email do RH em baixo",
        "o webmail do RH recusa a palavra-passe",
        Some("docs.hr"),
        Some("rh-bot"),
    )
    .await;
    let invoice = insert_ticket(
        "acme",
        "Fatura em duplicado",
        "cobrado duas vezes no cartão",
        None,
        Some("ana"),
    )
    .await;
    let orphan = insert_ticket("acme", "Email", "webmail palavra-passe recusa", None, None).await;
    for i in 0..150 {
        insert_ticket(
            "zeta",
            "email webmail",
            &format!("palavra-passe recusa {i}"),
            None,
            Some("zeta-ops"),
        )
        .await;
    }
    db::run(
        "INSERT INTO g8_notes (body) VALUES ('manual do webmail: recuperar a palavra-passe')",
        &[],
    )
    .await
    .expect("note");

    // ---- Index: DORM's run_once, embedding through the gateway. ----
    let (upserts, _, failed) = drain(&bridge).await;
    assert_eq!((upserts, failed), (155, 0), "every row indexed once");
    let embed_audits = audit
        .entries()
        .iter()
        .filter(|e| e.operation == "llm.embed")
        .count();
    assert_eq!(embed_audits, 155, "one audited gateway call per record");
    let seen = provider.seen();
    assert!(
        !seen.iter().any(|t| t.contains(NIF)),
        "the provider never saw the NIF"
    );
    assert!(
        seen.iter().any(|t| t.contains("‹TAX_ID_")),
        "it saw the placeholder"
    );
    let identity = db::fetch(
        "SELECT DISTINCT embedder, embedder_version FROM dorm_rag_g8_tickets",
        &[],
    )
    .await
    .expect("identity");
    assert_eq!(identity.len(), 1);
    assert_eq!(identity[0].try_get::<String>(0).unwrap(), "docs-embed");
    assert_eq!(identity[0].try_get::<String>(1).unwrap(), DIM.to_string());

    // ---- Search through the adapter, as different readers. ----
    let tickets: Arc<dyn VectorIndex> = Arc::new(
        DormRagIndex::open(
            DormIndexConfig::new("Ticket")
                .permission_field("needs")
                .title_field("title")
                .writer_field("author"),
        )
        .await
        .expect("open tickets"),
    );
    let notes: Arc<dyn VectorIndex> = Arc::new(
        DormRagIndex::open(DormIndexConfig::new("Note").requires("docs.read"))
            .await
            .expect("open notes"),
    );
    let retriever = |index: &Arc<dyn VectorIndex>, route: &str| {
        Retriever::new(gw_embedder.clone(), route, index.clone())
    };
    let doc = |id: i64| format!("Ticket/{id}");
    let qv = hash(QUERY).await;

    // ana (acme, docs.hr): k counts only what she may see — 150 nearer zeta
    // chunks and a row without a writer are filtered in the query, not after it.
    let ana = reader("ana", Some("acme"), &["docs.hr"]);
    let hits = retriever(&tickets, "docs-embed")
        .search(&ana, QUERY, 3)
        .await
        .unwrap();
    assert_eq!(hits.len(), 3, "{:?}", documents(&hits));
    let mut got = documents(&hits);
    got.sort();
    let mut want = vec![doc(email), doc(hr), doc(invoice)];
    want.sort();
    assert_eq!(got, want);
    assert!(
        !documents(&hits).contains(&doc(orphan)),
        "no provenance, not returned"
    );
    for (i, h) in hits.iter().enumerate() {
        let c = &h.chunk;
        assert_eq!(c.access.tenant.as_deref(), Some("acme"));
        assert_eq!(c.model, "docs-embed");
        assert_eq!(c.source.uri, format!("dorm://{}", c.document));
        assert!(c.source.writer == "ana" || c.source.writer == "rh-bot");
        assert_eq!(c.id, format!("{}#{}", c.document, c.ordinal));
        assert!(c.title.is_some());
        // The score is seiva::rag::cosine of the stored vector …
        assert_eq!(h.score, cosine(&qv, &c.vector));
        if i > 0 {
            assert!(hits[i - 1].score >= h.score, "best first");
        }
        // … which is exactly HashEmbedder's vector of the (masked) chunk text.
        if !c.text.contains(NIF) {
            assert_eq!(c.vector, hash(&c.text).await, "{}", c.document);
        }
    }
    let hr_hit = hits.iter().find(|h| h.chunk.document == doc(hr)).unwrap();
    assert_eq!(hr_hit.chunk.access.requires.as_deref(), Some("docs.hr"));
    assert_eq!(hr_hit.chunk.source.writer, "rh-bot");

    // rui (acme, no permission): the HR ticket is not his; k=3 gives the 2 he may see.
    let rui = reader("rui", Some("acme"), &[]);
    let hits = retriever(&tickets, "docs-embed")
        .search(&rui, QUERY, 3)
        .await
        .unwrap();
    let mut got = documents(&hits);
    got.sort();
    let mut want = vec![doc(email), doc(invoice)];
    want.sort();
    assert_eq!(got, want);

    // zeta sees only zeta; no tenant sees no ticket.
    let zeta = reader("zoe", Some("zeta"), &["docs.hr"]);
    let hits = retriever(&tickets, "docs-embed")
        .search(&zeta, QUERY, 5)
        .await
        .unwrap();
    assert_eq!(hits.len(), 5);
    assert!(hits
        .iter()
        .all(|h| h.chunk.access.tenant.as_deref() == Some("zeta")));
    let nobody = reader("svc", None, &["docs.hr", "docs.read"]);
    assert!(retriever(&tickets, "docs-embed")
        .search(&nobody, QUERY, 5)
        .await
        .unwrap()
        .is_empty());

    // A model that is not tenant-scoped is shared, behind its fixed permission.
    assert!(retriever(&notes, "docs-embed")
        .search(&ana, QUERY, 5)
        .await
        .unwrap()
        .is_empty());
    let hits = retriever(&notes, "docs-embed")
        .search(&nobody, QUERY, 5)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chunk.access.tenant, None);
    assert_eq!(hits[0].chunk.access.requires.as_deref(), Some("docs.read"));
    assert_eq!(hits[0].chunk.source.writer, "dorm:Note");

    // Writes belong to DORM.
    let err = tickets
        .replace_document(&doc(email), Vec::new())
        .await
        .unwrap_err();
    assert!(
        matches!(&err, RagError::Index(m) if m.contains("write the row")),
        "{err}"
    );

    // ---- The access is the row's, now: a permission-only change is enqueued,
    // the chunk is not re-embedded (DORM leaves the shadow copy as it was), and
    // the search already follows the row. ----
    let before = provider.seen().len();
    db::run(
        "UPDATE g8_tickets SET needs = 'docs.board' WHERE id = $1",
        &[Value::I64(invoice)],
    )
    .await
    .unwrap();
    assert_eq!(drain(&bridge).await, (1, 0, 0));
    assert_eq!(
        provider.seen().len(),
        before,
        "same text, same route: not re-embedded"
    );
    let stale = db::fetch(
        "SELECT needs FROM dorm_rag_g8_tickets WHERE record_pk = $1",
        &[Value::I64(invoice)],
    )
    .await
    .unwrap();
    assert_eq!(
        stale[0].try_get::<Option<String>>(0).unwrap(),
        None,
        "DORM refreshes the shadow copy only with a re-embed — why the filter reads the row"
    );
    let hits = retriever(&tickets, "docs-embed")
        .search(&rui, QUERY, 3)
        .await
        .unwrap();
    assert_eq!(documents(&hits), vec![doc(email)]);

    // A deleted row's chunks are gone for readers at once, and from the table
    // once the worker drains its event.
    db::run("DELETE FROM g8_tickets WHERE id = $1", &[Value::I64(email)])
        .await
        .unwrap();
    assert!(retriever(&tickets, "docs-embed")
        .search(&rui, QUERY, 3)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(drain(&bridge).await, (0, 1, 0));
    assert_eq!(
        scalar(&format!(
            "SELECT count(*) FROM dorm_rag_g8_tickets WHERE record_pk = {email}"
        ))
        .await,
        0
    );

    // ---- Another route is another embedder: DORM re-embeds the record even
    // though its text did not change, and each route finds its own chunks. A
    // metadata change enqueues the record (DORM's trigger fires only when a
    // watched column is DISTINCT FROM its old value, so a no-op UPDATE would
    // not); the row stays visible to ana with no permission required. ----
    let v2 = LlmEmbedder::new(gw_embedder.clone(), "docs-embed-v2", DIM).unwrap();
    db::run(
        "UPDATE g8_tickets SET needs = NULL WHERE id = $1",
        &[Value::I64(hr)],
    )
    .await
    .unwrap();
    let before = provider.seen().len();
    assert_eq!(drain(&v2).await, (1, 0, 0));
    assert_eq!(
        provider.seen().len(),
        before + 1,
        "re-embedded for the new route"
    );
    assert!(!documents(
        &retriever(&tickets, "docs-embed")
            .search(&ana, QUERY, 3)
            .await
            .unwrap()
    )
    .contains(&doc(hr)));
    assert_eq!(
        documents(
            &retriever(&tickets, "docs-embed-v2")
                .search(&ana, QUERY, 3)
                .await
                .unwrap()
        ),
        vec![doc(hr)]
    );

    // ---- A route answering with the wrong width fails the record, with the
    // reason in the outbox; the right embedder then drains it. ----
    let narrow = LlmEmbedder::new(gw_embedder.clone(), "docs-embed", 32).unwrap();
    db::run(
        "UPDATE g8_tickets SET body = 'cobrado três vezes no cartão' WHERE id = $1",
        &[Value::I64(invoice)],
    )
    .await
    .unwrap();
    let (_, _, failed) = {
        let s = run_once(&narrow, &WorkerConfig::default()).await.unwrap();
        (s.upserts, s.deletes, s.failed)
    };
    assert_eq!(failed, 1);
    let reason = db::fetch("SELECT last_error FROM dorm_rag_outbox", &[])
        .await
        .unwrap()[0]
        .try_get::<String>(0)
        .unwrap();
    assert!(
        reason.contains("64 dimensions; the index keeps 32"),
        "{reason}"
    );
    assert_eq!(drain(&bridge).await, (1, 0, 0));
    assert_eq!(scalar("SELECT count(*) FROM dorm_rag_outbox").await, 0);
}
