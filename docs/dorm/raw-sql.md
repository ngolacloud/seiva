# Raw SQL

When a query does not fit the ORM, write it. It runs in the same place as the others: in the
transaction that is open, or else on the `Database` in scope.

## Rows of any shape

```rust
use seiva::orm::{db, Value};

let rows = db::sql(
    "SELECT title, views FROM posts WHERE tenant = $1 ORDER BY views DESC LIMIT 3",
    &[Value::Text(tenant)],
)
.await?;
for row in &rows {
    let title: String = row.try_get(0)?;
    let views: i32 = row.try_get(1)?;
}
```

`db::execute` is for a statement with no rows, and returns how many it touched.

## Rows of a model

```rust
let posts = Post::objects()
    .raw("SELECT * FROM posts WHERE title % $1", &[Value::Text(term)])
    .await?;
```

The columns have to come in the order of the model.

## With sqlx itself

`seiva::persistence::sqlx::with_current_tx` gives a repository the transaction the ORM is using, so `query_as!`,
`COPY` and the rest of sqlx are at hand. See [Raw SQL](../topics/data-layer/raw-sql.md) on sqlx.

Do not call the ORM inside that closure: it holds the only connection of the transaction, and the query
fails with `Error::Config`. Use the `tx` it gives you, or run the query before or after it.

## What to watch for

- **Bind the values**: `$1` in the text and the value in the list. Never `format!`.
- **No filter is added.** Name the tenant and `deleted_at` yourself, as above.
- Both `sql` and `execute` run on the writer, and not on a replica.

## Related

- [Making queries](queries.md) · [Transactions and concurrency](transactions.md)

---

*Part of the [Seiva documentation](../index.md).*
