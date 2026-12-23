//! The in-memory double for the analytical read port (ADR 0057, D2).
//!
//! A product's reports are decisions — which tenant is over its allowance, which
//! invoice to raise — and those decisions deserve unit tests. They do not
//! deserve a DuckDB, a Parquet file or an attached Postgres to run. Script the
//! answers, assert on the decision.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::ports::{AnalyticalQueries, Answer, PortResult, Question};
use async_trait::async_trait;

/// An [`AnalyticalQueries`] that answers from a script and records what it was
/// asked.
///
/// Cheap to clone and shares its state, like the other doubles here: hold a
/// handle, pass a clone into the handler, read back what happened.
#[derive(Clone, Default)]
pub struct ScriptedAnalytics {
    answers: Arc<Mutex<HashMap<String, Answer>>>,
    asked: Arc<Mutex<Vec<Question>>>,
}

impl ScriptedAnalytics {
    /// A double that knows no questions yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Script an answer for a question name.
    #[must_use]
    pub fn with(self, name: impl Into<String>, answer: Answer) -> Self {
        self.answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.into(), answer);
        self
    }

    /// Every question asked, in order — **including** ones with no script, so a
    /// test can see the typo it made.
    #[must_use]
    pub fn asked(&self) -> Vec<Question> {
        self.asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl AnalyticalQueries for ScriptedAnalytics {
    /// Answer from the script.
    ///
    /// An unscripted name is an **error** and not an empty answer. The
    /// difference matters more than it looks: an empty answer makes a misspelled
    /// question indistinguishable from "no data", and a report that quietly
    /// bills nobody passes every assertion a test writer forgot to make.
    ///
    /// # Errors
    ///
    /// When the question has no script, naming it and what is scripted.
    async fn ask(&self, question: &Question) -> PortResult<Answer> {
        // Recorded BEFORE the lookup, so the unknown question is visible to the
        // test that is trying to work out why it failed.
        self.asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(question.clone());

        let answers = self
            .answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        answers.get(question.name()).cloned().ok_or_else(|| {
            let mut known: Vec<&str> = answers.keys().map(String::as_str).collect();
            known.sort_unstable();
            format!(
                "no answer scripted for `{}`; this double knows: {}",
                question.name(),
                if known.is_empty() {
                    "nothing".to_owned()
                } else {
                    known.join(", ")
                }
            )
            .into()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::Value;

    fn one_row() -> Answer {
        Answer::new(
            vec!["tenant".into(), "used".into()],
            vec![vec![Value::Text("acme".into()), Value::Int(3)]],
        )
        .expect("the shape matches")
    }

    #[tokio::test]
    async fn a_scripted_question_is_answered() {
        let double = ScriptedAnalytics::new().with("consumption", one_row());
        let answer = double
            .ask(&Question::named("consumption").with("tenant", Value::Text("acme".into())))
            .await
            .expect("the script answers");
        assert_eq!(answer.get(0, "used"), Some(&Value::Int(3)));
    }

    #[tokio::test]
    async fn an_unscripted_question_fails_and_names_what_is_known() {
        let double = ScriptedAnalytics::new().with("consumption", one_row());
        let refusal = double
            .ask(&Question::named("consumtion"))
            .await
            .expect_err("a typo is not an empty answer");
        let said = refusal.to_string();
        assert!(said.contains("consumtion"), "{said}");
        assert!(said.contains("consumption"), "{said}");
    }

    #[tokio::test]
    async fn an_unscripted_question_is_still_recorded() {
        // So the test that is trying to find its typo can see it.
        let double = ScriptedAnalytics::new();
        let _ = double.ask(&Question::named("whatever")).await;
        assert_eq!(double.asked().len(), 1);
        assert_eq!(double.asked()[0].name(), "whatever");
    }

    #[tokio::test]
    async fn the_arguments_reach_the_recording() {
        let double = ScriptedAnalytics::new().with("consumption", one_row());
        double
            .ask(&Question::named("consumption").with("since", Value::Int(17)))
            .await
            .expect("the script answers");
        assert_eq!(
            double.asked()[0].argument("since"),
            Some(&Value::Int(17)),
            "a report's decision depends on what it asked, not only on the answer"
        );
    }

    #[tokio::test]
    async fn a_clone_shares_the_recording() {
        let double = ScriptedAnalytics::new().with("consumption", one_row());
        let handed_to_the_handler = double.clone();
        handed_to_the_handler
            .ask(&Question::named("consumption"))
            .await
            .expect("the script answers");
        assert_eq!(
            double.asked().len(),
            1,
            "the handle held by the test saw nothing"
        );
    }

    #[tokio::test]
    async fn an_empty_answer_can_be_scripted_on_purpose() {
        // The control for the error above: a test that MEANS "no rows" says so,
        // and that is different from a name the double does not know.
        let double =
            ScriptedAnalytics::new().with("consumption", Answer::empty(vec!["tenant".into()]));
        let answer = double
            .ask(&Question::named("consumption"))
            .await
            .expect("an empty answer is an answer");
        assert_eq!(answer.rows().len(), 0);
        assert_eq!(answer.columns(), ["tenant"]);
    }
}
