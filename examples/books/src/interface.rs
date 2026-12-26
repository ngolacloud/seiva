//! Interface layer: the contract over HTTP. The composition root chooses the adapters.

use std::sync::Arc;

use crate::application::{BookRepository, BookService};
use crate::facade::{AddBook, BookDto, BookError, BookList, Books, BooksFacade, LendBook, LoanDto};
use seiva::controller;
use seiva_core::ports::{EventPublisher, IdGenerator, UnitOfWork};

/// The library over HTTP: `books_router(BooksController::new(..))`.
pub struct BooksController<R, G, U, E>(Arc<BookService<R, G, U, E>>);

// By hand: a derive would ask every port to be `Clone`.
impl<R, G, U, E> Clone for BooksController<R, G, U, E> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<R, G, U, E> BooksController<R, G, U, E> {
    pub fn new(repository: R, ids: G, uow: U, events: E) -> Self {
        Self(Arc::new(BookService {
            repository,
            ids,
            uow,
            events,
        }))
    }
}

#[controller]
impl<R, G, U, E> Books for BooksController<R, G, U, E>
where
    R: BookRepository + Send + Sync + 'static,
    G: IdGenerator + Send + Sync + 'static,
    U: UnitOfWork + Send + Sync + 'static,
    E: EventPublisher + Send + Sync + 'static,
{
    async fn create(&self, cmd: AddBook) -> Result<BookDto, BookError> {
        self.0.create(cmd).await
    }

    async fn list(&self) -> Result<BookList, BookError> {
        self.0.list().await
    }

    async fn lend(&self, cmd: LendBook) -> Result<LoanDto, BookError> {
        self.0.lend(cmd).await
    }
}
