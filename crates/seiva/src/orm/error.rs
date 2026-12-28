//! What the ORM can refuse, and why.
//!
//! The split that matters here is between errors the *query compiler* raises and
//! errors the *database* raises. The compiler's errors all name a model, a field
//! or a lookup, because the compiler's whole job is to reject a name that is not
//! in the registry before it ever reaches SQL. That is the guarantee the dynamic front end
//! leans on: a model name typed by a human is validated against metadata, never
//! interpolated into a statement.

use thiserror::Error;

/// Every way an ORM call can fail.
#[derive(Debug, Error)]
pub enum Error {
    /// No model with that name was registered. Carries the name as typed so the
    /// dynamic can say "did you mean" without a second lookup.
    #[error("unknown model `{0}`")]
    UnknownModel(String),

    #[error("model `{model}` has no field `{field}`")]
    UnknownField { model: String, field: String },

    /// A lookup path kept going after a field that is not a foreign key, e.g.
    /// `name__slug` where `name` is text.
    #[error("`{path}`: `{segment}` is not a relation, so the path cannot continue through it")]
    NotARelation { path: String, segment: String },

    /// A path ended on a foreign key with no lookup, e.g. `tenant__`.
    #[error("`{path}` ends on a relation; name a field of `{model}` or use `{path}` with `exact`")]
    DanglingRelation { path: String, model: String },

    #[error("unknown lookup `{lookup}` (on `{path}`)")]
    UnknownLookup { lookup: String, path: String },

    /// `range` wants two bounds, `in` wants at least one, the rest want exactly one.
    #[error("lookup `{lookup}` on `{path}` takes {want} value(s), got {got}")]
    LookupArity {
        lookup: &'static str,
        path: String,
        want: &'static str,
        got: usize,
    },

    /// `get()` found nothing. Django raises `DoesNotExist`; the name is kept.
    #[error("{model} matching the query does not exist")]
    DoesNotExist { model: String },

    /// `get()` found more than one. Reports the count, because "2" and "4000"
    /// call for very different reactions from whoever is holding the dynamic front end.
    #[error("get() returned {count} {model} rows, where exactly one was expected")]
    MultipleObjectsReturned { model: String, count: usize },

