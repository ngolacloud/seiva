# ADR 0062 — One persistence contract: DORM, SeaORM and sqlx behind the same ports, and each service picks its own

- Status: Accepted (2026-12-26; built in part — see "Implementation status")
- Date: 2026-12-26
- Deciders: NgolaCloud
- Amends: ADR 0056 (independence from the ORM is a property of the product again), ADR 0061 (decision 4: the names and the folder of the unpublished crates)
- Amended by: [ADR 0063](0063-native-orm-over-sqlx.md) (2026-12-26; decision 3: DORM leaves `seiva-persistence` once it is native)
- Follows: ADR 0002 (ports and doubles), ADR 0030 (the pluggable data layer), ADR 0061 (four published crates)

## Context

A Seiva module is written against ports: `UnitOfWork`, `EventPublisher`,
`IdempotencyStore`, `AuditSink`, `AuditLog`. Three data layers implement them: sqlx,
SeaORM and DORM. The promise is that a team picks one per service, and that two services of
one system may pick differently.

The three shared the traits and not the behaviour. Each had tests of its own, so nothing
compared them. Measured on 2026-12-26:

| what differed | effect |
| --- | --- |
| DORM did not implement `abort` | a claim whose effect failed stayed taken until its ttl, so a redelivery skipped the effect |
| SeaORM had no outbox relay | the events of a SeaORM service were written and never delivered |
| the outbox table of SeaORM lacked four columns | the sqlx relay could not read it |
| the in-memory double ignored the ttl | a test could not see a key expire |

The names hid the structure too. `seiva-data-dorm` and `seiva-data-seaorm` name the tool
first. `seiva-mcp` and `seiva-rag-worker` sound general and serve DORM only, while the
general versions are the modules `mcp_server` and `rag` of `seiva`.

ADR 0056 had withdrawn independence from the ORM as a product property, because the adapters
did not live up to it. This ADR restores it, with a test that says what it means.

## Decision

**The persistence contract is the ports of `seiva-core` plus one suite of tests that every
data layer passes. DORM, SeaORM and sqlx are implementations of it, chosen for each service,
and nothing outside an implementation names one.**

1. **The suite is part of the contract.** `seiva_core::testing::persistence` holds the
   promises as functions over the ports. Each adapter runs them against its database, and the
   in-memory doubles run the ones that need no rollback. An adapter that fails is not
   supported. One written outside this repository can run the same suite.
2. **The data layer is chosen for each service.** Two services may use different layers at the
   same time, each with its own database, and they cooperate through events. In a monolith two
   modules may differ too, with one unit of work each. **One transaction never spans two
   layers**; that is what the outbox is for.
3. **The adapters outside `seiva` become one crate, `seiva-persistence`,** with a module and a
   feature for each layer: `dorm` and `seaorm`. `seiva-outbox-relay` joins it. The name says
   the role, and the tool is behind it, as in `seiva::mail::smtp`. `seiva::sqlx` stays where
   it is until the next breaking release, and becomes `seiva::persistence::sqlx` there.
4. **What sqlx has, SeaORM has.** SeaORM runs on a sqlx pool, so the relay, the job queue and
   the vector index of `seiva::sqlx` serve it over the same connections. They are not written
   twice.
5. **Retrieval and MCP belong to no ORM.** The index is the port `seiva::rag::VectorIndex`, and
   the worker that keeps it current reads changes from the outbox, whatever layer wrote them.
   MCP serves the facades of a module (`seiva::mcp_server`), which know no database.
   `seiva-rag-worker` and `seiva-mcp`, which only know DORM, are removed once the general path
   does their work.
6. **The folder says what is published.** `crates/` keeps the four crates of ADR 0061. The
   others move to `adapters/`: `seiva-persistence`, `seiva-analytics` (today `seiva-duckdb`)
   and `seiva-passkeys` (today `seiva-auth-webauthn`). `seiva-mcp` and `seiva-rag-worker`
   stay there under their names until decision 5 removes them.

DORM may still become the native ORM of ADR 0056. It would then be the layer Seiva brings with
it, held to the same suite as the other two.

## Alternatives considered

- **One query interface over the three.** A module would write its queries once. It would also
  be a fourth ORM, limited to what the three share. A repository is the module's own port, and
  its adapter uses the tool the team chose for what the tool does well.
- **DORM only, as ADR 0056 planned.** Less to maintain. It asks a team that already runs SeaORM
  or sqlx to rewrite its queries before it can adopt Seiva.
- **One crate for each adapter: `seiva-persistence-dorm`, `seiva-persistence-seaorm`.** This
  would be needed if their dependencies conflicted. They do not: the three resolve in one
  lockfile (302 packages, measured on 2026-12-26).
- **Leave each adapter its own tests.** That is what there was. It let four differences through.

## Consequences

**Easier.** Changing the data layer of a service changes its `infrastructure` and its
composition root, and nothing else. A new promise is written once and reaches every layer. A
SeaORM service delivers its events.

**Harder.**

