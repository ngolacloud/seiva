# DORM in a module

`seiva::orm` belongs to the `infrastructure` layer. The use case codes against its ports, as with
any other data layer, and `seiva lint` refuses the ORM anywhere else.

## What the command writes

```console
$ seiva module new notes --data dorm --field title:string
```

| Where | What |
|---|---|
| `schema/<project>.schema` | The model `NotesRecord`, in `namespace notes` |
| `migrations/` | The table `notes_records` and, the first time, the outbox and the idempotency keys |
| `modules/notes/infrastructure/src/models.rs` | The struct of the ORM, generated from the schema |
| `modules/notes/infrastructure/src/lib.rs` | `OrmRecordRepository` |
| `apps/<project>-api/src/main.rs` | The pool, the unit of work and the relay of the events |

Leave out `--data` in a project created with `seiva new <name> --data dorm`, and pass `--persist`:
without it, a module starts in memory. The two flags write the same thing.

## The repository

```rust
use seiva::orm::prelude::*;

pub struct OrmNoteRepository {
    database: Database,
}

impl NoteRepository for OrmNoteRepository {
    async fn list(&self) -> std::result::Result<Vec<Note>, RepositoryError> {
        let rows = NotesRecord::objects().order_by([notes_record::id.asc()]).all();
        let rows = self.database.scope(rows).await.map_err(failed)?;
        rows.into_iter().map(note_from).collect()
    }
}
```

- **`Database` says where the queries go.** `database.scope(future)` runs a future on it.
- **A write needs nothing more.** Inside the transaction of the use case, it joins it.
- **The prelude brings a `Result` of its own**, for the errors of the ORM.
- **Keep the models inside `infrastructure`.** The domain has its own types.

## Connect it

In the composition root, one pool serves everything:

```rust
let pool = PgPoolOptions::new().connect(&dsn).await?;
let notes = OrmNoteRepository::new(seiva::orm::Database::new(pool.clone()));
let uow = SqlxUnitOfWork::new(pool.clone());
let events = SqlxOutboxPublisher;
```

`Database::install` makes one the default of the whole process. Prefer a `Database` in each
repository: two modules can then use two databases.

## Which database a query uses

In this order:

1. the transaction that is open, from the unit of work or from `atomic`;
2. the `Database` of the enclosing `scope`;
3. the one that `install` left.

With none of them the query fails with `Error::NoDatabase`. A `Database` other than the one of the
open transaction is refused with `Error::AnotherDatabase`.

## The manifest

`seiva` needs the feature `orm`, which brings `sqlx` with it. Both need Rust 1.94 or later.

## Related

- [Transactions and concurrency](transactions.md) · [Schema and models](schema-and-models.md)
- [How to switch a module to DORM](../howto/switch-to-dorm.md) ·
  [A data layer per service](../topics/data-layer/multiple-databases.md#a-data-layer-per-service)

---

*Part of the [Seiva documentation](../index.md).*
