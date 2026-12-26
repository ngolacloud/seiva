# books: a module on `seiva::orm`

A library that keeps its books and lends them. It is the reference for
[ADR 0063](../../docs/adr/0063-native-orm-over-sqlx.md), in the lite shape.

| To see | Read |
|---|---|
| The models, and the file they are generated from | `src/infrastructure/models.rs`, `schema/books.schema` |
| A relation read with its parent, in one query | `list` in `src/infrastructure.rs` |
| A row made once by concurrent writers | `add` in `src/infrastructure.rs` |
| A counter that never goes below zero | `lend` in `src/infrastructure.rs` |
| The save and its event in one transaction | `src/application.rs` |

`tests/live.rs` proves the last three on PostgreSQL:

```bash
SEIVA_ORM_EXAMPLE_DSN=postgres://localhost/postgres cargo test --manifest-path examples/books/Cargo.toml
```

Without the variable those tests are skipped, and say so.
