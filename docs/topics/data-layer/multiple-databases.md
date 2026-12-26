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

## A data layer per service

Orders can run on SeaORM while inventory runs on sqlx. The use cases of both are written
against the ports, so only `infrastructure` and the composition root of each service name
its layer. What the two share is [events](../messaging-and-events.md), never a table.

```console
$ seiva service add orders --data seaorm
```

The monolith keeps the project's layer. What the service gets depends on the module:

| Module | `--data sqlx` | `--data seaorm` | `--data dorm` | `--data external` |
|---|---|---|---|---|
| created with `--persist` | the module's own repository | a SeaORM repository, in the service | refused for now | in memory, yours to connect |
| any other | in memory | in memory | in memory | in memory |

The SeaORM repository is `apps/orders-service/src/repository.rs`. It uses the tables that the
module's migrations create. The service carries those migrations, and `orders-service migrate`
applies them. The repository is written from the fields of `Record`: when you add one, change
both repositories. `seiva schema sync` does not write this one, and says so when a column changes.

`seiva-persistence`, which holds the SeaORM layer, is not on crates.io. The project has to
take the framework from git, which it does when `seiva` was installed with
`cargo install --git`. Otherwise the command says so and changes nothing.

On SeaORM, `seiva_persistence::seaorm::outbox_relay` delivers what the service publishes. A
subscriber that writes through SeaORM can run twice for one event, so make its effect safe
to repeat.

To check an adapter of your own, run `seiva_core::testing::persistence` against it: it is the
suite that sqlx, SeaORM and DORM pass.

## Two databases in one process

The ports take no database, so a composition root can open two pools and give each
module its own. A transaction covers one database only: let the modules cooperate
through [events](../messaging-and-events.md), never through a shared transaction.

## Which engines

| Layer | Engines |
|---|---|
| sqlx (`seiva::persistence::sqlx`) | PostgreSQL |
| SeaORM (`seiva_persistence::seaorm`) | PostgreSQL |
| DORM | PostgreSQL, MySQL and SQLite (`seiva db init --backend …`) |
| `external` | Whatever your adapter speaks |

DORM's PostgreSQL backend was also proven against CockroachDB. SQL Server, Oracle and
MongoDB have no driver. The details are in [DORM's backends page](../../dorm/backends.md).

## Related

- [The data layer](index.md) · [Migrations](migrations.md)
- [Monolith to microservices](../../getting-started/shop/part-9-monolith-to-microservices.md)

---

*Part of the [Seiva documentation](../../index.md).*
