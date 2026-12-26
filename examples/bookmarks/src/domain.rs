//! Domain layer: entities, value objects, rules AND the repository port.
//!
//! Depends on nothing but `shared/kernel` and std. The rule — a record's title
//! must not be empty — lives here, and so does the REPOSITORY PORT: classic DDD
//! puts the repository interface in the domain (its ubiquitous language), framed
//! in a DOMAIN error, not the framework's (ADR 0003). The application adapts it
//! to the cross-cutting `seiva-core`. Must NOT depend on any other layer, the
//! framework or an ORM.

use std::future::Future;

/// A record. Construct it through [`Record::new`] so the rule is enforced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The record's identifier.
    pub id: u128,
    /// The record's title.
    pub title: String,
}

impl Record {
    /// Creates a record, rejecting an empty or whitespace-only title.
    pub fn new(id: u128, title: impl Into<String>) -> Result<Self, DomainError> {
        let title = title.into();
        if title.trim().is_empty() {
            return Err(DomainError::EmptyTitle);
        }
        Ok(Self { id, title })
    }
}

/// A domain rule was violated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainError {
    /// The record's title was empty or whitespace only.
    EmptyTitle,
}

impl std::fmt::Display for DomainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DomainError::EmptyTitle => write!(f, "record title must not be empty"),
        }
    }
}

impl std::error::Error for DomainError {}

/// A repository operation failed. A DOMAIN-level error: the repository is part
/// of the domain's language, so it speaks in domain terms, not the framework's.
/// The application maps it to `seiva_core::ports::PortResult` at the use-case boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryError(pub String);

impl std::fmt::Display for RepositoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RepositoryError {}

/// Outbound repository port, in the domain's language (classic DDD — the
/// repository interface lives in the domain, ADR 0003). Implemented in
/// `infrastructure`; the application adapts its [`RepositoryError`] to the
/// framework's `PortResult`. The future is `Send` so the use case can `.await`
/// it inside a `UnitOfWork::transaction` on a multi-threaded runtime.
pub trait RecordRepository {
    /// Persists a record.
    fn save(&self, record: &Record) -> impl Future<Output = Result<(), RepositoryError>> + Send;

    /// Lists all records, ordered by id. Pagination arrives in a later slice; the
    /// read path exists now so the module exposes a `list` route.
    fn list(&self) -> impl Future<Output = Result<Vec<Record>, RepositoryError>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_title() {
        assert_eq!(Record::new(1, "   "), Err(DomainError::EmptyTitle));
        assert!(Record::new(1, "hello").is_ok());
    }
}
