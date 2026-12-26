//! The bridge from `seiva::llm`'s [`Embedder`](seiva::llm::Embedder) to DORM's
//! [`Embedder`](dorm_rag::Embedder) (ADR 0048, G8).
//!
//! DORM's worker embeds through its own trait — a fixed model id and dimension
//! known before the call, `embed(texts)` without a model name. `seiva::llm`'s trait
//! takes the model (in practice a **route**) per call and is what the gateway
//! offers: [`Gateway::embedder(caller)`] in-process, or `seiva::llm`'s
//! OpenAI-compatible embedder pointed at the gateway's `POST /v1/embeddings`.
//! [`LlmEmbedder`] is DORM's trait over one route of either, so a `#[derive(Rag)]`
//! model is indexed with embeddings that pass the gateway's stages — masking,
//! budget, audit — like any other embedding call.
//!
//! - **The route is the embedder's identity.** DORM records `model_id()` in the
//!   shadow table's `embedder` column (and the dimension in `embedder_version`)
//!   and re-embeds a chunk whose content hash *or* embedder changed. The bridge's
//!   `model_id()` is the route name — the same name `seiva::rag`'s `Ingestor` and
//!   `Retriever` put in [`Chunk::model`](seiva::rag::Chunk) and
//!   [`SearchQuery::model`](seiva::rag::SearchQuery) — so [`DormRagIndex`](crate::DormRagIndex)
//!   compares a query only with chunks of the same route, and pointing the worker
//!   at another route re-embeds every chunk on its next change.
//! - **What comes back is checked before DORM sees it.** One vector per input,
//!   each of the declared dimension, finite and not all zero; a pinned upstream
//!   ([`LlmEmbedder::pin_upstream`]) must be the one that answered. DORM's worker
//!   indexes the vectors by position and writes them into a `vector(dim)` column,
//!   so a short answer or a wrong width would otherwise surface as a panic or a
//!   database error far from its cause.
//!
//! [`Gateway::embedder(caller)`]: seiva::ai_gateway::Gateway::embedder

use std::fmt;
use std::future::Future;
use std::sync::Arc;

use dorm_core::error::{Error, Result};
use seiva::llm::LlmError;

/// pgvector's widest `vector` column, the ceiling for a declared dimension.
pub const MAX_DIMENSIONS: u32 = 16_000;

/// DORM's [`Embedder`](dorm_rag::Embedder) over one route of a `seiva::llm`
/// [`Embedder`](seiva::llm::Embedder) — the gateway's, so the worker's texts are
/// masked, budgeted and audited. Cheap to clone.
///
/// ```no_run
/// # use std::sync::Arc;
/// # fn demo(gateway_embedder: Arc<dyn seiva::llm::Embedder>) -> Result<(), dorm_core::error::Error> {
/// use seiva_rag_worker::LlmEmbedder;
///
/// // `gateway_embedder` is `Arc::new(gateway.embedder(Caller::new(indexer)))`, or
/// // `seiva::llm`'s OpenAI-compatible embedder pointed at the gateway's server.
/// let embedder = LlmEmbedder::new(gateway_embedder, "docs-embed", 1024)?
///     .pin_upstream("openai/text-embedding-3-large");
/// // `embedder` is a `dorm_rag::Embedder`: hand it to `run_rag_worker`.
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct LlmEmbedder {
    inner: Arc<dyn seiva::llm::Embedder>,
    route: String,
    dimension: u32,
    upstream: Option<String>,
}

impl fmt::Debug for LlmEmbedder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LlmEmbedder")
            .field("route", &self.route)
            .field("dimension", &self.dimension)
            .field("upstream", &self.upstream)
            .finish_non_exhaustive()
    }
}

