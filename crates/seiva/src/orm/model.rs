//! The `Model` trait, and the instance operations built on it.
//!
//! The trait is deliberately small. Everything the query layer needs about a
//! model's *shape* it reads from [`ModelMeta`]; what the trait adds is the three
//! things only generated code can do — decode a row into the struct, report the
//! primary key, and hand back the column values for a write.

use crate::orm::compiler;
use crate::orm::db;
use crate::orm::error::{Error, Result};
use crate::orm::meta::ModelMeta;
use crate::orm::queryset::Manager;
use crate::orm::row::Row;
use crate::orm::scope;
use crate::orm::value::Value;

/// A type that maps to one table.
///
/// Implemented by `#[derive(Model)]`; writing it by hand is possible but means
/// keeping the metadata and the decoder in step, which is the coupling the macro
/// exists to remove.
pub trait Model: Sized + Send + Sync + 'static {
    /// The metadata the derive macro also submitted to the registry.
    fn meta() -> &'static ModelMeta;

    /// Decode one row, reading this model's columns starting at `offset`.
    ///
    /// The offset is what makes `select_related` work: the root model decodes at
    /// 0 and each joined model decodes further along the same row.
    fn from_row(row: &Row, offset: usize) -> Result<Self>;

    /// The primary key, or [`Value::Null`] for an instance not yet saved.
    fn pk(&self) -> Value;

    /// The column values for a write, database-generated columns excluded.
    fn column_values(&self) -> Vec<(String, Value)>;

    /// Attach a row loaded by `select_related` to the named foreign key.
    fn attach_related(&mut self, _field: &str, _row: &Row, _offset: usize) -> Result<()> {
        Ok(())
    }

    /// The entry point: `Tenant::objects()`.
    fn objects() -> Manager<Self> {
        Manager::new()
    }
}

/// A struct describing a row to insert.
///
/// `create` takes one of these rather than a `Model`, so that a column the
/// database fills in — a serial primary key, an `auto_now_add` timestamp — is
/// not something the caller has to invent a value for. `#[derive(Model)]`
/// generates `New<Model>` and this impl.
pub trait NewRow<T: Model> {
    /// Column values in metadata order, as `(field name, value)`.
    fn column_values(&self) -> Vec<(String, Value)>;
}

/// Insert or update an instance, depending on whether it has a primary key.
pub async fn save_instance<T: Model>(obj: &mut T) -> Result<()> {
    let meta = T::meta();
    // Validate early that the model can be saved by instance; `versioned_update`
    // and `insert_returning` both rely on there being a primary key.
    meta.primary_key().ok_or_else(|| {
        Error::Config(format!(
            "model `{}` declares no primary key, so an instance cannot be saved",
            meta.name
        ))
    })?;
    // A composite-key instance is located by all its key columns, which
    // `Model::pk` (one value) cannot carry — so it takes a dedicated UPDATE that
    // reads the whole key out of `column_values`. Create on a composite
    // key stays on the QuerySet, and an instance save is always an update.
    if meta.is_composite_pk() {
        return composite_update(obj).await;
    }

    if obj.pk().is_null() {
        let values = obj.column_values();
        let batch = std::slice::from_ref(&values);
        let sql = scope::compile_insert(meta, batch)?;
        let rows = run_query(&sql).await?;
        let row = rows.first().ok_or_else(|| {
            Error::Db("the insert returned no row, so the new key is unknown".into())
        })?;
        *obj = T::from_row(row, 0)?;
        return Ok(());
    }

    // An update by primary key, which needs no subquery and no join. On a
    // versioned model (`#[field(version)]`) the current version — the one read
    // into `obj` — is the expected one.
    let expected = meta
        .version_field()
        .map(|vf| {
            obj.column_values()
                .iter()
                .find(|(n, _)| n == vf.name)
                .and_then(|(_, v)| v.as_i64())
                .ok_or_else(|| {
                    Error::Config(format!(
                        "model `{}` has a version field `{}` that is not an integer value",
                        meta.name, vf.name
                    ))
                })
        })
        .transpose()?;
    versioned_update(obj, expected).await
}

