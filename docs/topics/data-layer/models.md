# Models and schema

Two files describe a module's data. `schema/<project>.schema` lists the project's
databases and each module's models, on every data layer (ADR 0055). The **tables**
come from the migrations. On sqlx you write them or generate them from the schema; on
SeaORM you write them; on DORM they are generated.

## The schema file

`seiva new` creates it with a datasource; `seiva module new <m>` appends a
`namespace <m>` block with a starter model:

```
datasource db {
  provider = "postgresql"
  url      = env("DATABASE_URL")
}

namespace notes {
  model NotesRecord {
    id      Uuid   @id
    title   String
    version Int    @version

    @@map("notes_records")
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
  `String`, `Int`, `BigInt`, `Float`, `Boolean`, `DateTime`, `Decimal`, `Json`, `Bytes`.

## On sqlx: from the schema

`seiva db dev <name> --from-schema` writes the migration from what changed in the schema
([Migrations](migrations.md#from-the-schema)). If the module's `seiva` dependency has the
feature `orm`, it also writes the structs of `seiva::orm` to `models.rs`, beside the
repository; add `mod models;` yourself.

```
namespace orders {
  enum Status { open paid }

  model Order {
    id        Int      @id @default(autoincrement())
    tenant    String   @db.VarChar(63)
    status    Status   @default(open)
    total     Decimal
    version   Int      @version
    createdAt DateTime @default(now())
    lines     Line[]

    @@tenantScoped
    @@index([tenant, createdAt])
    @@check("total >= 0")
  }

  model Line {
    id    Uuid  @id
    order Order @relation(onDelete: Cascade)
    sku   String
    @@unique([order, sku])
  }
}
```

- Fields take `@id`, `@default(…)`, `@unique`, `@index`, `@updatedAt`, `@version`,
  `@map("column")`, `@db.VarChar(n)` and `@relation(onDelete: …)`. Models take `@@map`,
  `@@id`, `@@unique`, `@@index`, `@@check`, `@@tenantScoped` and `@@softDelete`.
- Anything else is an error with its line. Nothing is skipped in silence.
- **The names of models and tables are unique in the project**, across modules.
- **A relation stays in its module.** To point at another module, keep the id in a plain
  field.

## On sqlx: by hand

Without `--from-schema` the schema is only a description: nothing checks that it agrees
with the tables. Write the table in a [migration](migrations.md):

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
model code and authors the migration. A model without `@@map` follows DORM's
convention: `Record` becomes the `records` table. The attributes and types are in
[DORM's schema page](../../dorm/schema-and-models.md).

> **Note on `@version`.** The scaffold marks the concurrency column with `@version`,
> which `seiva::orm` enforces. The published DORM's parser does not accept that attribute, so the sync drops it: the `version`
> column is created, and nothing enforces it.

## An existing database

On DORM, `seiva db pull --dsn <dsn>` writes a schema file from a live database; on
SeaORM it generates the entities. sqlx reads no schema back: dump it with your
database's own tool (`pg_dump --schema-only`) into the first migration.

## Related

- [Migrations](migrations.md) · [Making queries](queries.md) · [The data layer](index.md)

---

*Part of the [Seiva documentation](../../index.md).*
