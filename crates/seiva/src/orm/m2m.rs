//! Many-to-many, through a junction model.
//!
//! The junction is a model like any other, with a foreign key to each side. This gives its
//! rows the names Django gives them: `add`, `remove`, `clear`, `keys`. Every statement goes
//! through the same compiler as a [`QuerySet`](crate::orm::QuerySet), so a `tenant_scoped`
//! junction is filtered by its tenant too.

use crate::orm::compiler::Plan;
use crate::orm::db;
use crate::orm::error::{Error, Result};
use crate::orm::expr::Q;
use crate::orm::meta::ModelMeta;
use crate::orm::model::{run_execute, run_query, Model};
use crate::orm::row::Decode;
use crate::orm::scope;
use crate::orm::value::Value;

/// The association itself, with neither side fixed.
#[derive(Debug, Clone, Copy)]
pub struct ManyToMany {
    junction: &'static ModelMeta,
    a: &'static str,
    b: &'static str,
}

impl ManyToMany {
    /// Through the junction model `J`, whose fields `a` and `b` point at the two sides.
    ///
    /// # Errors
    ///
    /// When `J` has no such field.
    pub fn on<J: Model>(a: &str, b: &str) -> Result<Self> {
        Self::from_meta(J::meta(), a, b)
    }

    /// The same, with the junction named as it is registered.
    ///
    /// # Errors
    ///
    /// When there is no such model, or it has no such field.
    pub fn through(junction: &str, a: &str, b: &str) -> Result<Self> {
        Self::from_meta(crate::orm::registry::model(junction)?, a, b)
    }

    fn from_meta(junction: &'static ModelMeta, a: &str, b: &str) -> Result<Self> {
        let field = |name: &str| {
            junction
                .field(name)
                .map(|f| f.name)
                .ok_or_else(|| Error::UnknownField {
                    model: junction.name.to_string(),
                    field: name.to_string(),
                })
        };
        Ok(Self {
            junction,
            a: field(a)?,
            b: field(b)?,
        })
    }

    /// Fix the left side.
    #[must_use]
    pub fn bind(self, a: Value) -> BoundManyToMany {
        BoundManyToMany { link: self, a }
    }
}

/// The association of one row: what `post.tags()` returns.
#[derive(Debug, Clone)]
pub struct BoundManyToMany {
    link: ManyToMany,
    a: Value,
}

impl BoundManyToMany {
    fn plan(&self) -> Plan {
        let mut plan = Plan::new(self.link.junction);
        plan.filters.push(Q::new(self.link.a, self.a.clone()));
        plan
    }

    fn plan_to(&self, b: Value) -> Plan {
        let mut plan = self.plan();
        plan.filters.push(Q::new(self.link.b, b));
        plan
    }

    /// Relate the two. Relating them again changes nothing.
    ///
    /// Two callers at the same time leave one row, **if the junction declares the pair
    /// unique**: a composite primary key, or `unique_together`. Without that no statement
    /// can promise it.
    ///
    /// # Errors
    ///
    /// What the database answers.
    pub async fn add(&self, b: Value) -> Result<()> {
        let mut plan = self.plan_to(b.clone());
        plan.on_writer = true;
        if self.found(&plan).await? {
            return Ok(());
        }
        let row = vec![
            (self.link.a.to_string(), self.a.clone()),
            (self.link.b.to_string(), b),
        ];
        let sql = scope::compile_insert(self.link.junction, &[row])?;
        // In a savepoint, so that losing the race does not abort the caller's transaction.
        match db::atomic(|| async { run_query(&sql).await }).await {
            // Lost to another caller, or stopped by some other constraint of the junction.
            Err(e @ Error::Unique { .. }) => self.found(&plan).await?.then_some(()).ok_or(e),
            outcome => outcome.map(|_| ()),
        }
    }

    async fn found(&self, plan: &Plan) -> Result<bool> {
        let rows = run_query(&scope::compile_exists(plan)?).await?;
        rows.first().map_or(Ok(false), |r| r.try_get(0))
    }

    /// Undo the relation, and return how many rows that took.
    ///
    /// # Errors
    ///
    /// What the database answers.
    pub async fn remove(&self, b: Value) -> Result<u64> {
        run_execute(&scope::compile_delete(&self.plan_to(b))?).await
    }

    /// Undo every relation of this row.
    ///
    /// # Errors
    ///
    /// What the database answers.
    pub async fn clear(&self) -> Result<u64> {
        run_execute(&scope::compile_delete(&self.plan())?).await
    }

    /// Whether the two are related.
    ///
    /// # Errors
    ///
    /// What the database answers.
    pub async fn exists(&self, b: Value) -> Result<bool> {
        self.found(&self.plan_to(b)).await
    }

    /// How many rows are related to this one.
    ///
    /// # Errors
    ///
    /// What the database answers.
    pub async fn count(&self) -> Result<i64> {
        let rows = run_query(&scope::compile_count(&self.plan())?).await?;
        rows.first().map_or(Ok(0), |r| r.try_get(0))
    }

    /// The keys on the other side, for a `…is_in(keys)`.
    ///
    /// # Errors
    ///
    /// What the database answers, or a key that is not a `K`.
    pub async fn keys<K: Decode>(&self) -> Result<Vec<K>> {
        let mut plan = self.plan();
        plan.values = vec![self.link.b.to_string()];
        let rows = run_query(&scope::compile_select(&plan)?).await?;
        rows.iter().map(|r| r.try_get(0)).collect()
    }
}
