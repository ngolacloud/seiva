//! Infrastructure layer: the library in PostgreSQL, through `seiva::orm`.
//!
//! Nothing here opens a transaction. A write joins the one the use case opened with
//! `SqlxUnitOfWork`, where its event goes too.

mod models;

use crate::domain::{Book, BookRepository, Loan, RepositoryError};
use models::{author, book};
use seiva::orm::prelude::*;
use seiva::orm::types::Uuid;
// The prelude has a `Result` of its own, for the errors of the ORM.
use std::result::Result;

/// The library in PostgreSQL.
#[derive(Clone)]
pub struct OrmBookRepository {
    database: Database,
}

impl OrmBookRepository {
    /// Reads go to `database`; writes join the transaction of the use case.
    pub fn new(database: Database) -> Self {
        Self { database }
    }
}

fn failed(error: impl std::fmt::Display) -> RepositoryError {
    RepositoryError::Failed(error.to_string())
}

/// A constraint that refuses a write is an answer of the library, not a failure.
fn or_taken(error: Error, taken: RepositoryError) -> RepositoryError {
    match error {
        Error::Unique { .. } => taken,
        other => failed(other),
    }
}

/// A row read with its author, as the domain sees it.
fn book_from(row: models::Book) -> Result<Book, RepositoryError> {
    let author = row.author.get().ok_or_else(|| failed("no author joined"))?;
    Ok(Book {
        id: row.id.as_u128(),
        author: author.name.clone(),
        title: row.title,
        copies: u32::try_from(row.copies).map_err(failed)?,
        available: u32::try_from(row.available).map_err(failed)?,
    })
}

impl BookRepository for OrmBookRepository {
    async fn add(&self, new: &Book) -> Result<(), RepositoryError> {
        let copies = i32::try_from(new.copies).map_err(failed)?;
        let write = async {
            // Two books by one new author, at the same time, make one author: the loser of
            // the race reads the row of the winner.
            let (author, _) = models::Author::objects()
                .get_or_create(
                    author::name.eq(new.author.as_str()),
                    models::NewAuthor {
                        id: Uuid::from_u128(new.id),
                        name: new.author.clone(),
                    },
                )
                .await
                .map_err(failed)?;
            models::Book::objects()
                .create(models::NewBook {
                    id: Uuid::from_u128(new.id),
                    author: author.as_fk(),
                    title: new.title.clone(),
                    copies,
                    available: copies,
                })
                .await
                .map_err(|e| or_taken(e, RepositoryError::AlreadyListed))
        };
        self.database.scope(write).await.map(drop)
    }

    async fn list(&self, limit: u32) -> Result<Vec<Book>, RepositoryError> {
        // One query: the author comes in a join, not in a query for each book.
        let books = models::Book::objects()
            .select_related("author")
            .order_by([book::title.asc(), book::id.asc()])
            .limit(i64::from(limit))
            .all();
        let rows = self.database.scope(books).await.map_err(failed)?;
        rows.into_iter().map(book_from).collect()
    }

    async fn lend(&self, loan: &Loan) -> Result<(), RepositoryError> {
        let id = Uuid::from_u128(loan.book);
        let write = async {
            // The rule is in the WHERE, so the database judges it on the row it has locked.
            // Reading `available` first and saving it later would lend one copy twice.
            let this = models::Book::objects().filter(book::id.eq(id));
            let taken = this
                .clone()
                .filter(book::available.gt(0))
                .update(vec![book::available.set(F::col("available") - 1)])
                .await
                .map_err(failed)?;
            if taken == 0 {
                return Err(if this.exists().await.map_err(failed)? {
                    RepositoryError::NoCopyLeft
                } else {
                    RepositoryError::NoSuchBook
                });
            }
            models::Loan::objects()
                .create(models::NewLoan {
                    id: Uuid::from_u128(loan.id),
                    book: ForeignKey::from_id(Value::Uuid(id)),
                    reader: loan.reader.clone(),
                })
                .await
                // The transaction rolls back, and the copy is on the shelf again.
                .map_err(|e| or_taken(e, RepositoryError::AlreadyLent))
        };
        self.database.scope(write).await.map(drop)
    }
}