- **A promise costs three implementations.** A port cannot grow for one layer alone.
- **Tenant isolation is still not equal.** DORM filters each query by the scope. sqlx and
  SeaORM expose the scope and leave the filter to the query, or to row-level security (ADR
  0044, sqlx only). The suite does not cover it, and the documentation has to say so.
- **A subscriber that writes through SeaORM runs at least once.** The relay's transaction is
  sqlx's. An effect in its own transaction has to be safe to repeat, as with any other
  database.
- **Outbox tables stay two.** DORM keeps `dorm_outbox` and its relay. A service has one layer,
  so the two never meet in one database.
- **The lint knows the adapters by the prefix `seiva-data-`.** The slice that renames them
  changes the rule too, with a fixture that breaks it. Otherwise an `application` could depend
  on `seiva-persistence` unnoticed.

**Order of work.** Each slice leaves `main` green.

1. The suite, the three layers passing it, and event delivery for SeaORM.
2. `seiva-persistence` and the folder `adapters/`, with the lint, the gates and CI.
3. `seiva service add <module> --data <layer>`, and a generated service for each layer.
4. The index worker over the outbox; then `seiva-rag-worker` and `seiva-mcp` go.
5. `seiva::persistence::sqlx`, in the next breaking release.

## Implementation status (2026-12-26)

**Built in part.**

### Built

- **Slice 1.** `seiva_core::testing::persistence` has three suites: `transactions`,
  `idempotency` and `audit`. sqlx, SeaORM and DORM run them against PostgreSQL, and the
  doubles run the last two. Before the fixes, DORM failed on `abort` and the double on
  `purge_expired`; both pass now.
- **Event delivery for SeaORM.** `outbox_relay` returns the relay of `seiva::sqlx` over the
  connection's own pool, `pg_pool` gives that pool to the job queue and the vector index, and
  the outbox migration brings an older table up to date.
- **Slice 2.** `adapters/seiva-persistence` has the features `dorm` and `seaorm`, none on by
  default, and the relay of DORM's outbox is `dorm::relay`. CI builds and tests each feature
  alone and then both at once. `crates/` holds the four published crates, and a gate says so.
  The lint refuses `seiva-persistence` in `application`, `domain` and `facade`.
- **Two layers at once.** `two_layers_at_once.rs` runs an orders service on SeaORM and an
  inventory service on sqlx, each with its own tables, through one event.
- **Slice 3, for sqlx and SeaORM.** `seiva service add <module> --data <layer>` records the
  layer of the service in `module.toml`. For a module that persists, `seaorm` writes a
  repository in the service, over the tables of the module's migrations; the module and the
  monolith do not change. `service_data.rs` generates a project, builds it, and runs the
  monolith on sqlx and the service on SeaORM at the same time, each with its own database.

- **Slice 4.** `seiva::rag::IndexSubscriber` keeps an index current from the outbox. It is an
  `EventSubscriber`, so the relays of the three layers feed it, and there is no worker of its
  own. The event names the document; the text is read from the module after the event and
  again after the write, because a relay delivers twice and out of order. Proven against
  PostgreSQL: sqlx with four replicas and pgvector, SeaORM with pgvector over its own
  connection (`pg_pool`), and DORM. `seiva-rag-worker` and `seiva-mcp` are gone.
  `Ingestor` took over two of their guarantees: it does not embed unchanged text again
  (`refresh`), and it refuses the vectors of another model (`pin_upstream`).
- **What went with them.** The DORM tools for database models are no longer served over HTTP;
  `seiva::mcp_server` serves facades. `DormRagIndex` decided access by joining the model's
  rows, so a lost permission or a deletion took effect at once. The general index keeps the
  access beside the chunk, and it takes effect when the event is handled.
- **Slice 5.** The layer is `seiva::persistence::sqlx`, and so are its files. `seiva::sqlx` is
  a deprecated module with the same items, for one release: the policy in
  [stability](../stability.md) asks for that, so the move breaks nobody. `seiva upgrade`
  rewrites a project, and a project that still has the old path keeps one pool when another
  module is persisted. The lint refuses both paths outside `infrastructure`.

- **DORM left `seiva-persistence` (2026-12-26).** It is `seiva::orm`, over the sqlx layer (ADR 0063), so
  the contract has two implementations now, sqlx and SeaORM. The entries above about DORM's own
  outbox, relay and suite describe what existed until then.

### Not built

- `--data dorm` for a module that persists is refused. DORM is being rebuilt over
  `SqlxUnitOfWork`, so code generated for the older one would be replaced soon.
- `--data seaorm` for such a module needs the framework from git or from a checkout, because
  `seiva-persistence` is not published.
- `seiva::sqlx` is still there, deprecated. It goes in the release after 0.7.
- DORM is in the shared suite and not in the test of two layers at once.
- The job queue has not been run over a SeaORM connection.
- An expired key that was not purged still answers as if it were valid, in the three layers
  and in the double. The suite asks only that `purge_expired` frees it.
- A payload that is not JSON is refused by DORM when it is published, and by the sqlx relay
  only when it is delivered.
