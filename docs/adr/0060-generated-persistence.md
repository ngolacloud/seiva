# ADR 0060 — Generated persistence: `--persist` writes the sqlx adapter a project would write by hand, as code it owns

- Status: Accepted (2026-12-23; built — see "Implementation status")
- Date: 2026-12-23
- Deciders: NgolaCloud
- Follows: ADR 0003 (the repository port), ADR 0030 (sqlx is the default layer), ADR 0055 (the project schema)

## Context

A generated module keeps its records in memory. That lets a new project run with no
database, and it leaves the developer with the same work every time: a migration, a
repository over `seiva_data_sqlx::with_current_tx`, an id generator that does not start
again at 1, a pool, a unit of work, an outbox and its relay. None of it is a decision
about their domain, and each piece fails quietly when forgotten. A counter that restarts
overwrites the first records; an outbox with no relay delivers nothing.

Loco generates a model, its migration and its queries from one command. Seiva gave a
developer the layers and stopped before the database.

The forces:

- The first run of a project must keep working with no database.
- The facade, domain and application must not learn that a database exists.
- Seiva is not an ORM. What it writes must be plain sqlx the team can read and change.

## Decision

**`seiva module new <name> --persist` generates the module as always and adds the sqlx
adapter to it: SQL migrations, a repository, a UUIDv7 id generator, and the wiring in the
composition root. Without the flag nothing changes.**

1. **It is generated code, not a library.** The repository is ordinary sqlx in the
   module's `infrastructure` layer. Seiva does not read it again, except to know that the
   module persists.
2. **Migrations are the project's,** in `migrations/`, applied by `seiva db migrate`. The
   service never creates a table. The first persisted module also brings the framework's
   outbox and idempotency tables.
3. **One pool and one relay per composition root,** opened by the first module that
   persists. The relay starts with no subscriber; the root is where one is registered.
4. **A database that is not ready stops the boot,** with a message that names the variable
   or the missing migration. A service does not fall back to memory.
5. **A service of its own uses its own database.** `seiva service add` generates the same
   wiring over `<MODULE>_DATABASE_URL`.
6. **Only sqlx.** `--persist` on another data layer is refused.

## Alternatives considered

- **Persist by default.** The better end state for most services, and it would put a
  database between a new developer and their first response. It can become the default
  later; the reverse change would break people.
- **A generic repository in `seiva-data-sqlx`,** driven by a derive. Less code in the
  project, and the start of an ORM: filters, joins and tenant rules would each need an
  option. ADR 0056 gives that role to `seiva-orm`.
- **Generating from `schema/<project>.schema`.** One source for the table and the code,
  but the default layer has no migration engine to diff it with. `--field` writes both.
- **Applying migrations at boot.** Convenient with one replica. With several they race,
  and the service needs the right to change its own tables.

## Consequences

- `--field` and `--persist` give a service that stores its own fields in PostgreSQL with
  no code written by hand.
- PostgreSQL has no unsigned integers. `u32` and `u64` are stored as `bigint`, and a `u64`
  above its range is refused by validation. So is text with a NUL character.
- The generated queries do not filter by tenant, as the in-memory module does not. A
  service with several tenants adds the filter, or row-level security.
- The generated sqlx has no TLS. A database that requires it needs one of sqlx's `tls-*`
  features in the module's manifest.
- A later change to a field is a new migration and an edit of the repository, by hand.
- The `version` of the project schema has no column: the generated domain has no
  concurrent update to protect.

## Implementation status (2026-12-23)

**Built.** In `crates/seiva/src/scaffold/persist.rs`. `crates/seiva-cli/tests/persist.rs`
builds a persisted module in both shapes with its own service, and compares the generated
framework tables with those of `seiva-data-sqlx`. Measured by hand against PostgreSQL 16
with `sqlx-cli` 0.9.1: migrate, create, list, events delivered by the relay, the same data
after a restart, a service on its own database, and rollback. No CI job repeats that run
against a database.
