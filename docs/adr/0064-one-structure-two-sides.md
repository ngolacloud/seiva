# ADR 0064 — One structure, two sides: the schema and the Rust rows are kept equal by `seiva schema sync`, and a service carries all it needs to be deployed

- Status: Accepted (2026-12-26; built in part — see "Implementation status")
- Date: 2026-12-26
- Deciders: NgolaCloud
- Amends: ADR 0060 (a later change to a field is no longer made by hand)
- Follows: ADR 0055 (the project schema), ADR 0060 (generated persistence), ADR 0063 (the native ORM, whose schema language and SQL this uses)

## Context

A project has a schema file from its first day, and each module gets a `namespace` with its
model (ADR 0055). With `--persist` the module also gets a migration and a repository
(ADR 0060). The three agreed on the day they were generated, and nothing kept them equal:

- a column added to the schema reached neither the database nor the code;
- a field added to the code needed a migration, three queries and a schema edit, by hand.

So the schema could not be where a database engineer works. It described a structure that
was decided somewhere else.

A service made by `seiva service add` had a similar gap. It had an image and a compose file,
and no Kubernetes manifests and no command to deploy it. It did not carry its migrations:
`compose up` started a service with no tables, and the project's `migrations/` creates the
tables of every module in whatever database it is run on.

## Decision

**The structure of a module's tables is written on two sides, the `namespace` in
`schema/<project>.schema` and the `*Row` structs in the module's `model.rs`. Either side may
be changed, and `seiva schema sync` takes the change to the other and writes the migration.
`seiva service add` gives a service everything it needs to run and be deployed alone.**

1. **Two owners, one file each.** The database engineer changes the schema: columns, types,
   defaults, uniqueness, indexes. The software engineer changes the rules, and a field of a
   row when a rule needs one. `model.rs` holds the rows and the statements that name every
   column, and nothing else.
2. **A lock says who changed.** `schema/<project>.lock` is the structure on which the two
   sides and the migrations last agreed, and it is committed. A side equal to the lock takes
   the other's change. Changes to different columns are joined. The same column changed in two
   ways is refused, and nothing is written.
3. **The contract does not follow the table.** A new column changes the row, not the DTO nor
   the domain's `Record`. The build then fails in `row_from`, where the two meet, and a person
   decides. A column marked `@ignore` stays in the database only, so it can be created before
   any code knows it. A module on `seiva::orm` (ADR 0063) has one side: its `models.rs` is
   written from the schema, and an edit to it by hand is refused.
4. **It writes SQL and never runs it.** A sync writes an ordinary migration, up and down.
   `seiva db migrate` applies it, after someone has read it.
5. **It does not guess about data.** Dropping a column needs `--allow-drop`, and a renamed one
   needs `--rename`. A new required column needs a default. A change of type that may lose
   values needs `--allow-drop` too.
6. **`seiva schema check` is the gate.** It fails when a sync would write something, and
   `seiva check` runs it.
7. **A service is a whole.** `apps/<module>-service` has its `compose.yaml`, its `k8s/` and a
   `Makefile` over both. It carries the migrations of its own module and no other's, inside
   the binary. `<module>-service migrate` applies them, and compose and Kubernetes run that
   before the service starts.

## Alternatives considered

- **The schema as the only source, with the code generated from it.** Simpler, with no lock
  and no merge. It makes every field a software engineer needs a request to someone else's
  file, and the request was for both directions.
- **The code as the only source, as in Django.** The structure then belongs to whoever writes
  Rust, and a database engineer reads it through a macro.
- **Rewriting the DTOs and the domain too.** One command would do everything. It would publish
  a column in the API because someone added it to a table.
- **Comparing with a live database.** It finds what was changed outside the migrations. It also
  needs a database for each check, and a tool this CLI does not have. The lock needs a file.
- **Applying migrations on every boot.** ADR 0060 refused it, and this keeps that: a service
  migrates only when it is started with `migrate`.
- **A Helm chart.** It suits a service published for others to install. For a team's own,
  plain manifests are read and changed more easily, and `kustomize` comes with `kubectl`.

## Consequences

**Easier.** The two engineers work in parallel, and a pull request shows the change three
times: in the schema, in Rust and in SQL. A service goes to a cluster with `make push deploy`.

**Harder.**

- **There is one more file to commit.** Two branches that change the same module may conflict
  in the lock. Resolve the schema and `model.rs`, take the lock of the target branch, and run
  the sync again.
- **The schema says less than SQL.** There are no partial indexes, views or triggers. They go in
  a migration by hand (`seiva db dev`), and the sync leaves them alone.
- **Some types stay out of the rows.** `DateTime`, `Decimal`, `Json` and enums need crates the
  module does not have. The row leaves them out and says so, and a query of your own reads them.
- **A service's migrations are copies** of the ones in `migrations/`. The sync writes both and
  refuses when they differ.
- **The init container migrates with the service's own credentials.** To give the service a
  role that cannot change tables, move that step to a Job with a Secret of its own.

## Implementation status (2026-12-26)

**Built in part.**

### Built

- `seiva schema sync` and `check`, for modules on sqlx (`crates/seiva-cli/src/schema_sync.rs`,
  `crates/seiva-cli/src/schema/`), with tests of the rules and of the binary
  (`crates/seiva-cli/tests/schema_sync.rs`), and on PostgreSQL
  (`crates/seiva-cli/tests/from_schema.rs`).
- **One command and one record (2026-12-26).** ADR 0063 had built `seiva db dev --from-schema` at
  the same time, with a snapshot in JSON. They are now this command and this lock, with the parser
  and the SQL of that ADR: foreign keys, `CHECK`s and enums came with them, and each module gets a
  migration of its own.
- The packaging of a service (`crates/seiva-cli/src/scaffold/deploy.rs`).
- Measured by hand with Docker and PostgreSQL 17: `make up` on a generated service, with a
  migration that joined a change from each side; the service ready, with only its own tables;
  `migrate` a second time, with a read-only root; and a rename applied and reverted over data.
  No CI job repeats that run.

### Not built

- **No manifest was applied to a cluster.** They were rendered with `kubectl kustomize`.
- A database changed outside the migrations is not seen: `seiva db pull` still has no sqlx.
- SeaORM is refused, and so is a project on the published DORM. One on `seiva::orm` is not, since
  slice 3 of ADR 0063.
- The monolith, and the `worker`, `gateway` and `event` projects, have a compose file and an
  image, and no `k8s/` or `Makefile`.
- A module persisted before this ADR has no `model.rs`. `seiva schema sync --baseline`
  records its schema as it is. After that a sync writes its migrations and leaves its queries to
  you.
- A service created before this ADR gets nothing new. `seiva service remove` and `add` again
  bring it up to date.
