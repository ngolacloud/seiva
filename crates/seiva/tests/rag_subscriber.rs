//! The index that follows the outbox (ADR 0062): what it does when events come late,
//! twice, or while the document is changing.

#![cfg(all(feature = "rag", feature = "events", feature = "testing"))]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use seiva::ai_gateway::Caller;
use seiva::events::EventSubscriber;
use seiva::identity::Principal;
use seiva::llm::testing::HashEmbedder;
use seiva::llm::{Embedder, Embeddings, LlmError};
use seiva::messaging::CloudEvent;
use seiva::rag::{
    Access, Document, DocumentSource, InMemoryIndex, IndexSubscriber, Ingestor, Provenance,
    Retriever,
};
use seiva_core::ports::PortResult;

const MODEL: &str = "hash-64";

/// The rows of a module, with edits that land while the index is being written.
#[derive(Clone, Default)]
struct Articles {
    rows: Arc<Mutex<HashMap<String, Document>>>,
    /// Applied one at a time, just after a read.
    edits: Arc<Mutex<Vec<Document>>>,
}

impl Articles {
    fn put(&self, document: Document) {
        let mut rows = self.rows.lock().unwrap();
        rows.insert(document.id.clone(), document);
    }
}

#[async_trait]
impl DocumentSource for Articles {
    fn changed(&self, event: &CloudEvent) -> PortResult<Vec<String>> {
        let id = event.data["id"].as_str().ok_or("the event has no id")?;
        Ok(vec![id.to_owned()])
    }

    async fn load(&self, id: &str) -> PortResult<Option<Document>> {
        let found = self.rows.lock().unwrap().get(id).cloned();
        let edit = self.edits.lock().unwrap().pop();
        if let Some(edit) = edit {
            self.put(edit);
        }
        Ok(found)
    }
}

/// Counts the texts it embeds, and answers as `upstream`.
struct Counting {
    texts: Arc<Mutex<Vec<String>>>,
    upstream: &'static str,
}

#[async_trait]
impl Embedder for Counting {
    async fn embed(&self, model: &str, inputs: &[String]) -> Result<Embeddings, LlmError> {
        self.texts.lock().unwrap().extend_from_slice(inputs);
        let mut answer = HashEmbedder::new(64).embed(model, inputs).await?;
        answer.upstream = Some(self.upstream.into());
        Ok(answer)
    }
}

fn article(id: &str, text: &str) -> Document {
    Document {
        id: id.into(),
        title: None,
        text: text.into(),
        access: Access {
            tenant: Some("acme".into()),
            requires: None,
        },
        source: Provenance {
            uri: format!("https://acme/{id}"),
            writer: "articles".into(),
        },
    }
}

fn changed(id: &str) -> CloudEvent {
    CloudEvent::new(
        "1",
        "articles",
        "articles.changed.v1",
        serde_json::json!({ "id": id }),
    )
}

struct Setup {
    articles: Articles,
    index: IndexSubscriber<Articles>,
    embedded: Arc<Mutex<Vec<String>>>,
    search: Retriever,
}

fn setup() -> Setup {
    let articles = Articles::default();
    let store = Arc::new(InMemoryIndex::new());
    let embedded = Arc::new(Mutex::new(Vec::new()));
    let embedder = Counting {
        texts: embedded.clone(),
        upstream: "local/hash",
    };
    let ingestor =
        Ingestor::new(Arc::new(embedder), MODEL, store.clone()).pin_upstream("local/hash");
    Setup {
        index: IndexSubscriber::new("articles-index", ingestor, articles.clone()),
        articles,
        embedded,
        search: Retriever::new(Arc::new(HashEmbedder::new(64)), MODEL, store),
    }
}

impl Setup {
    /// What `who` finds, all of it.
    async fn found(&self, who: &Principal) -> Vec<String> {
        let hits = self
            .search
            .search(&Caller::new(who.clone()), "cup", 10)
            .await
            .expect("a search");
        let mut texts: Vec<String> = hits.into_iter().map(|hit| hit.chunk.text).collect();
        texts.sort();
        texts
    }
}

fn ana() -> Principal {
    Principal::in_tenant("ana", "acme", Vec::<String>::new())
}

