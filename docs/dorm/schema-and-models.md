# Schema and models

You describe the tables of each module in `schema/<project>.schema`. From it, `seiva schema sync`
writes the migration and the structs of the ORM.

## A schema

```
namespace blog {
  enum Status { draft published }

  model Author {
    id    Int    @id @default(autoincrement())
    name  String @unique @db.VarChar(120)
    posts Post[]
  }

  model Post {
    id        Int      @id @default(autoincrement())
    tenant    String   @db.VarChar(63)
    author    Author   @relation(onDelete: Cascade)
    slug      String   @db.VarChar(80)
    title     String
    status    Status   @default(draft)
    views     Int      @default(0)
    version   Int      @version
    createdAt DateTime @default(now())

    @@tenantScoped
    @@unique([tenant, slug])
  }
}
```

A `namespace` holds the models of one module. A relation never leaves it: to point at another
module, keep the id in a plain field.

## Types

| Schema | Rust | PostgreSQL |
|---|---|---|
| `Int` | `i32`, or `i64` with `autoincrement()` | `integer`, `bigint` |
| `BigInt` | `i64` | `bigint` |
| `Float` | `f64` | `double precision` |
| `Decimal` | `Decimal` | `numeric` |
| `String` | `String` | `text`, or `varchar(n)` with `@db.VarChar(n)` |
| `Boolean` | `bool` | `boolean` |
| `DateTime` | `DateTime<Utc>` | `timestamptz` |
| `Uuid` | `Uuid` | `uuid` |
| `Json` | `serde_json::Value` | `jsonb` |
| `Bytes` | `Vec<u8>` | `bytea` |
| `Inet`, `Cidr`, `MacAddr` | `IpAddr`, `IpNet`, `MacAddress` | `inet`, `cidr`, `macaddr` |
| an `enum` | `String` | an enum type |
| another model | `ForeignKey<Model>` | the type of its key |

A `?` after the type makes it nullable, and an `Option` in Rust. The types that are not in the
standard library are in `seiva::orm::types`.

## Attributes

| Attribute | Effect |
|---|---|
| `@id`, `@@id([a, b])` | The primary key |
| `@default(…)` | A value from the database: `autoincrement()`, `now()`, or a literal |
| `@updatedAt` | The time of the last write |
| `@version` | [The second of two saves is refused](transactions.md#concurrent-writers) |
| `@unique`, `@@unique([a, b])` | No two rows alike |
| `@index`, `@@index([a, b])` | An index |
| `@map("column")`, `@@map("table")` | Another name in the database |
| `@relation(onDelete: …)` | `Cascade`, `Restrict`, `SetNull` or `NoAction` |
| `@@check("sql")` | A condition every row obeys |
| `@@tenantScoped` | Every query is filtered by tenant |
| `@@softDelete` | A delete hides the row, and does not remove it |

An attribute that is not in this table is an error with its line.

## The generated model

`models.rs` is written again each time, so change the schema and not the file. For `Post` it gives:

- **`Post`**, the struct, with `Post::objects()`, `save` and `delete`;
- **`post`**, a module with a typed handle for each column: `post::title.eq("Rust")`;
- **`NewPost`**, the row to insert. Columns that the database always fills are not in it. One
  with a literal default is an `Option`: `None` leaves the value to the database.

## Write the struct by hand

The schema is optional. The derive works on a struct of yours:

```rust
use seiva::orm::prelude::*;

#[derive(Model, Debug, Clone)]
#[model(table = "authors", ordering = "name")]
pub struct Author {
    #[field(primary_key)]
    pub id: i64,
    #[field(unique, max_length = 120)]
    pub name: String,
}
```

`#[model]` takes `table`, `ordering`, `tenant_scoped`, `soft_delete`, `unique_together`,
`index_together` and `check`. `#[field]` takes `primary_key`, `unique`, `index`, `max_length`,
`column`, `default`, `auto_now`, `auto_now_add`, `version`, `foreign_key`, `on_delete` and
`related_name`. The table is then yours to create.

## Related

- [Making queries](queries.md) · [Relations](relations.md) · [Migrations](migrations.md)
- [Models and schema](../topics/data-layer/models.md), on every data layer

---

*Part of the [Seiva documentation](../index.md).*
