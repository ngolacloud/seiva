//! Application layer: the use cases, over ports. Each write is one transaction, with its
//! event in it.

use crate::domain::{Book, DomainError, Loan};
pub use crate::domain::{BookRepository, RepositoryError};
use crate::facade::{AddBook, BookDto, BookError, BookList, Books, LendBook, LoanDto};
use seiva_core::ports::{BoxError, EventPublisher, IdGenerator, PortResult, Scope, UnitOfWork};

/// How many books `list` answers.
const PAGE: u32 = 100;

/// The payload of `books.lent.v1`. An id is text: JSON numbers do not hold a `u128`.
#[derive(serde::Serialize)]
struct Lent<'a> {
    loan: String,
    book: String,
    reader: &'a str,
}

/// The library, over its ports.
pub struct BookService<R, G, U, E> {
    pub repository: R,
    pub ids: G,
    pub uow: U,
    pub events: E,
}

impl<R, G, U, E> BookService<R, G, U, E>
where
    R: BookRepository + Sync,
    G: IdGenerator,
    U: UnitOfWork,
    E: EventPublisher,
{
    async fn add(&self, cmd: &AddBook) -> PortResult<Book> {
        let id = u128::from_be_bytes(self.ids.new_id().0);
        let book = Book::new(id, &cmd.title, &cmd.author, cmd.copies)?;
        self.uow
            // seiva:allow-global — one library, with no tenants
            .transaction(Scope::Global, || async {
                Ok(self.repository.add(&book).await?)
            })
            .await?;
        Ok(book)
    }

    async fn lend_one(&self, cmd: LendBook) -> PortResult<Loan> {
        let loan = Loan {
            id: u128::from_be_bytes(self.ids.new_id().0),
            book: cmd.book,
            reader: cmd.reader.trim().to_owned(),
        };
        let event = serde_json::to_vec(&Lent {
            loan: loan.id.to_string(),
            book: loan.book.to_string(),
            reader: &loan.reader,
        })?;
        self.uow
            // seiva:allow-global — one library, with no tenants
            .transaction(Scope::Global, || async {
                self.repository.lend(&loan).await?;
                self.events.publish("books.lent.v1", &event).await
            })
            .await?;
        Ok(loan)
    }
}

impl<R, G, U, E> Books for BookService<R, G, U, E>
where
    R: BookRepository + Sync,
    G: IdGenerator,
    U: UnitOfWork,
    E: EventPublisher,
{
    async fn create(&self, cmd: AddBook) -> Result<BookDto, BookError> {
        self.add(&cmd).await.map(dto).map_err(answer)
    }

    async fn list(&self) -> Result<BookList, BookError> {
        let books = self.repository.list(PAGE).await;
        let books = books.map_err(|error| answer(error.into()))?;
        Ok(BookList {
            items: books.into_iter().map(dto).collect(),
        })
    }

    async fn lend(&self, cmd: LendBook) -> Result<LoanDto, BookError> {
        let loan = self.lend_one(cmd).await.map_err(answer)?;
        Ok(LoanDto { id: loan.id })
    }
}

fn dto(book: Book) -> BookDto {
    BookDto {
        id: book.id,
        title: book.title,
        author: book.author,
        copies: book.copies,
        available: book.available,
    }
}

/// The error of a use case as the contract words it, by type.
fn answer(error: BoxError) -> BookError {
    if let Some(rule) = error.downcast_ref::<DomainError>() {
        return BookError::Invalid(rule.to_string());
    }
    match error.downcast_ref::<RepositoryError>() {
        Some(RepositoryError::NoSuchBook) => BookError::NotFound,
        Some(
            state @ (RepositoryError::NoCopyLeft
            | RepositoryError::AlreadyLent
            | RepositoryError::AlreadyListed),
        ) => BookError::Conflict(state.to_string()),
        _ => {
            tracing::error!(%error, "books: internal error mapped to 500");
            BookError::Internal
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use seiva_core::testing::{
        InMemoryUnitOfWork, RecordingEventPublisher, SequenceIdGenerator, TxOutcome,
    };

    /// A library that gives every loan the same answer.
    struct Answers(Result<(), RepositoryError>);

    impl BookRepository for Answers {
        async fn add(&self, _: &Book) -> Result<(), RepositoryError> {
            self.0.clone()
        }

        async fn list(&self, _: u32) -> Result<Vec<Book>, RepositoryError> {
            Ok(Vec::new())
        }

        async fn lend(&self, _: &Loan) -> Result<(), RepositoryError> {
            self.0.clone()
        }
    }

    async fn lend(
        answer: Result<(), RepositoryError>,
    ) -> (Result<LoanDto, BookError>, Vec<TxOutcome>, usize) {
        let service = BookService {
            repository: Answers(answer),
            ids: SequenceIdGenerator::new(),
            uow: InMemoryUnitOfWork::new(),
            events: RecordingEventPublisher::new(),
        };
        let cmd = LendBook {
            book: 7,
            reader: "Ana".into(),
        };
        let said = service.lend(cmd).await;
        (said, service.uow.outcomes(), service.events.topics().len())
    }

    #[tokio::test]
    async fn a_loan_is_one_transaction_with_its_event() {
        let (said, outcomes, events) = lend(Ok(())).await;
        assert_eq!(said, Ok(LoanDto { id: 1 }));
        assert_eq!((outcomes, events), (vec![TxOutcome::Committed], 1));
    }

    #[tokio::test]
    async fn each_refusal_has_its_own_answer_and_no_event() {
        for (error, wanted) in [
            (RepositoryError::NoSuchBook, BookError::NotFound),
            (
                RepositoryError::NoCopyLeft,
                BookError::Conflict("every copy is lent".into()),
            ),
            (
                RepositoryError::Failed("password".into()),
                BookError::Internal,
            ),
        ] {
            let (said, outcomes, events) = lend(Err(error)).await;
            assert_eq!(said, Err(wanted));
            assert_eq!((outcomes, events), (vec![TxOutcome::RolledBack], 0));
        }
    }
}
