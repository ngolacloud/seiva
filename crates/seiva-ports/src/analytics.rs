//! The analytical read port (ADR 0057, D2).
//!
//! A narrow, read-only surface for the questions a report asks. Two shapes in
//! this module carry the decisions that make it a *port* rather than a database
//! handle, and both were chosen deliberately over the obvious alternative.
//!
//! **A question is a name and its arguments, never SQL.** The obvious port would
//! take a SQL string, and it would be the end of this crate's reason to exist:
//! the application layer would be writing a dialect, and swapping the engine
//! underneath would mean rewriting use cases. Here the pure layer says
//! `consumption_report` and hands over typed arguments; the SQL lives in the
//! adapter, where the engine lives. The cost is real and is written down: a new
//! question means a line in infrastructure, not only in the use case. The
//! benefit is that infrastructure is also the one place a read-only invariant
//! (D5) or an egress guard (D6) can be applied to every question at once.
//!
//! **An answer is columns and rows of [`Value`], not a typed struct.** A
//! `FromRow`-style trait would give typed rows, but a `dyn`-compatible port does
//! not generalise over the row type without a second layer of indirection, and
//! the point of this port is to be one object a use case holds. [`Value`] is
//! small, owned and dependency-free, so this crate keeps carrying no data
//! library and the application converts into its own types at the edge.

use std::fmt;
use std::time::SystemTime;

use async_trait::async_trait;

use crate::PortResult;

/// One cell of an answer.
///
/// Deliberately small, and deliberately not `serde`: this crate imposes no
/// serialisation library on the layers above it.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// SQL `NULL`.
    Null,
    /// A boolean.
    Bool(bool),
    /// A signed integer.
    Int(i64),
    /// A floating-point number. **Not for money**: see [`Value::Decimal`].
    Float(f64),
    /// An exact decimal, as an unscaled integer and a scale — `units = 123_45`
    /// with `scale = 2` is `123.45`.
    ///
    /// Present because a report that adds up money and answers in `f64` is a
    /// report that is wrong by a cent and cannot say where. `i128` is wide
    /// enough for every DECIMAL DuckDB and Postgres can hold.
    Decimal {
        /// The value, unscaled.
        units: i128,
        /// How many digits of `units` are after the point.
        scale: u32,
    },
    /// Text.
    Text(String),
    /// Opaque bytes.
    Bytes(Vec<u8>),
    /// A point in time.
    Instant(SystemTime),
}

impl Value {
    /// Whether this is [`Value::Null`] — the question a report asks most.
    #[must_use]
    pub const fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// The integer, if this is one.
    #[must_use]
    pub const fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(n) => Some(*n),
            _ => None,
        }
    }

    /// The text, if this is text. Does **not** render a number as text: a
    /// report that silently accepts either is a report whose column changed type
    /// without anyone noticing.
    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }
}

/// A question, by the name the adapter knows it by, with its arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    name: String,
    arguments: Vec<(String, Value)>,
}

impl Question {
    /// A question with no arguments yet.
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            arguments: Vec::new(),
        }
    }

    /// Add an argument. A repeated name is kept as given, so an adapter can
    /// refuse it rather than silently take one of the two.
    #[must_use]
    pub fn with(mut self, name: impl Into<String>, value: Value) -> Self {
        self.arguments.push((name.into(), value));
        self
    }

    /// The name the adapter resolves.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Every argument, in the order they were added.
    #[must_use]
    pub fn arguments(&self) -> &[(String, Value)] {
        &self.arguments
    }

    /// The first argument under this name, if any.
    #[must_use]
    pub fn argument(&self, name: &str) -> Option<&Value> {
        self.arguments
            .iter()
            .find(|(given, _)| given == name)
            .map(|(_, value)| value)
    }
}

/// An answer: the column names, and the rows under them.
///
/// Every row is as wide as `columns`. That is an invariant and not a hope —
/// [`Answer::new`] refuses a ragged one, because a report that indexes a short
/// row either panics or reads the next column's value as its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
}

/// An answer whose rows do not all match its columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RaggedAnswer {
    /// How many columns the answer declares.
    pub columns: usize,
    /// Which row disagrees, counted from zero.
    pub row: usize,
    /// How many cells that row has.
    pub cells: usize,
}

impl fmt::Display for RaggedAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "row {} has {} cells for {} columns",
            self.row, self.cells, self.columns
        )
    }
}

impl std::error::Error for RaggedAnswer {}

impl Answer {
    /// An answer, checked.
    ///
    /// # Errors
    ///
    /// [`RaggedAnswer`] naming the first row whose width does not match.
    pub fn new(columns: Vec<String>, rows: Vec<Vec<Value>>) -> Result<Self, RaggedAnswer> {
        let width = columns.len();
        for (index, row) in rows.iter().enumerate() {
            if row.len() != width {
                return Err(RaggedAnswer {
                    columns: width,
                    row: index,
                    cells: row.len(),
                });
            }
        }
        Ok(Self { columns, rows })
    }

    /// An answer with no rows, which is an answer and not an error: "nobody
    /// used anything last month" is a report's most common true result.
    #[must_use]
    pub fn empty(columns: Vec<String>) -> Self {
        Self {
            columns,
            rows: Vec::new(),
        }
    }

