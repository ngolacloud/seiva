//! The DuckDB adapter behind the analytical read port (ADR 0057, D2).
//!
//! The port in `seiva-core` says a question is **a name and its arguments**.
//! This is the half that knows what each name means: a registry of named
//! statements, the parameters each one takes and in what order, and the
//! conversion from DuckDB's types into the port's [`Value`].
//!
//! Why the registry is here and not in the use case: SQL is engine-shaped, and
//! the application layer naming its own dialect is the coupling the port exists
//! to prevent. The price is one line of infrastructure per question. What that
//! line buys is a single place where every question can be made to obey D5
//! (read-only over anything DuckDB did not create) and, later, D6 (every
//! destination through the egress guard) — rather than each use case obeying
//! them on its honour.
//!
//! DuckDB's Rust API is **blocking** and the port is `async`, so each question
//! runs on a blocking thread. The engine is shared behind a `Mutex`, which is
//! the honest shape: measured in ADR 0057's own research, DuckDB is one
//! reader-writer process, and pretending otherwise with a pool would only move
//! the contention somewhere harder to see.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use seiva_core::ports::{AnalyticalQueries, Answer, PortResult, Question, Value};

use crate::bulk::Engine;

/// One registered question: the statement, and the parameters it takes.
#[derive(Clone, Debug)]
struct Registered {
    sql: String,
    parameters: Vec<String>,
}

/// Why a question could not be answered.
#[derive(Debug, thiserror::Error)]
pub enum AskError {
    /// No question is registered under that name.
    #[error("no question is registered as `{asked}`; this adapter knows: {known}")]
    Unknown {
        /// The name that was asked.
        asked: String,
        /// What is registered, sorted, or `nothing`.
        known: String,
    },
    /// The arguments given do not match the ones the question takes.
    #[error("`{question}` takes ({takes}) but was asked with ({given})")]
    Arguments {
        /// The question's name.
        question: String,
        /// The parameters it declares, in order.
        takes: String,
        /// The argument names given, in order.
        given: String,
    },
    /// A value the port can hold but DuckDB will not take as it stands.
    #[error("`{question}`: the argument `{parameter}` cannot be bound: {reason}")]
    Unbindable {
        /// The question's name.
        question: String,
        /// Which parameter.
        parameter: String,
        /// Why not.
        reason: String,
    },
    /// A column type DuckDB returned that the port has no `Value` for.
    #[error("`{question}`: column `{column}` came back as {kind}, which this port cannot carry")]
    Uncarryable {
        /// The question's name.
        question: String,
        /// Which column.
        column: String,
        /// What DuckDB called it.
        kind: String,
    },
    /// The engine refused, or the answer did not hold together.
    #[error("`{question}` failed: {source}")]
    Failed {
        /// The question's name.
        question: String,
        /// What went wrong.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

/// The questions this deployment answers, and the DuckDB engine that answers
/// them.
///
/// Built once at composition time and handed to use cases as
/// `Arc<dyn AnalyticalQueries>`.
pub struct Analytics {
    engine: Arc<Mutex<Engine>>,
    questions: Arc<HashMap<String, Registered>>,
}

impl std::fmt::Debug for Analytics {
    /// The question NAMES, never their SQL and never the engine. A deployment's
    /// statements are not secret, but a log line is not where they belong.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut names: Vec<&str> = self.questions.keys().map(String::as_str).collect();
        names.sort_unstable();
        f.debug_struct("Analytics")
            .field("questions", &names)
            .finish_non_exhaustive()
    }
}

/// Builds an [`Analytics`].
pub struct AnalyticsBuilder {
    engine: Engine,
    questions: HashMap<String, Registered>,
}

impl AnalyticsBuilder {
    /// Register a question.
    ///
    /// `sql` uses `?` placeholders; `parameters` names them **in the order the
    /// placeholders appear**. The names are what a use case passes, and the
    /// order is what this adapter binds by — so the two must agree, and a
    /// question asked with the wrong names is refused rather than bound
    /// crookedly.
    #[must_use]
    pub fn question(
        mut self,
        name: impl Into<String>,
        sql: impl Into<String>,
        parameters: &[&str],
    ) -> Self {
        self.questions.insert(
            name.into(),
            Registered {
                sql: sql.into(),
                parameters: parameters.iter().map(|p| (*p).to_owned()).collect(),
            },
        );
        self
    }

