//! Domain layer: the entities, their rules, and the port of the repository.

use std::future::Future;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Book {
    pub id: u128,
    pub title: String,
    pub author: String,
    pub copies: u32,
    /// Copies nobody has at home.
    pub available: u32,
}

impl Book {
    /// A new book, with every copy on the shelf.
    pub fn new(id: u128, title: &str, author: &str, copies: u32) -> Result<Self, DomainError> {
        if copies == 0 {
            return Err(DomainError("a book needs at least one copy"));
        }
        Ok(Self {
            id,
            title: title.trim().to_owned(),
            author: author.trim().to_owned(),
            copies,
            available: copies,
        })
    }
}

/// One copy of a book, with a reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loan {
    pub id: u128,
    pub book: u128,
    pub reader: String,
}

/// A rule was broken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainError(pub &'static str);

impl std::fmt::Display for DomainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for DomainError {}

/// What the library may answer, in its own words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepositoryError {
    NoSuchBook,
    NoCopyLeft,
    /// This reader already has a copy.
    AlreadyLent,
    /// The library already has this title by this author.
    AlreadyListed,
    Failed(String),
}

impl std::fmt::Display for RepositoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoSuchBook => "there is no such book",
            Self::NoCopyLeft => "every copy is lent",
            Self::AlreadyLent => "this reader already has a copy",
            Self::AlreadyListed => "the library already has this book",
            Self::Failed(detail) => detail,
        })
    }
}

impl std::error::Error for RepositoryError {}

/// Where the library keeps its books.
pub trait BookRepository {
    /// Adds a book, and its author if new.
    fn add(&self, book: &Book) -> impl Future<Output = Result<(), RepositoryError>> + Send;

    /// The first `limit` books, by title.
    fn list(&self, limit: u32) -> impl Future<Output = Result<Vec<Book>, RepositoryError>> + Send;

    /// Takes one copy off the shelf and records who has it.
    fn lend(&self, loan: &Loan) -> impl Future<Output = Result<(), RepositoryError>> + Send;
}
