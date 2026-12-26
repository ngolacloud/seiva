# DORM, the native ORM

**DORM** is Seiva's own ORM: the query API of Django, checked at compile time, asynchronous,
over sqlx and PostgreSQL. It is the module `seiva::orm`, behind the feature `orm`
([ADR 0063](../adr/0063-native-orm-over-sqlx.md)).

```rust
use seiva::orm::prelude::*;

// Nothing runs until a terminal method is awaited.
let newest = Post::objects()
    .filter(post::author.name().eq("Ada"))
    .order_by([post::created_at.desc()])
    .limit(10)
    .all()
    .await?;
```

It is experimental: sqlx with SQL of your own is still the default layer of a new project.

## Start

```console
$ seiva module new notes --data dorm --field title:string
$ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
$ seiva db init && seiva db migrate
$ seiva start
```

The first command writes the table, the model and the repository. [DORM in a
module](using-from-seiva.md) goes through what it wrote.

## What it does for you

- **It is one layer with `seiva::persistence::sqlx`.** The ORM runs on the same pool and joins the
  transaction of the unit of work, so the outbox, its relay, idempotency and audit are the ones
  you already have. A repository can mix it with SQL of its own.
- **Values are never written into the SQL.** They are bound, and a name that is not in a model
  is an error.
- **Concurrent writes have tools**: `F`, versions, row locks and `serializable`. See
  [transactions and concurrency](transactions.md#concurrent-writers).
- **Tenants are filtered.** A query on a `tenant_scoped` model with no tenant in scope is refused.
- **The schema writes the migrations**, as SQL files that you read before you apply them.

## What it does not do

- It speaks PostgreSQL only.
- There is no browser of data and no command to read a database back into a schema.
- It is not measured yet: there are no numbers for its cost over sqlx.

## In this section

- **[DORM in a module](using-from-seiva.md)**: where it goes, and how it is connected
- **[Schema and models](schema-and-models.md)**: the `.schema` file and the structs it generates
- **[Making queries](queries.md)**: read, filter, page, create, change, delete
- **[Relations](relations.md)**: foreign keys, many-to-many, and no query per row
- **[Transactions and concurrency](transactions.md)**: atomic writes, locks, replicas
- **[Migrations](migrations.md)**: from a change in the schema to the database
- **[Raw SQL](raw-sql.md)**: when a query does not fit

A complete module is in the repository, in `examples/books`: a library that lends its books.

## The published DORM

DORM was a product of its own, with the crates `dorm-core` and `dorm-cli`. Seiva no longer has a layer
for it. In a project whose layer is `dorm` and that has the file `data/dorm.schema`, `seiva db` stops
and says so. To move it, see
[how to switch a module to DORM](../howto/switch-to-dorm.md#from-the-published-dorm).

---

*Part of the [Seiva documentation](../index.md).*