impl LlmEmbedder {
    /// Embed through `route` of `embedder`, whose vectors have `dimension`
    /// components — the dimension of the RAG migration's `vector(dim)` column.
    pub fn new(
        embedder: Arc<dyn seiva::llm::Embedder>,
        route: impl Into<String>,
        dimension: u32,
    ) -> Result<Self> {
        let route = route.into();
        if route.trim().is_empty() {
            return Err(Error::Config(
                "an embedding route needs a name (it is the embedder id DORM records)".into(),
            ));
        }
        if dimension == 0 || dimension > MAX_DIMENSIONS {
            return Err(Error::Config(format!(
                "an embedding dimension is 1 to {MAX_DIMENSIONS}, not {dimension}"
            )));
        }
        Ok(Self {
            inner: embedder,
            route,
            dimension,
            upstream: None,
        })
    }

    /// Learn the dimension by embedding one probe text through `route` (one call
    /// through the gateway, budgeted and audited like any other), then build the
    /// embedder. Prefer [`new`](Self::new) with the dimension the migration used.
    pub async fn probe(
        embedder: Arc<dyn seiva::llm::Embedder>,
        route: impl Into<String>,
    ) -> Result<Self> {
        let route = route.into();
        let answer = embedder
            .embed(&route, &["dimension probe".to_owned()])
            .await
            .map_err(|e| map_llm_error(&route, e))?;
        let dimension = answer
            .vectors
            .first()
            .map(Vec::len)
            .filter(|d| *d > 0)
            .ok_or_else(|| {
                Error::Config(format!("embedding route `{route}` returned no vector"))
            })?;
        let dimension = u32::try_from(dimension).unwrap_or(u32::MAX);
        Self::new(embedder, route, dimension)
    }

    /// Refuse vectors that another upstream produced: `upstream` is the
    /// `provider/model` the router stamps on its answer
    /// ([`Embeddings::upstream`](seiva::llm::Embeddings)). A route that falls back
    /// to a different model would otherwise mix two vector spaces under one
    /// embedder id; pinned, the fallback's answer is an error and the worker
    /// retries the record later. An answer with no upstream stamp is refused too.
    pub fn pin_upstream(mut self, upstream: impl Into<String>) -> Self {
        self.upstream = Some(upstream.into());
        self
    }

    /// The route (also [`model_id`](dorm_rag::Embedder::model_id)).
    pub fn route(&self) -> &str {
        &self.route
    }

    /// Embed `texts`, checking the answer. What [`dorm_rag::Embedder::embed`] runs.
    pub async fn embed_checked(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let answer = self
            .inner
            .embed(&self.route, texts)
            .await
            .map_err(|e| map_llm_error(&self.route, e))?;
        if let Some(pinned) = &self.upstream {
            if answer.upstream.as_deref() != Some(pinned.as_str()) {
                return Err(Error::Config(format!(
                    "embedding route `{}` answered from `{}`, not the pinned `{pinned}`: \
                     vectors of another model are not mixed into this index",
                    self.route,
                    answer
                        .upstream
                        .as_deref()
                        .unwrap_or("an unstamped upstream"),
                )));
            }
        }
        if answer.vectors.len() != texts.len() {
            return Err(Error::Db(format!(
                "embedding route `{}` returned {} vectors for {} texts",
                self.route,
                answer.vectors.len(),
                texts.len()
            )));
        }
        let want = self.dimension as usize;
        for (i, v) in answer.vectors.iter().enumerate() {
            if v.len() != want {
                return Err(Error::Config(format!(
                    "embedding route `{}` returned a vector of {} dimensions; the index keeps {want}",
                    self.route,
                    v.len()
                )));
            }
            if v.iter().any(|x| !x.is_finite()) {
                return Err(Error::Db(format!(
                    "embedding route `{}` returned a vector with a component that is not finite \
                     (text {i})",
                    self.route
                )));
            }
            if v.iter().all(|x| *x == 0.0) {
                return Err(Error::Db(format!(
                    "embedding route `{}` returned a zero vector (text {i}), which has no cosine \
                     distance",
                    self.route
                )));
            }
        }
        Ok(answer.vectors)
    }
}

impl dorm_rag::Embedder for LlmEmbedder {
    fn model_id(&self) -> &str {
        &self.route
    }

    fn dimension(&self) -> u32 {
        self.dimension
    }

    fn embed(&self, texts: &[String]) -> impl Future<Output = Result<Vec<Vec<f32>>>> + Send {
        // Owned copies, so the future borrows nothing of the caller's.
        let this = self.clone();
        let texts = texts.to_vec();
        async move { this.embed_checked(&texts).await }
    }
}

