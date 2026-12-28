# How to persist a module in PostgreSQL

A new module keeps its data in memory. With `--persist` it keeps it in PostgreSQL from the
start: `seiva` writes the migrations, the sqlx repository and the wiring, and the code is
yours to change (ADR 0060). For a module you already have, see
[A module that already exists](#a-module-that-already-exists).

The facade, the domain and the use case are the same in both cases.

!!! note "Needs 0.6"
    `--persist` came after 0.4.0. If `seiva -V` prints an older version, install the CLI
    again: `cargo install seiva-cli`.

## 1. Create the module

In a project `shop`:

```console
$ seiva module new tags --persist --field title:string --field color:string:optional
```

Prefer typed queries to SQL? Write `--data dorm` in place of `--persist`: everything on this page is
the same, except the repository, which uses [DORM](../dorm/using-from-seiva.md).

Leave `--field` out to get one sample field, `title`. Add `--shape lite` for one crate
instead of five. The command writes:

| Where | What |
|---|---|
| `migrations/` | The table `tags_records` and, the first time, the framework's `seiva_outbox` and `seiva_idempotency` |
| `modules/tags/infrastructure/src/lib.rs` | `SqlxRecordRepository` and `UuidGenerator` |
| `apps/shop-api/src/main.rs` | The connection pool, the seed, the unit of work and the relay that delivers events |

## 2. Create the database and run it

```console
$ docker run --rm -d -p 5432:5432 -e POSTGRES_USER=seiva -e POSTGRES_PASSWORD=seiva -e POSTGRES_DB=shop postgres:17
$ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
$ seiva db migrate
$ seiva start
```

`db migrate` uses the `sqlx` command
(`cargo install sqlx-cli --no-default-features --features rustls,postgres`). On a server
where the database does not exist yet, run `seiva db init` first.

The service does not start without `DATABASE_URL` or without its tables, and the log says
which is missing. In another terminal, with the same `DATABASE_URL`, create a record and
look at the tables:

```console
$ curl -X POST http://127.0.0.1:8080/v1/tags -H "Authorization: Bearer $(seiva token)" -H 'content-type: application/json' -d '{"title":"urgent"}'
$ psql "$DATABASE_URL" -c 'SELECT * FROM tags_records' -c 'SELECT topic, forwarded_at FROM seiva_outbox'
```

You see the seed, in development the demo records, and yours. Each record created through
the use case has an event with its delivery time. Restart the service: the data is still
there.

## 3. React to an event

The use case publishes `tags.record.created` in the transaction that saves the record, and
the relay delivers it afterwards. No one listens yet, so events are only marked as
delivered. Register subscribers in `apps/shop-api/src/main.rs`, on the `subscribers` that
the command created, as in [Messaging and events](../topics/messaging-and-events.md).

## 4. Change the table

The structure of the table is written in two places, and you change the one that is yours:

- **the schema,** `namespace tags` in `schema/shop.schema`, for columns, defaults and indexes;
- **the row,** `TagsRecordRow` in `modules/tags/infrastructure/src/model.rs`, for a field the code
  needs.

Add a column to the schema, and an index:

```text
note    String?
@@index([title])
```

Then take it to the other side:

```console
$ seiva schema sync --name add_note
```

It writes the migration, up and down, and the row. Read the SQL, and apply it with
`seiva db migrate`. `cargo check` now stops at `row_from`: say there where `note` comes from,
and add it to `Record` and to the DTOs only if callers should see it.

`seiva schema sync` refuses what would lose data or needs a decision, and says what to do.
`seiva schema check` fails while the two sides differ; `seiva check` runs it. The
[reference](../reference/cli.md#the-structure-of-the-tables-seiva-schema) lists what the schema
can say. For the rest, write a migration by hand with `seiva db dev <name>`.

Keep two rules when you write your own queries. Writes go through
`seiva::persistence::sqlx::with_current_tx`, which joins the transaction of the use case and refuses
to run outside one. Reads use the pool.

## A module that already exists

`--persist` only creates modules. To persist one you have, generate its twin in a temporary
project with the same names, and copy the parts that are missing:

```console
$ cd "$(mktemp -d)"
$ seiva project new shop
$ cd shop
$ seiva module new tags --persist --field title:string
```

Pass the fields your record has now, and `--shape lite` if your module is lite. Then bring
over to your project:

1. **The migrations,** all the files in `migrations/`. If your project already has a
   `seiva_outbox`, leave out the pair that creates it.
2. **The dependencies:** the lines for `sqlx` and `uuid` in the module's manifest, and the
   feature `sqlx` on its `seiva` line; in `apps/shop-api/Cargo.toml`, `seiva-core` and
   the feature `sqlx` of `seiva`.
3. **The adapter:** in the infrastructure layer, `load_seed` and everything from
   `SqlxRecordRepository` to the end of the file.
4. **The wiring:** in `apps/shop-api/src/main.rs`, the lines from the opening of the pool to
   the end of the `tags` block, in place of your own `tags` block.

If you added methods to `RecordRepository`, write their queries too.

## Before production

- Filter by tenant in every query, and turn on
  [row-level security](../topics/data-layer/transactions.md#row-level-security). The
  generated queries return the records of everyone.
- Use `sslmode=verify-full` in the DSN of a remote database, with `sslrootcert` for a private CA. The
  default, `prefer`, accepts clear text when the server offers nothing else.
- Run `seiva db migrate` as a step of the deploy, before the new version starts.
- Delete delivered events now and then, with `SqlxOutboxRelay::purge_delivered`.

## Related

- [The data layer](../topics/data-layer/index.md) · [Migrations](../topics/data-layer/migrations.md)
- [How to deploy a distroless image](deploy-distroless.md)

---

*Part of the [Seiva documentation](../index.md).*
