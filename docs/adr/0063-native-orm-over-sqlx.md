# ADR 0063 — DORM becomes `seiva::orm`: the Django query API, over sqlx, in the transaction of the unit of work

- Status: Accepted (2026-12-26; built in part — see "Implementation status")
- Date: 2026-12-26
- Deciders: NgolaCloud
- Amends: ADR 0056 (D1: the ORM enters as a module over sqlx, and not as a port of every DORM crate), ADR 0062 (decision 3: DORM leaves `seiva-persistence` once it is native)
- Follows: ADR 0030 (sqlx as the default data layer), ADR 0044 (row-level security), ADR 0061 (four published crates), ADR 0062 (one persistence contract)

## Context

DORM is a product of its own, with its own repository, crates and driver
(`tokio-postgres` and `deadpool`). Seiva's default data layer is sqlx. A service that wants
both has two pools, two kinds of transaction, two outbox tables and two relays, and no
transaction can hold a write of each.

DORM also has defects under concurrency. The first one was reproduced on PostgreSQL 16, on
2026-12-26:

| defect | effect | how it is known |
| --- | --- | --- |
| an update by query picks its rows in a subquery that does not lock | two concurrent saves of version 1 both report success, and one is lost | reproduced: both updated 1 row, with `n = 2`, `version = 3` |
| `add` of a many-to-many reads and then inserts | two callers can both insert, or one fails | read in the code |
| the order is dropped from an update or a delete with a limit | it can touch other rows than the ones asked for | read in the code |
| a foreign key is always read as `BIGINT` | a target keyed by a text needs `column_type`, and its row does not decode | seen in a test of the port |

The part worth keeping is the API. `Account::objects().filter(…).order_by(…)` is the one
Django made familiar, and in DORM the compiler checks its names and types.

## Decision

**DORM stops being a separate crate and becomes `seiva::orm`, a module behind the feature
`orm`. It keeps the structure of Django's ORM. sqlx is its only engine, and it runs in the
transaction that `seiva::sqlx` opens.**

1. **A module and a feature.** `#[derive(Model)]` lives in `seiva-macros`. There is no new
   published crate (ADR 0061). The documentation keeps the name DORM.
2. **sqlx underneath.** The pool, the protocol, the types and TLS are sqlx's. The compiler of
   queries stays pure: it turns a query into text and parameters, and opens no connection.
3. **One transaction for everything.** The ORM joins the ambient transaction of
   `SqlxUnitOfWork`. The outbox, the relay, idempotency, audit and the job queue are the ones
   of `seiva::sqlx`, and the ORM has none of its own. A repository may mix it with raw sqlx.
4. **Async, with no connection in the call.** A query runs in the open transaction, or else on
   the database of `Database::scope`, or else on the one `Database::install` left. Outside a
   transaction each statement takes a connection of the pool, so `join!` runs them at the
   same time. `stream()` reads without holding every row.
5. **Concurrent writes have a tool each**:
   - `F` for arithmetic in the database, and `#[field(version)]` for a row read and then saved;
   - `select_for_update`, with `nowait` and `skip_locked`;
   - `get_or_create` and `add`, which settle a race on the unique constraint;
   - `serializable`, which runs the transaction again when PostgreSQL asks for it.

   An update judges its conditions on the row it has locked, and never on the snapshot.
6. **A nested `atomic` is a savepoint that owns the connection.** The other futures of the
   transaction wait for it, so none of their writes disappears when it rolls back. If it is
   dropped halfway, the whole transaction rolls back and the commit fails.
7. **Concurrent reads may use replicas.** `Database::with_readers` takes them, and `on_writer`
   is for the read that cannot be behind. A transaction never leaves the writer.
8. **Tenancy fails closed.** The scope of the unit of work filters each `tenant_scoped` model,
   and a query with no scope is an error.
9. **Migrations are sqlx's, and the schema writes them.** `seiva schema sync` (ADR 0064) compares
   the project schema with a record of it, and writes a pair of SQL files. There is no second
   migrator and no second ledger: DORM's did not notice an applied migration that was edited
   later, and sqlx does. The command compiles nothing and reaches no database.
10. **PostgreSQL only, for now.** DORM also compiles for SQLite and MySQL. That code is not
   brought over, because nothing here could prove that it keeps decisions 5 and 6.

## Alternatives considered

- **Keep DORM apart and change only its driver.** The two repositories would still need a
  gateway, and a release of one would wait for the other.
- **Use SeaORM as the native ORM.** It already runs on sqlx, and it stays supported. It does
  not have Django's API, and does not filter by tenant.
- **sqlx's `Any` driver, for the three databases at once.** It drops the types that are
  PostgreSQL's own, such as arrays, `JSONB`, `INET` and enums.
- **Port DORM's migrator.** A project would have two histories, and raw SQL and the ORM could
  not share one. Its `migrate dev` also builds the project to read the models.
- **A client object, as Prisma has: `db.account.find(…)`.** It needs a generated client, and
  each repository would carry it. The ambient transaction already says where a query runs.
- **Let a nested transaction share the connection with its siblings.** It is simpler, and the
  write of a sibling then disappears with a savepoint that is not its own.

## Consequences

**Easier.** One pool, one transaction and one outbox, whether a repository writes SQL or uses
the ORM. A module goes from one to the other query by query. What sqlx gains, the ORM has.

**Harder.**

- **SQLite and MySQL are lost to whoever uses DORM with them**, until a slice brings them back.
- **Inside a transaction there is one connection.** `join!` is legal there, and its statements
  take turns.