/// A `seiva::llm` error as DORM's, the way DORM's own HTTP embedders report:
/// what no retry can fix — the configuration, an unknown route, a route of the
/// wrong kind — is [`Error::Config`]; everything else (transport, timeout, a
/// provider or gateway refusal by HTTP status, an unreadable answer, every
/// upstream failed) is [`Error::Db`], the variant DORM's backends use for a failed
/// embedding call. The message names the route and keeps `seiva::llm`'s text, which
/// already cuts a provider's message and never carries a credential. DORM stores
/// it in the outbox's `last_error` and retries the record either way.
pub fn map_llm_error(route: &str, e: LlmError) -> Error {
    let message = format!("embedding route `{route}`: {e}");
    match e {
        LlmError::Config(_) | LlmError::UnknownRoute(_) | LlmError::WrongRouteKind { .. } => {
            Error::Config(message)
        }
        _ => Error::Db(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use dorm_rag::Embedder as _;
    use seiva::llm::testing::HashEmbedder;
    use seiva::llm::{Embeddings, RouteKind, Usage};
    use std::sync::Mutex;

    /// Answers with a scripted result and records each call's model and texts.
    struct Scripted {
        answer: Mutex<Option<std::result::Result<Embeddings, LlmError>>>,
        calls: Mutex<Vec<(String, Vec<String>)>>,
    }

    impl Scripted {
        fn new(answer: std::result::Result<Embeddings, LlmError>) -> Arc<Self> {
            Arc::new(Self {
                answer: Mutex::new(Some(answer)),
                calls: Mutex::new(Vec::new()),
            })
        }
    }

    #[async_trait]
    impl seiva::llm::Embedder for Scripted {
        async fn embed(
            &self,
            model: &str,
            inputs: &[String],
        ) -> std::result::Result<Embeddings, LlmError> {
            self.calls
                .lock()
                .unwrap()
                .push((model.to_owned(), inputs.to_vec()));
            self.answer.lock().unwrap().take().expect("one call")
        }
    }

    fn vectors(vs: Vec<Vec<f32>>) -> std::result::Result<Embeddings, LlmError> {
        Ok(Embeddings::new(vs, Usage::default()))
    }

    fn texts(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("texto {i}")).collect()
    }

    #[tokio::test]
    async fn it_is_dorms_embedder_over_one_route() {
        let e = LlmEmbedder::new(Arc::new(HashEmbedder::new(8)), "docs-embed", 8).unwrap();
        assert_eq!(e.model_id(), "docs-embed");
        assert_eq!(e.dimension(), 8);
        let out = e.embed(&texts(3)).await.unwrap();
        assert_eq!(out.len(), 3);
        // The same vectors seiva-llm's embedder gives, in order.
        let direct = seiva::llm::Embedder::embed(&HashEmbedder::new(8), "docs-embed", &texts(3))
            .await
            .unwrap();
        assert_eq!(out, direct.vectors);
        assert!(e.embed(&[]).await.unwrap().is_empty(), "nothing to embed");
    }

    #[tokio::test]
    async fn the_route_is_sent_as_the_model() {
        let s = Scripted::new(vectors(vec![vec![1.0, 0.0]]));
        let e = LlmEmbedder::new(s.clone(), "hr-embed", 2).unwrap();
        e.embed(&texts(1)).await.unwrap();
        assert_eq!(s.calls.lock().unwrap()[0].0, "hr-embed");
    }

    #[tokio::test]
    async fn a_wrong_count_is_refused() {
        let s = Scripted::new(vectors(vec![vec![1.0, 0.0]]));
        let e = LlmEmbedder::new(s, "r", 2).unwrap();
        let err = e.embed(&texts(2)).await.unwrap_err();
        assert!(
            matches!(&err, Error::Db(m) if m.contains("1 vectors for 2 texts")),
            "{err}"
        );
    }

    #[tokio::test]
    async fn a_wrong_dimension_is_refused() {
        let s = Scripted::new(vectors(vec![vec![1.0, 0.0, 0.0]]));
        let e = LlmEmbedder::new(s, "r", 2).unwrap();
        let err = e.embed(&texts(1)).await.unwrap_err();
        assert!(
            matches!(&err, Error::Config(m) if m.contains("3 dimensions; the index keeps 2")),
            "{err}"
        );
    }

    #[tokio::test]
    async fn non_finite_and_zero_vectors_are_refused() {
        let e =
            LlmEmbedder::new(Scripted::new(vectors(vec![vec![f32::NAN, 1.0]])), "r", 2).unwrap();
        assert!(matches!(e.embed(&texts(1)).await, Err(Error::Db(m)) if m.contains("not finite")));
        let e = LlmEmbedder::new(Scripted::new(vectors(vec![vec![0.0, 0.0]])), "r", 2).unwrap();
        assert!(matches!(e.embed(&texts(1)).await, Err(Error::Db(m)) if m.contains("zero vector")));
    }

    #[tokio::test]
    async fn errors_are_mapped_faithfully() {
        let cases: Vec<(LlmError, bool)> = vec![
            (LlmError::Config("no key".into()), true),
            (LlmError::UnknownRoute("x".into()), true),
            (
                LlmError::WrongRouteKind {
                    route: "chat".into(),
                    wanted: RouteKind::Embedding,
                },
                true,
            ),
            (LlmError::Transport("refused".into()), false),
            (LlmError::Timeout, false),
            (LlmError::status(429, "budget spent"), false),
            (LlmError::Decode("junk".into()), false),
        ];
        for (llm, config) in cases {
            let text = llm.to_string();
            let e = LlmEmbedder::new(Scripted::new(Err(llm)), "docs-embed", 2).unwrap();
            let err = e.embed(&texts(1)).await.unwrap_err();
            let (is_config, message) = match &err {
                Error::Config(m) => (true, m.clone()),
                Error::Db(m) => (false, m.clone()),
                other => panic!("unexpected {other:?}"),
            };
            assert_eq!(is_config, config, "{text}");
            assert!(
                message.starts_with("embedding route `docs-embed`: "),
                "{message}"
            );
            assert!(message.ends_with(&text), "{message}");
        }
    }

    #[tokio::test]
    async fn a_pinned_upstream_refuses_another() {
        let mut stamped = Embeddings::new(vec![vec![1.0, 0.0]], Usage::default());
        stamped.upstream = Some("cloud/text-embedding".into());
        let ok = LlmEmbedder::new(Scripted::new(Ok(stamped.clone())), "r", 2)
            .unwrap()
            .pin_upstream("cloud/text-embedding");
        assert!(ok.embed(&texts(1)).await.is_ok());

        let other = LlmEmbedder::new(Scripted::new(Ok(stamped)), "r", 2)
            .unwrap()
            .pin_upstream("local/bge-m3");
        let err = other.embed(&texts(1)).await.unwrap_err();
        assert!(
            matches!(&err, Error::Config(m) if m.contains("pinned `local/bge-m3`")),
            "{err}"
        );

        let unstamped = LlmEmbedder::new(Scripted::new(vectors(vec![vec![1.0, 0.0]])), "r", 2)
            .unwrap()
            .pin_upstream("cloud/text-embedding");
        assert!(unstamped.embed(&texts(1)).await.is_err());
    }

    #[tokio::test]
    async fn the_configuration_is_checked_and_a_probe_learns_the_dimension() {
        let h: Arc<dyn seiva::llm::Embedder> = Arc::new(HashEmbedder::new(8));
        assert!(LlmEmbedder::new(h.clone(), "", 8).is_err());
        assert!(LlmEmbedder::new(h.clone(), "r", 0).is_err());
        assert!(LlmEmbedder::new(h.clone(), "r", MAX_DIMENSIONS + 1).is_err());
        let probed = LlmEmbedder::probe(h, "r").await.unwrap();
        assert_eq!(probed.dimension(), 8);
        let failing = LlmEmbedder::probe(Scripted::new(Err(LlmError::Timeout)), "r").await;
        assert!(matches!(failing, Err(Error::Db(_))));
    }
}