#[tokio::test]
async fn the_index_has_what_the_module_has_now_and_not_what_the_event_said() {
    let s = setup();
    s.articles.put(article("a", "first cup"));
    s.index.handle(&changed("a")).await.unwrap();
    assert_eq!(s.found(&ana()).await, ["first cup"]);

    s.articles.put(article("a", "second cup"));
    s.index.handle(&changed("a")).await.unwrap();
    // The event of the first version, delivered late and again.
    s.index.handle(&changed("a")).await.unwrap();
    assert_eq!(s.found(&ana()).await, ["second cup"]);
}

#[tokio::test]
async fn a_change_that_lands_while_indexing_is_not_lost() {
    let s = setup();
    s.articles.put(article("a", "old cup"));
    s.articles
        .edits
        .lock()
        .unwrap()
        .push(article("a", "new cup"));
    s.index.handle(&changed("a")).await.unwrap();
    assert_eq!(s.found(&ana()).await, ["new cup"]);

    // One that never stops changing goes back to the relay instead of looping.
    let edits = (0..9).map(|n| article("a", &format!("cup {n}")));
    s.articles.edits.lock().unwrap().extend(edits);
    let error = s.index.handle(&changed("a")).await.unwrap_err();
    assert!(error.to_string().contains("changed 3 times"), "{error}");
}

#[tokio::test]
async fn what_is_gone_or_blank_is_no_longer_found() {
    let s = setup();
    for id in ["gone", "blank"] {
        s.articles.put(article(id, "a cup"));
        s.index.handle(&changed(id)).await.unwrap();
    }
    assert_eq!(s.found(&ana()).await.len(), 2);
    s.articles.rows.lock().unwrap().remove("gone");
    s.articles.put(article("blank", " \n\n "));
    for id in ["gone", "blank"] {
        s.index.handle(&changed(id)).await.unwrap();
    }
    assert!(s.found(&ana()).await.is_empty());
}

#[tokio::test]
async fn only_new_text_is_embedded_and_new_readers_cost_nothing() {
    let s = setup();
    let long = |last: &str| format!("{}\n\n{}\n\n{last}", "one ".repeat(300), "two ".repeat(300));
    s.articles.put(article("a", &long("a cup")));
    s.index.handle(&changed("a")).await.unwrap();
    assert_eq!(s.embedded.lock().unwrap().len(), 3);

    s.articles.put(article("a", &long("a new cup")));
    s.index.handle(&changed("a")).await.unwrap();
    assert_eq!(s.embedded.lock().unwrap()[3..], ["a new cup"]);

    let mut restricted = article("a", &long("a new cup"));
    restricted.access.requires = Some("articles.secret".into());
    s.articles.put(restricted);
    s.index.handle(&changed("a")).await.unwrap();
    assert_eq!(s.embedded.lock().unwrap().len(), 4);
    assert!(s.found(&ana()).await.is_empty(), "ana lost the permission");
    let bia = Principal::in_tenant("bia", "acme", ["articles.secret"]);
    assert_eq!(s.found(&bia).await.len(), 3);
}

#[tokio::test]
async fn it_refuses_what_would_spoil_the_index() {
    let s = setup();
    let error = s.index.handle(&changed("a")).await;
    assert!(error.is_ok(), "a document nobody has is just not there");
    let nameless = CloudEvent::new("1", "s", "t", serde_json::json!({}));
    assert!(s.index.handle(&nameless).await.is_err());

    // The source answers with another document.
    let other = article("b", "a cup");
    s.articles.rows.lock().unwrap().insert("a".into(), other);
    let error = s.index.handle(&changed("a")).await.unwrap_err();
    assert!(
        error.to_string().contains("returned `b` for `a`"),
        "{error}"
    );

    // The route fell back to another model.
    let store = Arc::new(InMemoryIndex::new());
    let embedder = Counting {
        texts: Arc::default(),
        upstream: "cloud/other",
    };
    let ingestor = Ingestor::new(Arc::new(embedder), MODEL, store.clone());
    let pinned = ingestor.pin_upstream("local/hash");
    let error = pinned.ingest(&article("a", "a cup")).await.unwrap_err();
    assert!(error.to_string().contains("cloud/other"), "{error}");
    assert!(store.is_empty());
}