    /// A column came back as a type the field metadata did not predict.
    #[error("column `{column}` is not a {want}")]
    UnexpectedColumnType { column: String, want: &'static str },

    /// The database said no, with its SQLSTATE and its message.
    #[error("database: {0}")]
    Db(String),

    /// The connection failed, or could not be opened.
    #[error("connection: {0}")]
    Connection(String),

    /// Every connection of the pool stayed busy for as long as it is configured to wait.
    /// The process is asking for more than the pool has; asking again adds to it.
    #[error("connection pool exhausted: {0}")]
    PoolExhausted(String),

    /// A wrong use of the ORM: a model or a call that cannot mean anything.
    #[error("{0}")]
    Config(String),

    /// A unique constraint refused the write. Usually a `409` at the edge.
    #[error("{message}")]
    Unique {
        /// The constraint, as PostgreSQL names it.
        constraint: Option<String>,
        /// What PostgreSQL said.
        message: String,
    },

    /// The transaction met a concurrent one it cannot be ordered with, or a deadlock. Run
    /// it again from the start, as [`serializable`](crate::orm::serializable) does.
    #[error("serialization failure: {0}")]
    Serialization(String),

    /// A `select_for_update().nowait()` found the row locked.
    #[error("row locked: {0}")]
    LockNotAvailable(String),

    /// A statement ran with no transaction, no [`Database::scope`] and no installed
    /// default.
    ///
    /// [`Database::scope`]: crate::orm::Database::scope
    #[error("no database: call Database::install at startup, or run inside Database::scope or a unit of work")]
    NoDatabase,

    /// A statement for one database, inside a transaction of another.
    #[error("a transaction of another database is open: one transaction never spans two")]
    AnotherDatabase,

    /// A nested transaction was dropped halfway, so the whole one was rolled back.
    #[error("the transaction is gone: a nested one was dropped before it ended")]
    TransactionLost,

    /// A statement failed inside the transaction, and the code went on as if it had not.
    /// PostgreSQL answers a commit then by rolling back, without an error.
    #[error("the transaction was rolled back: a statement in it failed and its error was ignored")]
    TransactionAborted,

    /// The connection was lost while the transaction was being committed, so the data may have
    /// been kept or not. Look before repeating the work.
    #[error("the commit was not confirmed, so the data may have been kept or not: {0}")]
    CommitUnknown(String),

    /// An optimistic-concurrency check failed: the row's version moved under the
    /// writer's feet between read and write, so the update touched no row. The
    /// caller re-reads and retries. `actual` is the version now in the database,
    /// or `None` when the row is gone entirely.
    #[error("version conflict on {model}: expected version {expected}, found {actual:?}")]
    Conflict {
        model: String,
        expected: i64,
        actual: Option<i64>,
    },

    /// A `tenant_scoped` model was used with no [`Scope`](seiva_core::ports::Scope) in
    /// force. Refusing beats reading or writing across tenants.
    #[error("model `{0}` is tenant-scoped but no tenant is in scope (run it in a unit of work, or in with_scope)")]
    TenantScopeMissing(&'static str),

    /// The server cancelled the statement: its `statement_timeout` ran out.
    #[error("statement timed out: {0}")]
    Timeout(String),
}

impl Error {
    /// Whether the same transaction, run again from the start, may succeed.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(self, Error::Serialization(_))
    }
}

/// The ORM's result type.
pub type Result<T> = std::result::Result<T, Error>;

impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        match e {
            sqlx::Error::Database(db) => {
                let code = db.code().unwrap_or_default().into_owned();
                let mut message = format!("[{code}] {}", db.message());
                let constraint = db.constraint().map(str::to_owned);
                if let Some(name) = &constraint {
                    message.push_str(&format!(" (constraint `{name}`)"));
                }
                classify(&code, message, constraint)
            }
            sqlx::Error::PoolTimedOut => Error::PoolExhausted(e.to_string()),
            sqlx::Error::Io(_)
            | sqlx::Error::Tls(_)
            | sqlx::Error::PoolClosed
            | sqlx::Error::WorkerCrashed => Error::Connection(e.to_string()),
            other => Error::Db(other.to_string()),
        }
    }
}

/// Which error a SQLSTATE is.
fn classify(code: &str, message: String, constraint: Option<String>) -> Error {
    match code {
        "23505" => Error::Unique {
            constraint,
            message,
        },
        // `serialization_failure` and `deadlock_detected`: the same cure for both.
        "40001" | "40P01" => Error::Serialization(message),
        "55P03" => Error::LockNotAvailable(message),
        "57014" => Error::Timeout(message),
        // What a pooler in transaction mode does to prepared statements: the one we
        // prepared is on another connection, or somebody else's is on this one.
        "26000" | "42P05" => Error::Config(format!(
            "{message}: a pooler in transaction mode (PgBouncer) does not keep prepared \
             statements; connect with `statement_cache_capacity(0)`"
        )),
        _ => Error::Db(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sqlstate_a_caller_can_act_on_has_its_own_variant() {
        let of = |code| classify(code, String::new(), None);
        assert!(matches!(of("23505"), Error::Unique { .. }));
        assert!(matches!(of("40001"), Error::Serialization(_)));
        assert!(matches!(of("40P01"), Error::Serialization(_)));
        assert!(matches!(of("55P03"), Error::LockNotAvailable(_)));
        assert!(matches!(of("57014"), Error::Timeout(_)));
        assert!(matches!(of("26000"), Error::Config(_)));
        assert!(matches!(of("42P01"), Error::Db(_)));
    }

    #[test]
    fn only_a_serialization_failure_is_worth_running_again() {
        assert!(classify("40P01", String::new(), None).is_retryable());
        assert!(!classify("23505", String::new(), None).is_retryable());
        assert!(!Error::PoolExhausted(String::new()).is_retryable());
    }

    #[test]
    fn messages_name_the_thing_that_was_wrong() {
        let e = Error::UnknownField {
            model: "Tenant".into(),
            field: "slog".into(),
        };
        assert_eq!(e.to_string(), "model `Tenant` has no field `slog`");

        let e = Error::MultipleObjectsReturned {
            model: "Tenant".into(),
            count: 3,
        };
        assert!(e.to_string().contains('3'));
    }
}
