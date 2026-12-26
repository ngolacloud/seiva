# Making queries

A module queries through its **repository port**, not a global database handle: the
use case stays testable, and the SQL stays in the adapter.

## The port is the domain's

The module's `domain` declares what it needs, framed in its own error:

```rust
pub trait RecordRepository {
    fn save(&self, record: &Record) -> impl Future<Output = Result<(), RepositoryError>> + Send;
    fn list(&self) -> impl Future<Output = Result<Vec<Record>, RepositoryError>> + Send;
}
```

Add the reads your use cases need, such as `find_by_id`. The use case calls the
trait; `infrastructure` implements it.

## Writes join the transaction

With sqlx, a write runs through `with_current_tx`, which finds the transaction the
use case opened. Outside a `UnitOfWork::transaction` it returns an error instead of
writing:

```rust
async fn save(&self, record: &Record) -> Result<(), RepositoryError> {
    let (id, title) = (record.id.to_string(), record.title.clone());
    seiva::persistence::sqlx::with_current_tx(move |tx| {
        Box::pin(async move {
            sqlx::query("INSERT INTO notes_records (id, title) VALUES ($1, $2)")
                .bind(id)
                .bind(title)
                .execute(&mut **tx)
                .await?;
            Ok(())
        })
    })
    .await
    .map_err(|error| RepositoryError(error.to_string()))
}
```

The closure owns what it uses, which is why the values are cloned before it.

## Reads go through the pool

A plain read needs no transaction, so it uses the `PgPool` the repository holds. A
read that must see the use case's own uncommitted writes goes through
`with_current_tx` as well.

## Pagination

Prefer **keyset** pagination (a cursor over a stable order) to `OFFSET`: it is stable
while rows are being written, and page 1000 costs the same as page 1.

```rust
let rows: Vec<(String, String)> = sqlx::query_as(
    "SELECT id, title FROM records \
     WHERE tenant_id = $1 AND ($2::text IS NULL OR id > $2) \
     ORDER BY id LIMIT $3",
)
.bind(tenant)
.bind(after)
.bind(limit)
.fetch_all(&self.pool)
.await?;
```

The next page starts after the last `id` returned. [Pagination](../pagination.md)
covers how the parameters travel in the request.

## Filter by tenant

Every query over tenants' data names the tenant, as above. The value comes from the
caller's context, never from the request body (see
[Authorization](../authorization.md)).

## Avoid one query per row

Load a collection and its children with a `JOIN`, or with a second query using
`= ANY($1)`. A query inside a loop over rows is the N+1 problem.

## On DORM

The adapter builds typed queries with `QuerySet` instead of SQL. See
[DORM's query page](../../dorm/queries.md).

## Related

- [Models and schema](models.md) · [Transactions](transactions.md) · [Raw SQL](raw-sql.md)
- [The data layer](index.md)

---

*Part of the [Seiva documentation](../../index.md).*