- **A task made with `tokio::spawn` is outside the transaction and the scope.** Task-locals do
  not follow it. It then fails with an error, and does not write somewhere else.
- **The tenant filter covers the model a query starts from.** It does not cover the tables it
  joins or SQL written by hand. Row-level security (ADR 0044) does.
- **An ORM needs Rust 1.94**, as sqlx does.
- **Between slices 1 and 4 there were two DORMs**: this one, and the published crates behind
  `seiva_persistence::dorm`.
- **Seiva no longer has a browser of data or a command that reads a database into a schema.**
  `seiva db studio` and `seiva db pull` were the published DORM's.

**Order of work.** Each slice leaves `main` green.

1. `seiva::orm` with its derive, and proof under concurrency.
2. Schema and migrations: DORM's `.schema`, and migrations written from it, in `seiva db`.
3. `--data dorm` generates `seiva::orm`, with an example module and the pages of `docs/dorm/`.
4. `seiva_persistence::dorm` goes (`seiva-rag-worker` and `seiva-mcp` went with ADR 0062), and the DORM repository is
   archived with a note to its users.
5. SQLite, if somebody needs it.

## Implementation status (2026-12-26)

**Built in part.**

### Built

- **Slice 1.** `seiva::orm` has the query API, relations, aggregates, signed cursors, prefetch,
  many-to-many, soft delete and versions.
- **Compiled SQL.** 43 expected results came from DORM. Only the five that update or delete
  changed, on purpose.
- **Slice 2.** The migration from the schema, with `--rename` and `--baseline`. The schema is read
  strictly: an attribute that is not known is an error. It also writes the structs of the ORM for
  a module that has the feature `orm`.
- **One command (2026-12-26).** This slice was first `seiva db dev --from-schema`, with a snapshot
  in JSON. ADR 0064 had built `seiva schema sync` at the same time, with a parser, an SQL writer and
  a lock of its own. Before either was released they became one: the parser and the SQL of this
  ADR, under the command and the lock of that one.
- **Migrations, on PostgreSQL.** Changing step by step gives the same catalogue as creating the
  last schema at once, names included, and the way back gives the first one. Other tests cover
  labels of an enum, a failure halfway, an edited migration, a schema other than `public`, six
  runs at once, and the generated structs over the generated tables. Six guarantees were broken on
  purpose, and each time a test failed.
- **`@default` is optional at creation.** `NewOrder { status: None, … }` leaves it to the database.
  In DORM the column was not there to be set.
- **Slice 3.** `seiva module new --data dorm` writes a module on `seiva::orm`: its model in the schema,
  the migration, `models.rs`, a repository, and the pool, unit of work and relay of `--persist`. A
  service may be on the ORM while its module is on sqlx, and the other way round is refused, because
  that repository already runs on sqlx. On PostgreSQL, a monolith with modules of both kinds, a
  service on SeaORM and one on the ORM ran at once, each with its events delivered. A second start
  doubled no record.
- **The example, `examples/books`**: a library that lends its books. Its tests, on PostgreSQL, lend
  five copies to twenty readers at once, and make one author from five requests. It is outside the
  workspace, because sqlx needs a newer Rust than the framework. The job `orm-example` runs it.
- **The pages of `docs/dorm/`** describe `seiva::orm`. Their Rust examples were compiled once, by hand;
  no gate does it.
- **Found on the way, and fixed.** Two migrations could get the same number when modules were created
  within seconds of each other. A column that a module never reads gave a warning in a file that is
  not to be edited. `set(None)` did not compile.
- **Behaviour.** 16 tests run against PostgreSQL. They cover each column type, racing saves,
  counters, workers over one queue, a rule over several rows, nested and dropped transactions,
  tenants, replicas, and one transaction shared with the outbox and raw sqlx. Five guarantees
  were broken on purpose, and each time the test about it failed.

- **Slice 4, in this repository.** `seiva_persistence::dorm`, `apps/dorm-e2e` and the feature `dorm` are
  gone, and no crate here depends on DORM's. The CLI does not call the `dorm` command: a project with
  `data/dorm.schema` is refused and sent to the guide. Two applications moved: the webhook service, to
  the new `SqlxDeliveryLedger`, on the same table, and the admin demonstration, to `seiva::orm`.
- **Found by moving the demonstration, and fixed.** `save()` did not write a column that has a default.
  It reported success, and the change was lost.
- **A trace crosses the outbox.** Only the relay of the published DORM carried the trace of the request
  to the subscriber. The outbox of sqlx, which `seiva::orm` uses, now does too (ADR 0027).

### Not built

- The rest of slice 4: the DORM repository is not archived, and its users have no note yet.
- Slice 5.
- No command moves a project on the published DORM to `seiva::orm`. The steps are in
  `docs/howto/switch-to-dorm.md`, and nobody has followed them on a real project.
- The job `orm-example` has not run on GitHub yet, and `cargo deny` was not run on its lockfile.
- From DORM's schema tools, these did not come: `@@rag`, reading a database back into a schema, the
  formatter, partitions, and index creation with no lock (the migration explains how to do it).
- The command `sqlx migrate run` takes no lock. Runs at the same time apply each migration once,
  and some stop with an error.
- Row-level security with the ORM has no test. It should hold, because `RlsUnitOfWork` opens the
  same transaction.
- There is no measurement of speed, neither against DORM nor against raw sqlx.