/// The update half of [`save_instance`], shared with [`update_if_version`].
///
/// When `expected` is `Some`, the model is versioned: the `UPDATE`
/// bumps the version column and guards on `version = expected`, so a row changed
/// under the writer's feet matches nothing and surfaces as [`Error::Conflict`]
/// rather than silently clobbering the other writer. When `None`, it is an
/// ordinary last-write-wins update by primary key.
async fn versioned_update<T: Model>(obj: &mut T, expected: Option<i64>) -> Result<()> {
    let meta = T::meta();
    let pk_field = meta
        .primary_key()
        .ok_or_else(|| Error::Config(format!("model `{}` declares no primary key", meta.name)))?;
    let version = meta.version_field();

    let values = obj.column_values();
    let mut plan = compiler::Plan::new(meta);
    plan.filters.push(crate::orm::expr::Q::new(
        pk_field.name.to_string(),
        obj.pk(),
    ));

    let mut sets: Vec<crate::orm::expr::Assignment> = Vec::new();
    for (name, v) in &values {
        let f = meta.field(name).ok_or_else(|| Error::UnknownField {
            model: meta.name.to_string(),
            field: name.clone(),
        })?;
        // `auto_now_add` is the creation stamp; rewriting it on every save would
        // make it a modification stamp, which is what `auto_now` is for.
        if f.auto_now_add {
            continue;
        }
        // The version column is not written as a literal: the database increments
        // it, so two concurrent bumps cannot land on the same number.
        if version.is_some_and(|vf| vf.name == name) {
            continue;
        }
        sets.push(crate::orm::expr::Assignment::new(
            name.clone(),
            crate::orm::expr::F::Lit(v.clone()),
        ));
    }

    if let (Some(vf), Some(expected)) = (version, expected) {
        // version = version + 1, guarded by version = $expected.
        sets.push(crate::orm::expr::Assignment::new(
            vf.name.to_string(),
            crate::orm::expr::F::col(vf.name) + 1i64,
        ));
        plan.filters.push(crate::orm::expr::Q::new(
            vf.name.to_string(),
            Value::I64(expected),
        ));
        let sql = scope::compile_update(&plan, &sets)?;
        let affected = run_execute(&sql).await?;
        if affected == 0 {
            let actual = current_version(meta, vf, pk_field, obj.pk()).await?;
            return Err(Error::Conflict {
                model: meta.name.to_string(),
                expected,
                actual,
            });
        }
        // Reload so `obj` carries the new version — a second save in the same
        // scope then guards on the right number.
        refresh_instance(obj).await?;
        return Ok(());
    }

    let sql = scope::compile_update(&plan, &sets)?;
    saved(meta, run_execute(&sql).await?)
}

/// The update half of [`save_instance`] for a composite primary key.
///
/// A composite key row is located by **every** key column, not by the single
/// value `Model::pk` carries, so the `WHERE` is built by reading each key column
/// out of the instance's [`column_values`](Model::column_values). The `SET` is
/// the non-key, non-`auto_now_add` columns — the same filter the simple-key path
/// uses, with the key columns held out of the assignment list since they already
/// pin the row in the `WHERE`.
///
/// This is last-write-wins: an instance save on a composite key is always an
/// UPDATE (create stays on the QuerySet, which supplies the whole key). Optimistic
/// concurrency by instance on a composite key is out of scope this round — a
/// composite model that also declares `#[field(version)]` is refused here and told
/// to update through a QuerySet, rather than silently skipping the version guard.
async fn composite_update<T: Model>(obj: &T) -> Result<()> {
    let meta = T::meta();
    if meta.version_field().is_some() {
        return Err(Error::Config(format!(
            "model `{}` has both a composite primary key and a version field; optimistic \
             concurrency by instance on a composite key is not supported yet — \
             update it through a QuerySet",
            meta.name
        )));
    }
    let values = obj.column_values();
    let mut plan = compiler::Plan::new(meta);
    push_key_filters(&mut plan, meta, &values)?;

    let mut sets: Vec<crate::orm::expr::Assignment> = Vec::new();
    for (name, v) in &values {
        let f = meta.field(name).ok_or_else(|| Error::UnknownField {
            model: meta.name.to_string(),
            field: name.clone(),
        })?;
        // The key columns pin the row in the WHERE, not the SET.
        if f.primary_key {
            continue;
        }
        // `auto_now_add` is the creation stamp; rewriting it on every save would
        // make it a modification stamp, which is what `auto_now` is for.
        if f.auto_now_add {
            continue;
        }
        sets.push(crate::orm::expr::Assignment::new(
            name.clone(),
            crate::orm::expr::F::Lit(v.clone()),
        ));
    }

    let sql = scope::compile_update(&plan, &sets)?;
    saved(meta, run_execute(&sql).await?)
}

