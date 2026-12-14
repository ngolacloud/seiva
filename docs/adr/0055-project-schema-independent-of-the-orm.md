# ADR 0055 — The project schema describes the project's databases for every data layer; the ORM consumes it, it does not define it

- Status: Accepted
- Date: 2026-12-14
- Deciders: NgolaCloud
- Follows: ADR 0004 (the DORM data-layer gateway), ADR 0030 (the pluggable data layer)

> Numbering note: 0051–0054 are skipped on purpose. This repository already cites
> DORM's ADRs 0051–0054 (NATS, AMQP, Kafka, the ORM boundary), in commit subjects
> and in `seiva-messaging`, sometimes without the "DORM" qualifier.

## Context

ADR 0030 made the data layer pluggable: `[data] layer` in `seiva.toml` picks sqlx,
SeaORM, DORM or `external`, and `seiva db` delegates to that layer's own tool. The
project's description of its databases did not follow. It stayed welded to DORM:

- **`schema/<project>.schema` was only alive for DORM.** `seiva project new` wrote it
  with `datasource db { provider = "postgresql" }` and no `url`, and the only reader
  was DORM: `seiva db init`/`dev` turned it into `data/dorm.schema` and injected
  `url = env("DELONIX_ORM_DSN")`. Real sqlx projects (dxmentor, dxexclusive,
  delonix-360 with seven split services) have no `schema/` at all. Nothing recreated
  the file, so `seiva module new` then failed reading it.
- **`seiva module split <m>` never recorded the service's database in the schema.**
  The connection lived only in `apps/<m>-service/compose.yaml`.
- **That connection was always `DELONIX_ORM_DSN`, DORM's variable, whatever the
  layer.** sqlx and SeaORM code reads `DATABASE_URL`. The split's message and the
  service README told every project to "enable the `dorm` feature".

The owner put it in one line: the ORM a project selects is one thing; the project's
database configuration and behaviour are another. There was also a quieter fact. DORM
never reads the schema's `url`: its runtime (`dorm_core::db::DSN_ENV`) and its CLI
read their DSN from `DELONIX_ORM_DSN` alone. The `url` that Seiva injected only
described the database. It never configured anything.

## Decision

**`schema/<project>.schema` is Seiva's descriptor of the project's databases and
module namespaces, for every data layer. The ORM consumes it. The ORM does not define
it. `[data] layer` only says which tool `seiva db` delegates to.**

**The shape.** Every `api` project has the file. A new one starts as:

```
datasource db {
  provider = "postgresql"
  url      = env("DATABASE_URL")
}
```

`db` is the monolith's database, read from the ORM-neutral `DATABASE_URL`. A
datasource named like a module is that module's own database once it is split:
`datasource orders { provider = "postgresql"  url = env("ORDERS_DATABASE_URL") }`.
The convention for the name is `<MODULE>_DATABASE_URL`. Every module has its
`namespace` block, as before.

**Split and merge keep it in step.** `seiva module split <m>` appends
`datasource <m>`, and `--dry-run` lists that edit. The service's `compose.yaml` sets
`<M>_DATABASE_URL`, the name the schema gives it. A DORM project's service also gets
`DELONIX_ORM_DSN`, set to the same database, because DORM's runtime reads only that
name. The message and the README depend on the layer: only a DORM project is told
about the `dorm` feature. `seiva module merge <m>` removes the block, so a merge
restores the file byte for byte. Both are pure, idempotent transforms
(`add_service_datasource`, `remove_service_datasource`). A module named `db` cannot be
split, because that datasource belongs to the monolith.

