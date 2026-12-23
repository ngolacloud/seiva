# Models and schema

Two files describe a module's data. `schema/<project>.schema` lists the project's
databases and each module's models, on every data layer (ADR 0055). The **tables**
come from the migrations: on sqlx and SeaORM you write them, on DORM they are
generated from the schema.

## The schema file

`seiva new` creates it with a datasource; `seiva module new <m>` appends a
`namespace <m>` block with a starter `Record` model:

```
datasource db {
  provider = "postgresql"
  url      = env("DATABASE_URL")
}

namespace notes {
  model Record {
    id      Uuid   @id
    title   String
    version Int    @version
  }
}
```

- **`datasource db`** — the monolith's database, read from `DATABASE_URL`. A
  datasource named like a module (`datasource notes`, read from
  `NOTES_DATABASE_URL`) is that module's own database once
  `seiva service add notes` gave it a service; `seiva service remove` undoes it.
- **`namespace <module>`** — the module boundary. Only identifiers cross it: a
  module's data never relates to another module's tables.
- **`model`** — a table. Fields are `name Type [@attr …]`. Types include `Uuid`,
  `String`, `Int`, `BigInt`, `Boolean`, `DateTime`, `Decimal`, `Json`.

## On sqlx: the table is in the migration

The schema is a description here; nothing reads it to create tables, and nothing
checks that the two agree. Write the table in a [migration](migrations.md):

```sql
CREATE TABLE notes_records (
    id    text PRIMARY KEY,
    title text NOT NULL
);
```

- **Prefix the table with the module's name.** Modules share the monolith's database,
  and the prefix keeps each one's tables its own.
- **Ids are `u128` in the scaffold's domain**, wider than a `bigint`. Store them as
  `text`, or convert to `uuid`.
- **Add `tenant_id text NOT NULL`** to tables that hold tenants' data, and index it.

The domain type stays free of the database: the repository maps rows to it.

## On DORM: the table is generated

`seiva db dev` rewrites `data/dorm.schema` from the project schema, generates the
model code and authors the migration. Names follow DORM's convention: `Record`
becomes the `records` table. The attributes and types are in
[DORM's schema page](../../dorm/schema-and-models.md).

> **Note on `@version`.** The scaffold marks the concurrency column with `@version`.
> DORM's parser does not accept that attribute, so the sync drops it: the `version`
> column is created, and nothing enforces it.

## An existing database

On DORM, `seiva db pull --dsn <dsn>` writes a schema file from a live database; on
SeaORM it generates the entities. sqlx reads no schema back: dump it with your
database's own tool (`pg_dump --schema-only`) into the first migration.

## Related

- [Migrations](migrations.md) · [Making queries](queries.md) · [The data layer](index.md)

---

*Part of the [Seiva documentation](../../index.md).*