    /// The column names, in order.
    #[must_use]
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// The rows, in order.
    #[must_use]
    pub fn rows(&self) -> &[Vec<Value>] {
        &self.rows
    }

    /// Where a named column sits, if it is there.
    #[must_use]
    pub fn column(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|column| column == name)
    }

    /// One cell, by row number and column name.
    ///
    /// `None` means the row or the column is not there — never a `Value::Null`
    /// standing in for "no such column", which is how a renamed column becomes a
    /// silently empty report.
    #[must_use]
    pub fn get(&self, row: usize, column: &str) -> Option<&Value> {
        let index = self.column(column)?;
        self.rows.get(row)?.get(index)
    }
}

/// The analytical read port: ask a named question, get columns and rows.
///
/// Read-only by construction — there is no method here that writes, and ADR
/// 0057's D5 keeps it that way under the adapter as well.
#[async_trait]
pub trait AnalyticalQueries: Send + Sync {
    /// Answer a question.
    ///
    /// # Errors
    ///
    /// Whatever the adapter could not do: an unknown question, an argument it
    /// does not take, or the engine's own refusal.
    async fn ask(&self, question: &Question) -> PortResult<Answer>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cells: &[Value]) -> Vec<Value> {
        cells.to_vec()
    }

    #[test]
    fn a_ragged_answer_is_refused_and_says_which_row() {
        let outcome = Answer::new(
            vec!["tenant".into(), "used".into()],
            vec![
                row(&[Value::Text("acme".into()), Value::Int(3)]),
                row(&[Value::Text("globex".into())]),
            ],
        );
        assert_eq!(
            outcome,
            Err(RaggedAnswer {
                columns: 2,
                row: 1,
                cells: 1
            })
        );
        assert_eq!(
            RaggedAnswer {
                columns: 2,
                row: 1,
                cells: 1
            }
            .to_string(),
            "row 1 has 1 cells for 2 columns"
        );
    }

    #[test]
    fn a_well_shaped_answer_is_read_by_column_name() {
        let answer = Answer::new(
            vec!["tenant".into(), "used".into()],
            vec![row(&[Value::Text("acme".into()), Value::Int(3)])],
        )
        .expect("the shape matches");

        assert_eq!(answer.get(0, "used"), Some(&Value::Int(3)));
        assert_eq!(
            answer.get(0, "tenant").and_then(Value::as_text),
            Some("acme")
        );
    }

    #[test]
    fn a_column_that_is_not_there_is_none_and_never_null() {
        // The distinction a renamed column turns on: `None` makes a report fail
        // loudly, `Some(Null)` makes it quietly report zero.
        let answer = Answer::new(
            vec!["tenant".into()],
            vec![row(&[Value::Text("acme".into())])],
        )
        .expect("the shape matches");

        assert_eq!(answer.get(0, "consumed"), None);
        assert_eq!(answer.get(9, "tenant"), None);
        // The control: the column that IS there answers.
        assert!(answer.get(0, "tenant").is_some());
    }

    #[test]
    fn a_null_cell_is_a_value_and_not_an_absence() {
        let answer =
            Answer::new(vec!["used".into()], vec![row(&[Value::Null])]).expect("the shape matches");
        assert_eq!(answer.get(0, "used"), Some(&Value::Null));
        assert!(answer.get(0, "used").expect("the cell is there").is_null());
    }

    #[test]
    fn an_accessor_does_not_convert_between_types() {
        // A report whose column changed from VARCHAR to BIGINT should find out,
        // not read `3` as `"3"`.
        assert_eq!(Value::Int(3).as_text(), None);
        assert_eq!(Value::Text("3".into()).as_int(), None);
        assert_eq!(Value::Null.as_text(), None);
        assert_eq!(Value::Null.as_int(), None);
    }

    #[test]
    fn a_decimal_keeps_its_scale_and_does_not_become_a_float() {
        // Why `Decimal` exists at all: 123.45 as an f64 is not 123.45, and a
        // report that adds a million of them cannot say where the cent went.
        let cents = Value::Decimal {
            units: 12_345,
            scale: 2,
        };
        assert_ne!(cents, Value::Float(123.45));
        let Value::Decimal { units, scale } = cents else {
            panic!("not a decimal");
        };
        assert_eq!((units, scale), (12_345, 2));
    }

    #[test]
    fn an_empty_answer_still_carries_its_columns() {
        // "Nobody used anything last month" is a true answer, and a report needs
        // the column names to render the empty table.
        let answer = Answer::empty(vec!["tenant".into(), "used".into()]);
        assert_eq!(answer.rows().len(), 0);
        assert_eq!(answer.columns(), ["tenant", "used"]);
        assert_eq!(answer.column("used"), Some(1));
    }

    #[test]
    fn a_question_keeps_its_arguments_in_order_including_repeats() {
        // A repeated name is kept rather than deduplicated, so an adapter can
        // refuse it instead of silently picking one of the two.
        let question = Question::named("consumption_report")
            .with("tenant", Value::Text("acme".into()))
            .with("since", Value::Int(17))
            .with("tenant", Value::Text("globex".into()));

        assert_eq!(question.name(), "consumption_report");
        assert_eq!(question.arguments().len(), 3);
        assert_eq!(
            question.argument("tenant"),
            Some(&Value::Text("acme".into())),
            "the first one under the name"
        );
        assert_eq!(question.argument("nope"), None);
    }
}