**DORM gets one datasource, and the schema names its database.** DORM's parser keeps
a single datasource (the last one wins). So `dorm_schema_from_project` drops every
datasource except `db` before it writes `data/dorm.schema` for the monolith. The
module namespaces all pass through, because the monolith still serves split modules.
A `url` the schema gives is kept. A schema from before this ADR has no `url`, so
`url = env("DELONIX_ORM_DSN")` is injected for it, which is what the absence meant.
When Seiva spawns a DORM tool (`seiva db dev/migrate/status/rollback/reset/pull/studio`),
it reads the variable that `datasource db` names. If that variable is set, Seiva
exports its value as `DELONIX_ORM_DSN` for that process (`dorm_dsn_bridge`), so the
schema decides which database DORM uses. If the schema names nothing, or names
`DELONIX_ORM_DSN` itself, or the named variable is unset, DORM falls back to its own
lookup. There is no per-service DORM sync today. When one exists, it will use
`datasource <m>` and namespace `<m>` only.

**A missing schema is repaired, not fatal.** `repair_project_schema(existing, layer,
modules, split)` is a pure, idempotent function, and it makes four changes:

1. It writes the template when the file is missing.
2. It gives an old `datasource db` its `url`. A DORM project gets
   `env("DELONIX_ORM_DSN")`, what the absence meant. Any other layer gets
   `env("DATABASE_URL")`.
3. It adds an empty `namespace` for each module the manifests name.
4. It adds `datasource <m>` for each split module.

The manifests are the `[modules.*]` tables of `seiva.toml` plus every module whose
`module.toml` says `mode = "service"`. The repair never removes anything. A repaired
namespace is empty: the module's real models are unknown, and a placeholder model
would make DORM create a table. The file is created when it is missing by
`seiva module new`, `seiva module split` and the `seiva db` commands. `seiva upgrade`
runs the full repair and lists it under `--dry-run`.

## Alternatives considered

- **Keep the schema DORM-only and write nothing for other layers.** Rejected. This is
  the defect itself. A sqlx project then has no single place that says which
  databases it has, a split service's database lives only in a compose file, and
  `seiva module new` breaks on a project that never had the file.
- **Name the variable after the layer (`DATABASE_URL` for sqlx, `DELONIX_ORM_DSN` for
  DORM).** Rejected. It would bind the description to the ORM again, which is the
  coupling this ADR removes. One neutral name, plus a bridge at the one place DORM
  needs its own name, keeps the ORM a consumer.
- **Rewrite an old DORM schema to `DATABASE_URL` during the upgrade.** Rejected. A
  DORM project's environment sets `DELONIX_ORM_DSN`, so the rewrite would make the
  descriptor lie about where the database is. The upgrade states what the file
  already meant, as `seiva upgrade` does for `[data] layer`.
- **Read the split service's database from `DATABASE_URL` inside its container.**
  Hand-written delonix-360 services do this today. Rejected as the generated default:
  from the project root, every database needs its own name, and the schema is the
  project-level view. A project can still map `<M>_DATABASE_URL` to `DATABASE_URL` in
  its own compose file.

## Consequences

- A sqlx, SeaORM or external project has the same descriptor as a DORM one, so tools
  and people read the project's databases from one file.
- `seiva module split` on a sqlx project no longer hands the service DORM's variable,
  and no longer tells the reader to turn DORM on.
- DORM keeps working for existing projects. Their schemas have no `url`, the derived
  `data/dorm.schema` still says `DELONIX_ORM_DSN`, and the bridge leaves DORM's lookup
  alone. A new DORM project sets `DATABASE_URL`, and `seiva db` hands it to DORM.
- **Behaviour changes** (no Rust signature changes). The generated `compose.yaml` of
  a split service reads `<M>_DATABASE_URL`, not `DELONIX_ORM_DSN`, unless the project
  is on DORM. `service_files`/`service_files_with_port` produce that output; the new
  `service_files_for_layer` takes the layer. `dorm_schema_from_project` drops
  datasources other than `db`. The `seiva db` commands may write a missing
  `schema/<project>.schema`.
- **Adopting it** takes one command: `seiva upgrade` (`--dry-run` first). Projects
  with split services then set `<M>_DATABASE_URL` wherever they run those services
  from the project root.
- **Debt we accept:** the descriptor is not validated against the code yet. Nothing
  checks that a service really reads `<M>_DATABASE_URL`, or that a namespace matches
  the tables a module owns. A `seiva lint` rule can close that gap later.
