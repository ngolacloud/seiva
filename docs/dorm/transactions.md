# Transactions and concurrency

A use case opens its transaction through the `UnitOfWork` port, and the queries of the ORM that run
inside it join it. The event that the use case publishes goes in the same one. See
[transactions and the unit of work](../topics/data-layer/transactions.md).

## A part that may fail

`atomic` inside a transaction is a savepoint: if it fails, only its own work is undone.

```rust
use seiva::orm::prelude::*;

let tagged = atomic(|| async {
    Tag::objects().create(NewTag { name: "rust".into() }).await
})
.await;
// `Err` here leaves the rest of the transaction as it was.
```

Outside a transaction, `atomic` opens one. It commits on `Ok`, and rolls back on `Err`, on a panic
and when it is dropped halfway.

Do not ignore the error of a statement inside a transaction: PostgreSQL has aborted it by then. The
commit fails with `Error::TransactionAborted`. A savepoint is how to go on.

## Concurrent writers

| To protect | Use |
|---|---|
| A counter or a balance | `update` with `F`, and the rule in the `filter` |
| A row that is read, changed and saved | `@version`: the second save is an `Error::Conflict` |
| A row while you decide | `select_for_update()`, and `nowait()` to fail instead of waiting |
| A queue with several workers | `select_for_update().skip_locked()` |
| One row for each key | A unique constraint, and `get_or_create` |
| A rule over several rows | `serializable` |

The first is the one to try first. This never lends a copy that is not there:

```rust
let taken = Book::objects()
    .filter(book::id.eq(id) & book::available.gt(0))
    .update(vec![book::available.set(F::col("available") - 1)])
    .await?;
if taken == 0 {
    // no copy left
}
```

Reading `available`, checking it in Rust and saving it would lend the last copy twice.

## Serializable

For a rule that no lock covers, such as "one doctor stays on call":

```rust
serializable(5, || async {
    let on_call = Doctor::objects().filter(doctor::on_call.eq(true)).count().await?;
    if on_call > 1 {
        Doctor::objects()
            .filter(doctor::id.eq(id))
            .update(vec![doctor::on_call.set(false)])
            .await?;
    }
    Ok(())
})
.await?;
```

When PostgreSQL finds a conflict, it runs again from the start, up to 5 times here. The closure may
then run more than once, so send no mail from it. It opens its own transaction, and is refused inside
another.

## Queries at the same time

Outside a transaction each query takes a connection of the pool, so these run together:

```rust
let (posts, authors) = tokio::try_join!(
    Post::objects().all().count(),
    Author::objects().all().count(),
)?;
```

Inside one there is a single connection, and they take turns.

`tokio::spawn` leaves the transaction and the `Database` behind. Pass what the task needs, or keep
the work in the same task with `join!`.

## Read replicas

```rust
let database = Database::new(writer).with_readers([replica_1, replica_2]);
```

Reads outside a transaction go to the replicas, in turns. A replica may be a little behind: for a read
that must see the last write, use `on_writer()`. A transaction never leaves the writer.

## Related

- [Making queries](queries.md) · [DORM in a module](using-from-seiva.md) · [Raw SQL](raw-sql.md)

---

*Part of the [Seiva documentation](../index.md).*
