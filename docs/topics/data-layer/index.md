# The data layer

> This is Seiva's **data layer** — where models, queries and persistence live.

A use case never names a database. It codes against **trait-only ports**
(`seiva-core`: `UnitOfWork`, `EventPublisher`, `Clock`, `IdGenerator`, and the
repository trait its own domain defines), and an adapter in `infrastructure`
implements them. That is what keeps a use case testable with no database (see
[Testing](../testing.md)).

```
application ──(RecordRepository port)──▶ infrastructure
                                            ├─ InMemoryRecordRepository   (what the scaffold writes)
                                            ├─ SqlxRecordRepository       (sqlx: you write the SQL)
                                            └─ OrmRecordRepository        (DORM, the native ORM; experimental)
```

A new module starts in memory, so the project runs before there is a database.
[How to persist a module](../../howto/persist-a-module.md) takes it to PostgreSQL.

## Choosing the layer

`seiva new <name> --data <layer>` records the choice in `seiva.toml` (`[data] layer`),
and the `seiva db` commands drive that layer's own tool.

| Layer | What it is | Adapter | `seiva db` drives |
|---|---|---|---|
| `sqlx` (default) | SQL you write, on PostgreSQL | `seiva::persistence::sqlx` | `sqlx` |
| `seaorm` | An ORM; a reference adapter, not published | `seiva_persistence::seaorm` | `sea-orm-cli` |
| `dorm` | Seiva's own ORM, over sqlx; experimental | `seiva::orm`, with `seiva::persistence::sqlx` | `sqlx`, from the schema |
| `external` | You bring the persistence | yours | nothing |

All of them implement the same ports, and pass the same suite of tests
([ADR 0062](../../adr/0062-one-persistence-contract.md)). Two services of one system may use
different layers: see [multiple databases](multiple-databases.md#a-data-layer-per-service).

## What `seiva::persistence::sqlx` gives you

| Piece | What it does |
|---|---|
| `SqlxUnitOfWork` | One database transaction per use case |
| `with_current_tx` | Runs a query inside that transaction, from the repository |
| `SqlxOutboxPublisher` | Writes the event in the same transaction |
| `SqlxOutboxRelay` | Delivers the events afterwards, with retries |
| `SqlxIdempotencyStore` | Remembers the `Idempotency-Key` of a request |
| `SqlxAuditSink` | Writes the audit log |
| `SqlxRefreshTokenStore` | Keeps login sessions |
| `rls` | Row-level security, as a second barrier between tenants |

Turn it on with the feature `sqlx` of `seiva`. It targets PostgreSQL and needs Rust 1.94
or later. In 0.6 the path is `seiva::sqlx`; `seiva upgrade` rewrites it.

!!! warning "The tenant filter is yours to write"
    The adapter does not add a tenant condition to your queries. Filter by tenant in
    each one, and turn on [row-level security](transactions.md#row-level-security)
    as a backstop.

## In this section

- [Models and schema](models.md) — the project schema, and where tables come from
- [Making queries](queries.md) — the repository port, reads, writes, pagination
- [Migrations](migrations.md) — author, apply, undo
- [Transactions and the unit of work](transactions.md) — atomic writes, the outbox
- [Multiple databases](multiple-databases.md) — one database per service
- [Raw SQL](raw-sql.md) — parameters, always

## DORM

[DORM](../../dorm/index.md) is Seiva's native ORM, `seiva::orm`. It runs on the pool and in the
transaction of sqlx, so everything in the table above works with it, and one repository may use
both. Start with `seiva module new <name> --data dorm`, or see
[how to switch a module to DORM](../../howto/switch-to-dorm.md).

---

*Part of the [Seiva documentation](../../index.md).*