/// A save that touched no row saved nothing: the row is gone, or it is another tenant's.
fn saved(meta: &ModelMeta, rows: u64) -> Result<()> {
    if rows == 0 {
        return Err(Error::DoesNotExist {
            model: meta.name.to_string(),
        });
    }
    Ok(())
}

/// Push one `WHERE` filter per primary-key column onto `plan`, reading each key
/// value out of `values` (an instance's [`column_values`](Model::column_values)).
///
/// This is how an instance operation on a composite primary key locates its row:
/// `Model::pk` carries only the first key column, so the whole key is recovered
/// from the column values the instance already hands the write path. A key column
/// with no value is a model/decoder bug, named as a config error rather than
/// silently widening the statement to match more rows.
fn push_key_filters(
    plan: &mut compiler::Plan,
    meta: &'static ModelMeta,
    values: &[(String, Value)],
) -> Result<()> {
    for key in meta.primary_keys() {
        let value = values
            .iter()
            .find(|(n, _)| n == key.name)
            .map(|(_, v)| v.clone())
            .ok_or_else(|| {
                Error::Config(format!(
                    "model `{}` key column `{}` has no value, so the instance cannot be \
                     located by its composite key",
                    meta.name, key.name
                ))
            })?;
        plan.filters
            .push(crate::orm::expr::Q::new(key.name.to_string(), value));
    }
    Ok(())
}

/// Save `obj` only if its version column still equals `expected`, otherwise
/// [`Error::Conflict`] — the explicit form of the optimistic check that `save`
/// does implicitly, for an `If-Match`/`ETag` request that carries the expected
/// version separately from the in-memory object.
pub async fn update_if_version<T: Model>(obj: &mut T, expected: i64) -> Result<()> {
    if T::meta().version_field().is_none() {
        return Err(Error::Config(format!(
            "model `{}` has no `#[field(version)]`, so update_if_version does not apply",
            T::meta().name
        )));
    }
    versioned_update(obj, Some(expected)).await
}

/// Read a row's current version counter, or `None` if the row is gone — the
/// `actual` an [`Error::Conflict`] reports after a lost optimistic write.
async fn current_version(
    meta: &'static ModelMeta,
    version_field: &'static crate::orm::meta::FieldMeta,
    pk_field: &'static crate::orm::meta::FieldMeta,
    pk: Value,
) -> Result<Option<i64>> {
    let mut plan = compiler::Plan::new(meta);
    plan.filters
        .push(crate::orm::expr::Q::new(pk_field.name.to_string(), pk));
    plan.values = vec![version_field.name.to_string()];
    plan.limit = Some(1);
    plan.on_writer = true;
    let sql = scope::compile_select(&plan)?;
    let rows = run_query(&sql).await?;
    match rows.first() {
        None => Ok(None),
        Some(row) => Ok(row
            .try_get::<i64>(0)
            .ok()
            .or_else(|| row.try_get::<i32>(0).ok().map(|n| n as i64))),
    }
}