    /// Finish.
    #[must_use]
    pub fn build(self) -> Analytics {
        Analytics {
            engine: Arc::new(Mutex::new(self.engine)),
            questions: Arc::new(self.questions),
        }
    }
}

impl Analytics {
    /// Start building, over an engine the caller has already set up — attached
    /// its read-only stores, imported its Parquet, whatever this deployment
    /// answers from.
    #[must_use]
    pub fn over(engine: Engine) -> AnalyticsBuilder {
        AnalyticsBuilder {
            engine,
            questions: HashMap::new(),
        }
    }

    /// The names this adapter answers, sorted.
    #[must_use]
    pub fn questions(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.questions.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
    }

    /// Resolve and run, synchronously. The async port wraps this.
    ///
    /// # Errors
    ///
    /// [`AskError`], in the order the checks happen: unknown name, then
    /// arguments, then the engine.
    pub fn ask_blocking(&self, question: &Question) -> Result<Answer, AskError> {
        let registered = self.questions.get(question.name()).ok_or_else(|| {
            let mut known: Vec<&str> = self.questions.keys().map(String::as_str).collect();
            known.sort_unstable();
            AskError::Unknown {
                asked: question.name().to_owned(),
                known: if known.is_empty() {
                    "nothing".to_owned()
                } else {
                    known.join(", ")
                },
            }
        })?;

        let given: Vec<&str> = question
            .arguments()
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        if given != registered.parameters {
            return Err(AskError::Arguments {
                question: question.name().to_owned(),
                takes: registered.parameters.join(", "),
                given: given.join(", "),
            });
        }

        let bound = question
            .arguments()
            .iter()
            .map(|(name, value)| {
                bind(value).map_err(|reason| AskError::Unbindable {
                    question: question.name().to_owned(),
                    parameter: name.clone(),
                    reason,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let engine = self
            .engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        run(
            engine.connection(),
            &registered.sql,
            &bound,
            question.name(),
        )
    }
}

#[async_trait]
impl AnalyticalQueries for Analytics {
    /// Answer on a blocking thread, because DuckDB's API is blocking and an
    /// analytical scan is exactly the kind of work that must not sit on a
    /// runtime worker.
    async fn ask(&self, question: &Question) -> PortResult<Answer> {
        let me = Self {
            engine: Arc::clone(&self.engine),
            questions: Arc::clone(&self.questions),
        };
        let question = question.clone();
        tokio::task::spawn_blocking(move || me.ask_blocking(&question))
            .await
            .map_err(|joined| -> seiva_core::ports::BoxError { Box::new(joined) })?
            .map_err(|error| -> seiva_core::ports::BoxError { Box::new(error) })
    }
}

/// A port value as something DuckDB can bind.
///
/// Every variant is carried as itself. A decimal is **not** approximated into an
/// `f64` on the way in — that would be the silent wrong answer the port's
/// `Decimal` variant exists to prevent, and it would be worse here than in an
/// answer, because a filter bound to 123.45000000000001 silently selects the
/// wrong rows. An instant goes as microseconds since the epoch, which is
/// DuckDB's own `TIMESTAMP` resolution, so no rounding happens either.
fn bind(value: &Value) -> Result<duckdb::types::Value, String> {
    use duckdb::types::{Decimal, TimeUnit, Value as Db};
    Ok(match value {
        Value::Null => Db::Null,
        Value::Bool(b) => Db::Boolean(*b),
        Value::Int(n) => Db::BigInt(*n),
        Value::Float(f) => Db::Double(*f),
        Value::Text(text) => Db::Text(text.clone()),
        Value::Bytes(bytes) => Db::Blob(bytes.clone()),
        Value::Decimal { units, scale } => {
            let scale = u8::try_from(*scale)
                .map_err(|_| format!("a scale of {scale} is past DuckDB's 38 digits"))?;
            Db::Decimal(
                Decimal::new(Decimal::MAX_WIDTH, scale, *units)
                    .map_err(|error| error.to_string())?,
            )
        }
        Value::Instant(at) => {
            let since_epoch = at
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| "an instant before 1970 has no TIMESTAMP spelling here".to_owned())?;
            let micros = i64::try_from(since_epoch.as_micros())
                .map_err(|_| "an instant past the year 294247".to_owned())?;
            Db::Timestamp(TimeUnit::Microsecond, micros)
        }
    })
}

/// Run one statement and read the whole answer.
///
/// The answer is read into memory in full, which is the right trade for this
/// port and the wrong one for a bulk export: a report's result is small by
/// definition, and a scan that is not belongs in `COPY TO` (D4) rather than in a
/// use case's `Vec`.
fn run(
    connection: &duckdb::Connection,
    sql: &str,
    bound: &[duckdb::types::Value],
    asked: &str,
) -> Result<Answer, AskError> {
    let failed = |source: duckdb::Error| AskError::Failed {
        question: asked.to_owned(),
        source: Box::new(source),
    };

    let mut statement = connection.prepare(sql).map_err(failed)?;
    let parameters: Vec<&dyn duckdb::ToSql> = bound
        .iter()
        .map(|value| value as &dyn duckdb::ToSql)
        .collect();
    let mut rows = statement.query(parameters.as_slice()).map_err(failed)?;

    let mut columns: Vec<String> = Vec::new();
    let mut answer_rows: Vec<Vec<Value>> = Vec::new();
    while let Some(row) = rows.next().map_err(failed)? {
        if columns.is_empty() {
            columns = row.as_ref().column_names();
        }
        let mut cells = Vec::with_capacity(columns.len());
        for (index, name) in columns.iter().enumerate() {
            let raw: duckdb::types::Value = row.get(index).map_err(failed)?;
            cells.push(carry(raw).ok_or_else(|| AskError::Uncarryable {
                question: asked.to_owned(),
                column: name.clone(),
                kind: "a type with no port equivalent".to_owned(),
            })?);
        }
        answer_rows.push(cells);
    }

    // No rows means no row to read the column names from, so they come from the
    // statement itself. An empty answer still has to carry them: a report cannot
    // render an empty table without its headings.
    if columns.is_empty() {
        columns = statement.column_names();
    }

    Answer::new(columns, answer_rows).map_err(|ragged| AskError::Failed {
        question: asked.to_owned(),
        source: Box::new(ragged),
    })
}

/// A DuckDB value as a port value, or `None` when the port has no shape for it.
///
/// The integer families collapse into `Int` **only when the number fits**. A
/// `HUGEINT` past `i64` comes back `None` rather than wrapped or saturated: a
/// report that silently answers `i64::MAX` is worse than one that fails.
fn carry(value: duckdb::types::Value) -> Option<Value> {
    use duckdb::types::Value as Db;
    Some(match value {
        Db::Null => Value::Null,
        Db::Boolean(b) => Value::Bool(b),
        Db::TinyInt(n) => Value::Int(i64::from(n)),
        Db::SmallInt(n) => Value::Int(i64::from(n)),
        Db::Int(n) => Value::Int(i64::from(n)),
        Db::BigInt(n) => Value::Int(n),
        Db::UTinyInt(n) => Value::Int(i64::from(n)),
        Db::USmallInt(n) => Value::Int(i64::from(n)),
        Db::UInt(n) => Value::Int(i64::from(n)),
        Db::UBigInt(n) => Value::Int(i64::try_from(n).ok()?),
        Db::HugeInt(n) => Value::Int(i64::try_from(n).ok()?),
        Db::UHugeInt(n) => Value::Int(i64::try_from(n).ok()?),
        Db::Float(f) => Value::Float(f64::from(f)),
        Db::Double(f) => Value::Float(f),
        Db::Decimal(decimal) => Value::Decimal {
            units: decimal.value(),
            scale: u32::from(decimal.scale()),
        },
        Db::Timestamp(unit, count) => Value::Instant(instant(unit, count)?),
        Db::Text(text) | Db::Enum(text) => Value::Text(text),
        Db::Blob(bytes) | Db::Geometry(bytes) => Value::Bytes(bytes),
        // Dates, times and the nested shapes (list, struct, map, array, union)
        // have no port equivalent. A deployment that needs one casts in its own
        // SQL, where the choice of spelling is visible.
        Db::Date32(_)
        | Db::Time64(_, _)
        | Db::List(_)
        | Db::Struct(_)
        | Db::Array(_)
        | Db::Map(_)
        | Db::Union(_) => return None,
        // `duckdb::types::Value` grows between releases, and the catch-all is
        // the safe side to fall on: a type this adapter has never seen becomes a
        // refusal, not a guess. The named arms above are what we have decided
        // about; this one is what we have not.
        _ => return None,
    })
}

/// A DuckDB timestamp as a `SystemTime`.
fn instant(unit: duckdb::types::TimeUnit, count: i64) -> Option<std::time::SystemTime> {
    use duckdb::types::TimeUnit;
    let nanos: i128 = i128::from(count)
        * match unit {
            TimeUnit::Second => 1_000_000_000,
            TimeUnit::Millisecond => 1_000_000,
            TimeUnit::Microsecond => 1_000,
            TimeUnit::Nanosecond => 1,
        };
    let since_epoch = u64::try_from(nanos / 1_000_000_000).ok()?;
    let rest = u32::try_from(nanos.rem_euclid(1_000_000_000)).ok()?;
    std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(since_epoch, rest))
}
