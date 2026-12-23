//! Application layer: the service implementing the facade over an outbound
//! repository port and the framework's cross-cutting `seiva-core`
//! (`UnitOfWork`, `IdGenerator`, `EventPublisher`).
//!
//! Depends on `domain`, this module's `facade` (DTOs + trait) and
//! `seiva-core`. It names NO transport, framework-runtime or DORM item —
//! the HTTP coupling lives in `interface`, the persistence in
//! `infrastructure`. This is what keeps the use case independently testable.
//!
//! The write use case is ONE transaction (ADR 0021): the save AND the
//! domain-event publish run inside `UnitOfWork::transaction`, so with the
//! DORM gateway the event lands in the transactional outbox in the SAME
//! transaction as the business change — they commit together or not at all.
#![allow(async_fn_in_trait)]

use crate::domain::{DomainError, Record};
// Classic DDD (ADR 0003): the repository PORT is defined in the DOMAIN. It is
// re-exported here so `interface` imports it from `application` (never naming
// `domain`), keeping the layer rule intact. The application maps the domain
// `RepositoryError` to the framework's `PortResult` at the use-case boundary.
pub use crate::domain::{RecordRepository, RepositoryError};
use crate::facade::{Bookmarks, CreateRecord, RecordDto, RecordError, RecordList};
use seiva_core::ports::{BoxError, EventPublisher, IdGenerator, PortResult, Scope, UnitOfWork};

/// The `bookmarks.record.created` event payload. The id travels as a string: a
/// `u128` does not fit a JSON number every consumer reads exactly.
#[derive(serde::Serialize)]
struct RecordCreated<'a> {
    id: String,
    title: &'a str,
}

/// The application service: it implements the [`Bookmarks`] facade by running
/// the use case and mapping the domain entity to the DTO. Generic over the
/// repository port and the cross-cutting ports (`IdGenerator`, `UnitOfWork`,
/// `EventPublisher`), so it unit-tests with the `seiva-core` doubles.
pub struct RecordService<R, G, U, E> {
    /// The outbound persistence port.
    pub repository: R,
    /// The framework id generator.
    pub ids: G,
    /// The unit of work: one transaction per use case.
    pub uow: U,
    /// The domain-event publisher (the transactional outbox, with DORM).
    pub events: E,
}

impl<R, G, U, E> RecordService<R, G, U, E>
where
    R: RecordRepository + Sync,
    G: IdGenerator,
    U: UnitOfWork,
    E: EventPublisher,
{
    async fn create_record(&self, cmd: CreateRecord) -> PortResult<RecordDto> {
        // Validate in the domain first — no point opening a transaction for a
        // command the rule will reject.
        let id = u128::from_be_bytes(self.ids.new_id().0);
        let record = Record::new(id, cmd.title).map_err(BoxError::from)?;

        // The event payload is a JSON envelope — the DORM gateway's outbox
        // publisher parses the bytes as JSON before persisting them, so a
        // non-JSON payload would fail against the real data layer. A typed
        // struct serialises straight to bytes, with no intermediate `json!` value.
        let event = serde_json::to_vec(&RecordCreated {
            id: record.id.to_string(),
            title: &record.title,
        })
        .map_err(BoxError::from)?;

        // One transaction per use case (ADR 0021): the save AND the event publish
        // run inside it, so data and event commit atomically with the DORM gateway.
        // A module reacts to another's event in the composition root, never by a
        // direct call — which is what keeps `seiva module split` a composition change.
        // A new module is single-tenant, so its records are global. Once it
        // serves several tenants, take the tenant `Scope` from `&Ctx` instead
        // (ADR 0029); `seiva lint` refuses a literal `Scope::Global` without the
        // reviewed marker below.
        self.uow
            // seiva:allow-global — single-tenant scaffold default (see above)
            .transaction(Scope::Global, || async {
                self.repository.save(&record).await?;
                self.events
                    .publish("bookmarks.record.created", &event)
                    .await
            })
            .await?;

        Ok(RecordDto {
            id: record.id,
            title: record.title,
        })
    }
}

