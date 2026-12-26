//! Keeping an index current from the outbox, on any data layer (ADR 0062, decision 5).

use crate::events::EventSubscriber;
use crate::messaging::CloudEvent;
use crate::rag::{Document, Ingestor, RagError};
use async_trait::async_trait;
use seiva_core::ports::PortResult;

/// How many times one delivery follows a document that keeps changing, before it gives the
/// event back to be retried later.
const ROUNDS: usize = 3;

/// Where the text of the documents is: the module's own tables, through its own data layer.
/// A module implements it in `infrastructure`.
#[async_trait]
pub trait DocumentSource: Send + Sync {
    /// The ids of the documents `event` changed. They are the [`Document::id`]s of the index.
    ///
    /// # Errors
    ///
    /// The event does not say which: it is retried, and then set aside with this error.
    fn changed(&self, event: &CloudEvent) -> PortResult<Vec<String>>;

    /// The document as it is **now**, or `None` when it is gone or must not be found.
    ///
    /// Read the database the change was written to, and not a replica that may be behind it.
    /// There is no caller here, so no tenant either: the id has to be enough to find the
    /// row, and [`Document::access`] says who may read it.
    async fn load(&self, id: &str) -> PortResult<Option<Document>>;
}

/// Refreshes the index when a document changes: an [`EventSubscriber`], so whatever relay
/// delivers the events of the service feeds it, over sqlx, SeaORM or DORM.
///
/// The event only says **which** document changed. A relay may deliver an event twice, or
/// after a later one, so the text comes from [`DocumentSource::load`], which is read again
/// after the index was written. A document that changed in between is indexed again, and
/// replicas that handle two changes of one document at once both end on the last.
///
/// Only the chunks whose text is new are embedded ([`Ingestor::refresh`]).
///
/// The index follows the database, it is not part of its transaction: until the event is
/// handled, a search still finds the old text, for the old readers.
///
/// ```ignore
/// let index = IndexSubscriber::new("articles-index", ingestor, ArticleSource::new(pool));
/// registry.register("articles.changed.v1", Arc::new(index));
/// ```
///
/// Embedding calls a model, and `SqlxOutboxRelay` holds its transaction, and a connection,
/// for as long as a subscriber runs. Where that is too long, let a subscriber enqueue a job
/// and have the job call [`refresh`](Self::refresh).
pub struct IndexSubscriber<S> {
    id: String,
    ingestor: Ingestor,
    source: S,
}

impl<S: DocumentSource> IndexSubscriber<S> {
    /// `id` is the [`subscriber_id`](EventSubscriber::subscriber_id): it stays the same
    /// across restarts, and two indexes of one service have two.
    pub fn new(id: impl Into<String>, ingestor: Ingestor, source: S) -> Self {
        Self {
            id: id.into(),
            ingestor,
            source,
        }
    }

    /// Brings one document of the index to what the source has now, and removes it when the
    /// source has none or its text is blank. Call it for each document to fill a new index.
    ///
    /// # Errors
    ///
    /// The source, the embedding model or the index failed, or the document changed on
    /// every round.
    pub async fn refresh(&self, id: &str) -> PortResult<()> {
        let mut current = self.source.load(id).await?;
        for _ in 0..ROUNDS {
            match &current {
                // Another id would be a document that `remove` never finds again.
                Some(document) if document.id != id => {
                    return Err(RagError::Invalid(format!(
                        "the source returned `{}` for `{id}`",
                        document.id
                    ))
                    .into());
                }
                Some(document) if !document.text.trim().is_empty() => {
                    self.ingestor.refresh(document).await?;
                }
                _ => self.ingestor.remove(id).await?,
            }
            let now = self.source.load(id).await?;
            if now == current {
                return Ok(());
            }
            current = now;
        }
        Err(RagError::Index(format!(
            "`{id}` changed {ROUNDS} times while it was being indexed"
        ))
        .into())
    }
}

#[async_trait]
impl<S: DocumentSource> EventSubscriber for IndexSubscriber<S> {
    fn subscriber_id(&self) -> &str {
        &self.id
    }

    async fn handle(&self, event: &CloudEvent) -> PortResult<()> {
        for id in self.source.changed(event)? {
            self.refresh(&id).await?;
        }
        Ok(())
    }
}
