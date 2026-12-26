# Raw SQL

On sqlx, the default layer, SQL is how every query is written. On DORM it is the
escape hatch for what the typed layer cannot express. One rule covers both: a value
is always a parameter.

## Always parameterised

```rust
// right: the value travels as a parameter
sqlx::query("SELECT id, title FROM records WHERE title = $1").bind(title);

// wrong: the value becomes part of the SQL, and the caller can write SQL in it
sqlx::query(sqlx::AssertSqlSafe(format!("SELECT id FROM records WHERE title = '{title}'")));
```

sqlx 0.9 helps: `query` takes a string literal, and a string built at run time does
not compile unless you wrap it in `AssertSqlSafe`. Treat each `AssertSqlSafe` as a line
to review.

## Names cannot be parameters

A column or a table name does not fit in `$1`. When the caller chooses one, a sort
column for example, match it against a fixed list and write the literal yourself:

```rust
let sql = match sort {
    "title" => "SELECT id, title FROM records ORDER BY title",
    _ => "SELECT id, title FROM records ORDER BY id",
};
```

## In a transaction or outside one

A write goes through `with_current_tx`, so it commits with the rest of the use case
([transactions](transactions.md)). A read may use the pool.

## On DORM

Use `db::sql` to read and `db::execute` to write, both with bound values. They run in the open
transaction, as `with_current_tx` does. See [DORM's raw SQL page](../../dorm/raw-sql.md).

## Related

- [Making queries](queries.md) · [Transactions](transactions.md) · [Multiple databases](multiple-databases.md)

---

*Part of the [Seiva documentation](../../index.md).*
