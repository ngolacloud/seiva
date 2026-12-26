# Migrations

`seiva db` is one set of commands over the migration tool of your data layer. This
page follows sqlx, the default, and ends with what changes on the others.

## The workflow on sqlx

It needs the `sqlx` command (`cargo install sqlx-cli --no-default-features --features
rustls,postgres`; `seiva doctor` tells you if it is missing).

```console
$ export DATABASE_URL=postgres://seiva:seiva@127.0.0.1:5432/shop
$ seiva db init                 # create the database
$ seiva db dev create_notes     # an empty pair: migrations/<timestamp>_create_notes.{up,down}.sql
$ seiva db migrate              # apply what is pending, after you fill the pair in
```

`seiva db dev` creates the two files and stops: the SQL is yours. `up` makes the
change, and `down` undoes it.

```sql
-- <timestamp>_create_notes.up.sql
CREATE TABLE notes_records (
    id    text PRIMARY KEY,
    title text NOT NULL
);

-- <timestamp>_create_notes.down.sql
DROP TABLE notes_records;
```

Commit both files. `seiva db migrate` records what it applied, so running it on every
deploy is safe: applied migrations are skipped.

## From the schema

Instead of filling in the pair, let the schema write it. Change
`schema/<project>.schema` ([Models and schema](models.md)), and then:

```console
$ seiva schema sync --name add_total   # the pair, from what changed in the schema
$ seiva db migrate                     # after you read it
```

The command reaches no database. It compares the schema with `schema/<project>.lock`, which
holds the schema as it was the last time; commit that file with the migration. Each module
that changed gets a pair of its own, and the service of a module gets a copy. A change to a
field of a `*Row` struct in Rust is taken to the schema too:
[How to persist a module](../../howto/persist-a-module.md#4-change-the-table).

| When | What to do |
|---|---|
| The module is still in memory | `seiva schema sync --module notes` creates its tables, once |
| The tables already exist, in a project with no `.lock` | `seiva schema sync --baseline` records the schema and writes no SQL |
| A table or a column has a new name | `--rename orders=purchases`, `--rename purchases.amount=total`. A change that looks like a rename is refused without it |
| Data would be lost | It is refused without `--allow-drop`. The migration then says so at the top, and its `down` fails and explains why |
| A new column is required | It is refused: the rows already there have no value for it. Give it a `@default`, or make it optional |
| The key of a table changes, or an enum loses a label | It is refused: write that migration by hand, then use `--baseline` |
| The table is large | Move `CREATE INDEX` to a pair of its own that starts with `-- no-transaction`, and make it `CONCURRENTLY` |

It is for PostgreSQL only.

**Run `seiva db migrate` once per deploy.** The `sqlx` command takes no lock. If several run
at once each migration is still applied once and whole, but some may stop with an error. To
migrate from every replica as it starts, use `sqlx::migrate!` in the service, which does
take one.

## The framework's own tables

Some adapters need a table: the outbox, idempotency keys, audit, sessions,
notifications. `seiva::persistence::sqlx` returns their DDL, which you paste into a migration:

```rust
for statement in seiva::persistence::sqlx::outbox_migrations() {
    println!("{statement};");
}
```

| Function | For |
|---|---|
| `outbox_migrations` | Events (`SqlxOutboxPublisher` and `SqlxOutboxRelay`) |
| `idempotency_migrations` | `SqlxIdempotencyStore` |
| `audit_migrations` | `SqlxAuditSink` |
| `chained_audit_migrations` | The audit log whose rows are chained by hash |
| `refresh_token_migrations` | `SqlxRefreshTokenStore` |
| `notification_migrations` | The inbox (feature `notifications`) |

They can run again on a table from an earlier version: `outbox_migrations` then adds
the columns the relay needs.

An outbox made by 0.6 or earlier has no columns for the trace of a request. Events are delivered all the
same; to keep the trace, run `sqlx migrate add -r seiva_outbox_trace` and write in it:

```sql
ALTER TABLE seiva_outbox
    ADD COLUMN IF NOT EXISTS traceparent text,
    ADD COLUMN IF NOT EXISTS tracestate text;
```

## Status and rollback

```console
$ seiva db status                         # what is applied
$ seiva db rollback                       # undo the last one
$ seiva db rollback --to 20261208120000   # undo down to a version, and keep it
```

## On the other layers

| | sqlx | DORM | SeaORM |
|---|---|---|---|
| `db init` | Creates the database | The same | Creates the migration crate |
| `db dev` | Writes an empty pair; `seiva schema sync` writes a full one | Runs `seiva schema sync`: a full one | Writes a migration file |
| `db rollback` | The last, or `--to` | The same | The last |

DORM uses the migrations of sqlx: see [its migrations page](../../dorm/migrations.md).

## Related

- [How to persist a module](../../howto/persist-a-module.md) · [Models and schema](models.md)
- [Multiple databases](multiple-databases.md) · [The `seiva` CLI](../../reference/cli.md)

---

*Part of the [Seiva documentation](../../index.md).*
