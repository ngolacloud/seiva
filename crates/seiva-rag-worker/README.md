# seiva-rag-worker

The RAG indexing worker of Delonix Seiva over DORM (DORM ADR 0019), the AI gateway's
embeddings (ADR 0048, phase G8), and DORM's index behind `seiva-rag`'s `VectorIndex`.

A model marked `#[derive(Rag)]` is kept indexed in pgvector: a trigger enqueues each
change into `dorm_rag_outbox`, and DORM's `run_once` embeds what changed and refreshes
the model's shadow table (`dorm_rag_<table>`). This crate supplies three pieces:

| Piece | What it is |
|---|---|
| `run_rag_worker` | The loop: `seiva::worker::run_worker` drives DORM's `run_once` one pass at a time, with an interval, graceful shutdown and metrics. |
| `LlmEmbedder` | DORM's `Embedder` over one **route** of a `seiva-llm` embedder — `Gateway::embedder(caller)` in-process, or `seiva-llm`'s OpenAI-compatible embedder pointed at the gateway's `POST /v1/embeddings` — so the worker's texts are masked, budgeted and audited like any embedding call. |
| `DormRagIndex` | A `seiva_rag::VectorIndex` over a model's shadow table, so `Retriever`, `answer` and `SearchTool` search DORM-indexed models with the reader's tenant and permissions in the SQL. |

```rust,ignore
use std::sync::Arc;
use seiva_ai_gateway::Caller;
use seiva_rag::Retriever;
use seiva_rag_worker::{run_rag_worker, DormIndexConfig, DormRagIndex, LlmEmbedder};

// Index: DORM's worker, embedding through the gateway as the indexer.
let embedder: Arc<dyn seiva_llm::Embedder> = Arc::new(gateway.embedder(Caller::new(indexer)));
let bridge = LlmEmbedder::new(embedder.clone(), "docs-embed", 1024)?
    .pin_upstream("openai/text-embedding-3-large");
tokio::spawn(run_rag_worker(worker_cfg, shutdown, bridge, Default::default()));

// Search: as the reader, through the same route.
let index = DormRagIndex::open(
    DormIndexConfig::new("Ticket")
        .permission_field("needs")   // the permission a reader needs, per row (NULL = anyone)
        .title_field("title")
        .writer_field("author"),     // provenance; a row without one is not returned
)
.await?;
let retriever = Retriever::new(embedder, "docs-embed", Arc::new(index));
let hits = retriever.search(&caller, "email recusa a palavra-passe", 5).await?;
```

## The embedder bridge

- **The route is the embedder's identity.** DORM records `model_id()` (and the
  dimension) on each chunk and re-embeds a chunk whose content hash *or* embedder
  changed. `LlmEmbedder::model_id()` is the route name — the name `seiva-rag` keeps in
  `Chunk::model` and searches by — so moving the worker to another route re-embeds each
  record on its next change, and each route only finds its own chunks.
- **Checked before DORM sees it:** one vector per text, the declared dimension, finite,
  not all zero. `pin_upstream("provider/model")` refuses an answer from any other upstream
  (a route whose fallback is a different model would otherwise mix vector spaces under
  one id). `LlmEmbedder::probe` learns the dimension with one call when it is not known.
- **Errors**: a `seiva-llm` error that no retry can fix (configuration, unknown route,
  wrong route kind) becomes DORM's `Error::Config`; the rest (transport, timeout, a
  provider or gateway refusal, an unreadable answer) `Error::Db`, as DORM's own HTTP
  embedders report. DORM stores the message in the outbox's `last_error` and retries.

## The index adapter

- **The access decision reads the model's rows.** DORM stores no ACL, and refreshes its
  shadow copies of the tenant and metadata only when a chunk is re-embedded (a change to
  a row's permission alone does not reach them). So the filter is DORM's own pre-filter:
  a subquery of primary keys compiled through `dorm_core::scope` under
  `db::with_tenant(<reader's tenant>)` — the tenant predicate (fail-closed: a reader with
  no tenant sees no chunk of a tenant-scoped model), soft delete, the permission field and
  the writer field — inside the `WHERE`, before `ORDER BY embedding <=> $q LIMIT k`. The
  top `k` are counted among the visible chunks; pgvector's iterative HNSW scan (≥ 0.8) is
  turned on for the search's transaction.
- **DORM's own semantic search.** Up to DORM `f43d873` its `pk_subquery` was compiled
  without the scope seam, so it missed the ambient tenant and soft delete
  ([dorm#50](https://github.com/ngolacloud/dorm/issues/50)). That is fixed in DORM as of
  `eb7fcfb` (dorm#51: compiled through `scope::compile_select`), the revision this crate
  pins. The adapter still compiles its own pre-filter through the same seam — it adds the
  permission and writer conditions — and still reads access from the model's rows,
  because the shadow copies go stale on metadata-only changes (unchanged in DORM).
- **Mapping.** A model that is not tenant-scoped is shared (`Access::tenant = None`), as
  it is in DORM. The permission is none, `requires("perm")` for the whole model, or
  `permission_field("field")` per row. Document `<Model>/<pk>`, chunk id
  `<Model>/<pk>#<chunk_index>`, source `dorm://<Model>/<pk>`, writer fixed (`dorm:<Model>`
  by default) or `writer_field("field")`. A score is `seiva_rag::cosine` of the stored
  vector (read back exactly). A model whose RAG distance is not cosine still ranks by
  cosine, as an exact scan.
- **`replace_document` is refused** (`RagError::Index`): the shadow table is derived
  from the rows by DORM's worker; write the row and the worker re-indexes it.

## Build and test

Excluded from the Seiva workspace (DORM is a pinned git dependency): build with
`--manifest-path` and `CARGO_NET_GIT_FETCH_WITH_CLI=true`. The live tests read
`SEIVA_RAG_WORKER_TEST_DSN` (a DORM DSN to a Postgres with pgvector ≥ 0.8) and skip
without it:

```bash
podman run -d --name pgvector -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=seiva_rag \
  -p 5432:5432 pgvector/pgvector:pg16
SEIVA_RAG_WORKER_TEST_DSN="host=localhost port=5432 user=postgres password=postgres dbname=seiva_rag sslmode=disable" \
  cargo test --manifest-path crates/seiva-rag-worker/Cargo.toml
```

In CI they run in the token-gated `rag-worker` job against `pgvector/pgvector:pg16`.
