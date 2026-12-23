# Multiple databases

Which database a service talks to is a deployment choice, the connection string. How
many it talks to follows the modules: the monolith has one, and each separate service
has its own.

## One database per service

The project schema lists every database the project reads, on any data layer
(ADR 0055). `seiva service add orders` adds:

```
datasource orders {
  provider = "postgresql"
  url      = env("ORDERS_DATABASE_URL")
}
```

It also writes a `compose.yaml` that starts an `orders-db` and sets
`ORDERS_DATABASE_URL`. No other service connects to it. `seiva service remove orders`
removes the block.

The service of a module created with `--persist` already uses `ORDERS_DATABASE_URL`. Any
other still starts in memory. To persist it, open a pool on
`ORDERS_DATABASE_URL` in the service's composition root and swap the adapter, as in
[how to persist a module](../../howto/persist-a-module.md).

!!! warning "The data does not move by itself"
    `seiva service add` copies no rows. If the module already has data in the
    monolith's database, moving it is a step you plan.

## Two databases in one process

The ports take no database, so a composition root can open two pools and give each
module its own. A transaction covers one database only: let the modules cooperate
through [events](../messaging-and-events.md), never through a shared transaction.

## Which engines

| Layer | Engines |
|---|---|
| sqlx (`seiva-data-sqlx`) | PostgreSQL |
| DORM | PostgreSQL, MySQL and SQLite (`seiva db init --backend …`) |
| `external` | Whatever your adapter speaks |

DORM's PostgreSQL backend was also proven against CockroachDB. SQL Server, Oracle and
MongoDB have no driver. The details are in [DORM's backends page](../../dorm/backends.md).

## Related

- [The data layer](index.md) · [Migrations](migrations.md)
- [Monolith to microservices](../../getting-started/shop/part-9-monolith-to-microservices.md)

---

*Part of the [Seiva documentation](../../index.md).*
