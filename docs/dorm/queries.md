# Making queries

Every query starts at `Model::objects()`. It is lazy: it reaches the database when you await a
terminal method. Each method returns a new query, so a base can be reused.

```rust
use seiva::orm::prelude::*;

let rust = Post::objects().filter(post::title.icontains("rust"));
let count = rust.clone().count().await?;
let newest = rust.order_by([post::created_at.desc()]).limit(5).all().await?;
```

These examples use the models of [Schema and models](schema-and-models.md).

## Read

| Method | Gives |
|---|---|
| `all()` | Every row, in a `Vec` |
| `first()`, `last()` | An `Option`, by the order of the query |
| `get()` | Exactly one row. None is `Error::DoesNotExist`, and more is `Error::MultipleObjectsReturned` |
| `count()`, `exists()` | How many, and whether there is any |
| `fetch_page(size)` | [One page](#pages) |
| `stream()` | Rows one at a time, for a result that does not fit in memory. Not inside a transaction |

`Post::objects().get(post::id.eq(42))` is short for a `filter` followed by `get()`.

With nothing to filter, `Post::objects().all()` is the query over the whole table, and not yet its
rows: `Post::objects().all().count()`, or `.all().all()` to read it all.

## Filter

`filter` keeps the rows that match, and `exclude` leaves them out. Join conditions with `&`, `|`
and `!`:

```rust
let q = (post::title.icontains("rust") | post::title.icontains("ferris"))
    & !post::slug.startswith("draft-");
Post::objects().filter(q).all().await?;
```

| Condition | Methods |
|---|---|
| Compare | `eq`, `gt`, `gte`, `lt`, `lte` |
| One of several, or between two | `is_in([a, b])`, `range(low, high)` |
| No value | `isnull(true)` |
| Text | `contains`, `startswith`, `endswith`, `regex`, and `iexact`, `icontains`, `iendswith`, `iregex` to ignore case |

`filter_str("title__icontains", "rust")` is the same query from a name in a string. A name that is
not in the model is an error, so it is safe with a name that comes from a request.

## Order and limit

```rust
Post::objects()
    .order_by([post::created_at.desc(), post::id.asc()])
    .limit(10)
    .offset(20)
    .all()
    .await?;
```

A second `order_by` replaces the first. With none, the `ordering` of the model applies.

## Pages

For a list that a person goes through, use `fetch_page` and not `offset`: a deep page costs the same
as the first, and a row that is added meanwhile does not move the others.

```rust
let mut query = Post::objects().order_by([post::created_at.desc()]);
if let Some(cursor) = &request.cursor {
    query = query.after(cursor)?;
}
let page = query.fetch_page(20).await?;
// page.items, and page.next for the following request
```

The cursor is signed, and works only for the query that made it. Give the key once, at startup,
from a secret of the service: `seiva::orm::cursor::set_cursor_key(secret)`. Without a key
`fetch_page` fails when there is a next page.

## Create

```rust
let post = Post::objects()
    .create(NewPost {
        tenant: "acme".into(),
        author: ada.as_fk(),
        slug: "on-engines".into(),
        title: "On engines".into(),
        status: None, // the default of the schema
        views: None,
    })
    .await?;
```

- `create` returns the row as it was stored.
- `bulk_create(rows)` inserts many, all or none.
- `get_or_create(condition, new)` and `update_or_create(condition, new, changes)` also say whether
  they created the row. They need a unique constraint on what the condition compares: with it,
  callers that race leave one row.
- A unique constraint that refuses a write is `Error::Unique`.

## Change

```rust
Post::objects()
    .filter(post::id.eq(42))
    .update(vec![post::views.set(F::col("views") + 1)])
    .await?;
```

`update` changes every row that matches and returns how many. `F` computes in the database, so no
increment is lost when two run at once.

To change a row you have read, change the struct and call `save().await?`. With a `@version`
column, a save over a row that somebody else changed is
[an `Error::Conflict`](transactions.md#concurrent-writers).

## Delete

```rust
let removed = Post::objects().filter(post::slug.startswith("draft-")).delete().await?;
```

On a model with `@@softDelete` the rows stay and are hidden. `seiva::orm::db::with_deleted(future)`
shows them, and `with_hard_delete(future)` removes them for good.

## Aggregates

```rust
let total = Post::objects()
    .all()
    .aggregate(vec![Aggregate::new("views", AggKind::Sum, "views")])
    .await?;

let posts_per_author = Author::objects()
    .annotate(Aggregate::new("n", AggKind::Count, "posts"))
    .values(&["name", "n"])
    .rows()
    .await?;
```

There are `Count`, `Sum`, `Avg`, `Min` and `Max`. `values(…)` picks columns, and is read with
`rows()`, which gives a map from name to `Value` for each row.

## Tenants

On a `@@tenantScoped` model, each read, change and delete is limited to the tenant of the unit of
work, and a new row carries it. For a read outside a transaction, name the tenant:

```rust
let newest = Post::objects().order_by([post::created_at.desc()]).all();
let posts = with_scope(scope, newest).await?;
```

The filter covers the model the query starts from. It does not cover the tables it joins, nor SQL
that you write. [Row-level security](../topics/data-layer/transactions.md#row-level-security)
covers both.

## See the SQL

`query.sql()?` gives the text and the parameters, and needs no database. It shows the query before the
filters of tenant and soft delete.

## Related

- [Relations](relations.md) · [Transactions and concurrency](transactions.md) · [Raw SQL](raw-sql.md)

---

*Part of the [Seiva documentation](../index.md).*