impl<R, G, U, E> Bookmarks for RecordService<R, G, U, E>
where
    R: RecordRepository + Sync,
    G: IdGenerator,
    U: UnitOfWork,
    E: EventPublisher,
{
    async fn create(&self, cmd: CreateRecord) -> Result<RecordDto, RecordError> {
        // Map the internal error to the contract's error type BY TYPE: a broken
        // domain rule keeps its message (422), anything else is logged and
        // becomes a detail-free `Internal` (500), so no infrastructure detail
        // crosses the module boundary.
        self.create_record(cmd).await.map_err(to_record_error)
    }

    async fn list(&self) -> Result<RecordList, RecordError> {
        // A read: no transaction needed. Map the domain entities to the wire DTO
        // at the boundary, never leaking a domain type across it.
        let records = self
            .repository
            .list()
            .await
            .map_err(|err| to_record_error(err.into()))?;
        Ok(RecordList {
            items: records
                .into_iter()
                .map(|record| RecordDto {
                    id: record.id,
                    title: record.title,
                })
                .collect(),
        })
    }
}

/// Maps a use case's port error to the contract's [`RecordError`], by type:
/// a broken domain rule keeps the message the domain chose (`Invalid`, 422);
/// anything else (the repository, the transaction) is logged here and becomes
/// a detail-free `Internal` (500), so an infrastructure message never reaches
/// the client (OWASP API8).
fn to_record_error(err: BoxError) -> RecordError {
    if let Some(rule) = err.downcast_ref::<DomainError>() {
        return RecordError::Invalid(rule.to_string());
    }
    tracing::error!(error = %err, "bookmarks: internal error mapped to 500");
    RecordError::Internal
}

#[cfg(test)]
mod tests {
    use super::*;
    use seiva_core::testing::{
        InMemoryUnitOfWork, RecordingEventPublisher, SequenceIdGenerator, TxOutcome,
    };
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeRepo {
        saved: Mutex<Vec<Record>>,
    }

    impl RecordRepository for FakeRepo {
        async fn save(&self, record: &Record) -> Result<(), RepositoryError> {
            self.saved.lock().unwrap().push(record.clone());
            Ok(())
        }

        async fn list(&self) -> Result<Vec<Record>, RepositoryError> {
            Ok(self.saved.lock().unwrap().clone())
        }
    }

    fn service(
    ) -> RecordService<FakeRepo, SequenceIdGenerator, InMemoryUnitOfWork, RecordingEventPublisher>
    {
        RecordService {
            repository: FakeRepo::default(),
            ids: SequenceIdGenerator::new(),
            uow: InMemoryUnitOfWork::new(),
            events: RecordingEventPublisher::new(),
        }
    }

    #[tokio::test]
    async fn create_persists_commits_and_emits() {
        let service = service();
        let dto = service
            .create(CreateRecord {
                title: "hello".into(),
            })
            .await
            .unwrap();
        assert_eq!(dto.id, 1);
        assert_eq!(dto.title, "hello");
        assert_eq!(service.repository.saved.lock().unwrap().len(), 1);
        // The use case committed exactly one transaction and emitted the event.
        assert_eq!(service.uow.outcomes(), [TxOutcome::Committed]);
        assert_eq!(service.events.topics(), ["bookmarks.record.created"]);
    }

    #[tokio::test]
    async fn empty_title_is_rejected_before_any_transaction() {
        let service = service();
        let result = service
            .create(CreateRecord {
                title: "   ".into(),
            })
            .await;
        assert!(result.is_err());
        // Nothing committed or emitted when the domain rule rejected the command.
        assert!(service.uow.outcomes().is_empty());
        assert!(service.events.topics().is_empty());
    }

    #[tokio::test]
    async fn list_returns_the_saved_records() {
        let service = service();
        service
            .create(CreateRecord { title: "a".into() })
            .await
            .unwrap();
        service
            .create(CreateRecord { title: "b".into() })
            .await
            .unwrap();
        let page = service.list().await.unwrap();
        assert_eq!(page.items.len(), 2, "both records are listed");
    }
}
