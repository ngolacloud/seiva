//! Facade layer: the module's versioned contract and its wire DTOs.
#![allow(async_fn_in_trait)]

use seiva_core::wire::{Problem, Validate, ValidationError};
use seiva_core::{facade, WireSchema};
use serde::{Deserialize, Serialize};

/// The body of `create`.
#[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]
pub struct AddBook {
    pub title: String,
    pub author: String,
    /// How many copies the library has.
    pub copies: u32,
}

impl Validate for AddBook {
    fn validate(&self) -> Result<(), ValidationError> {
        text("title", &self.title, 200)?;
        text("author", &self.author, 120)?;
        if self.copies > 10_000 {
            return Err(ValidationError::new("copies must be at most 10000"));
        }
        Ok(())
    }
}

/// The body of `lend`.
#[derive(Debug, Clone, Deserialize, Serialize, WireSchema)]
pub struct LendBook {
    /// The id of the book.
    pub book: u128,
    pub reader: String,
}

impl Validate for LendBook {
    fn validate(&self) -> Result<(), ValidationError> {
        text("reader", &self.reader, 120)
    }
}

fn text(field: &str, value: &str, longest: usize) -> Result<(), ValidationError> {
    if value.trim().is_empty() || value.chars().count() > longest || value.contains('\0') {
        let rule = format!("{field} must have between 1 and {longest} characters");
        return Err(ValidationError::new(rule));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, WireSchema)]
pub struct BookDto {
    pub id: u128,
    pub title: String,
    pub author: String,
    pub copies: u32,
    /// Copies nobody has at home.
    pub available: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, WireSchema)]
pub struct BookList {
    pub items: Vec<BookDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, WireSchema)]
pub struct LoanDto {
    pub id: u128,
}

/// One variant for each way the contract can fail: the type decides the status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BookError {
    /// A rule of the domain. `422`.
    Invalid(String),
    /// `404`.
    NotFound,
    /// The state of the library refuses it: no copy left, or lent already. `409`.
    Conflict(String),
    /// Logged, and never explained to the caller. `500`.
    Internal,
}

impl std::fmt::Display for BookError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(detail) | Self::Conflict(detail) => f.write_str(detail),
            Self::NotFound => f.write_str("there is no such book"),
            Self::Internal => f.write_str("an internal error occurred"),
        }
    }
}

impl std::error::Error for BookError {}

impl From<BookError> for Problem {
    fn from(error: BookError) -> Self {
        let detail = error.to_string();
        match error {
            BookError::Invalid(_) => Problem::unprocessable_entity(detail),
            BookError::NotFound => Problem::not_found(detail),
            BookError::Conflict(_) => Problem::conflict(detail),
            BookError::Internal => Problem::internal(detail),
        }
    }
}

/// The library's contract.
#[facade(version = "v1")]
pub trait Books {
    /// Add a book (`POST /v1/books`).
    #[requires("books.create")]
    async fn create(&self, cmd: AddBook) -> Result<BookDto, BookError>;

    /// The books, by title (`GET /v1/books`).
    #[requires("books.read")]
    async fn list(&self) -> Result<BookList, BookError>;

    /// Lend one copy to a reader (`POST /v1/books/lend`).
    #[requires("books.lend")]
    async fn lend(&self, cmd: LendBook) -> Result<LoanDto, BookError>;
}