/// An opaque `ETag` for a row's version, for `If-Match` optimistic concurrency
/// over HTTP. Decodable back to the version with [`version_from_etag`]; a wrong
/// version simply loses the [`update_if_version`] guard, so the token needs no
/// signature.
pub fn etag(version: i64) -> String {
    format!("\"v{version}\"")
}

/// Recover the version an [`etag`] encodes, accepting a weak (`W/"..."`) prefix.
pub fn version_from_etag(tag: &str) -> Option<i64> {
    tag.trim()
        .trim_start_matches("W/")
        .trim_matches('"')
        .strip_prefix("v")?
        .parse()
        .ok()
}

/// Delete this instance by primary key.
pub async fn delete_instance<T: Model>(obj: &T) -> Result<u64> {
    let meta = T::meta();
    let pk_field = meta.primary_key().ok_or_else(|| {
        Error::Config(format!(
            "model `{}` declares no primary key, so an instance cannot be deleted",
            meta.name
        ))
    })?;
    // A composite key is located by all its columns, read from the instance's
    // column values, since `Model::pk` carries only the first.
    if meta.is_composite_pk() {
        let values = obj.column_values();
        let mut plan = compiler::Plan::new(meta);
        push_key_filters(&mut plan, meta, &values)?;
        let sql = scope::compile_delete(&plan)?;
        return run_execute(&sql).await;
    }
    if obj.pk().is_null() {
        return Err(Error::Config(
            "this instance has never been saved, so there is nothing to delete".into(),
        ));
    }
    let mut plan = compiler::Plan::new(meta);
    plan.filters.push(crate::orm::expr::Q::new(
        pk_field.name.to_string(),
        obj.pk(),
    ));
    let sql = scope::compile_delete(&plan)?;
    run_execute(&sql).await
}

/// Re-read this instance from the database, discarding local changes.
pub async fn refresh_instance<T: Model>(obj: &mut T) -> Result<()> {
    let meta = T::meta();
    let pk_field = meta
        .primary_key()
        .ok_or_else(|| Error::Config(format!("model `{}` declares no primary key", meta.name)))?;
    let mut plan = compiler::Plan::new(meta);
    plan.filters.push(crate::orm::expr::Q::new(
        pk_field.name.to_string(),
        obj.pk(),
    ));
    plan.limit = Some(1);
    plan.on_writer = true;
    let sql = scope::compile_select(&plan)?;
    let rows = run_query(&sql).await?;
    let row = rows.first().ok_or_else(|| Error::DoesNotExist {
        model: meta.name.to_string(),
    })?;
    *obj = T::from_row(row, 0)?;
    Ok(())
}

/// Run compiled SQL that returns rows. A read may go to a reader; a write, and a read that
/// must see the latest, go to the writer.
pub(crate) async fn run_query(sql: &compiler::Sql) -> Result<Vec<Row>> {
    match sql.kind {
        compiler::StatementKind::Read => db::fetch_read(&sql.text, &sql.params).await,
        compiler::StatementKind::Write => db::fetch(&sql.text, &sql.params).await,
    }
}

/// Run compiled SQL for its row count.
pub(crate) async fn run_execute(sql: &compiler::Sql) -> Result<u64> {
    db::execute(&sql.text, &sql.params).await
}

#[cfg(test)]
mod tests {
    use super::{etag, version_from_etag};

    #[test]
    fn an_etag_round_trips_to_its_version() {
        let tag = etag(7);
        assert_eq!(version_from_etag(&tag), Some(7));
        // A weak-etag prefix an HTTP stack may add is tolerated.
        assert_eq!(version_from_etag(&format!("W/{tag}")), Some(7));
    }

    #[test]
    fn a_foreign_or_malformed_etag_does_not_parse() {
        assert_eq!(version_from_etag("\"42\""), None);
        assert_eq!(version_from_etag("garbage"), None);
        assert_eq!(version_from_etag("\"vNaN\""), None);
    }
}
