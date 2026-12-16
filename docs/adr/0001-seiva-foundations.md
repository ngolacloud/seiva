# ADR 0001 — Delonix Seiva foundations

- Status: Accepted (amended 2026-12-15: the crate was renamed and two sub-decisions are unbuilt — see "Implementation status")
- Date: 2026-11-03
- Deciders: NgolaCloud

## Context

Delonix Seiva is a Rust backend framework for robust, high-criticality systems:
backend only, ergonomic and batteries-included, a production- and
cluster-ready server, and DORM (the Delonix ORM) as the default data layer. It
is a new product in its own repository, distinct from DORM, which stays an
independent ORM (DORM ADR 0073).

Three foundational decisions must be fixed before any module or runtime is
built, because every later choice depends on them: where the code lives, where
the service contract originates, and which message bus is the default.

## Decision

### 1. Repository

Seiva lives in its own repository, `ngolacloud/seiva`, crate `delonix-seiva`,
CLI `seiva`. It is not a workspace inside DORM.

Seiva depends on DORM; DORM never on Seiva. While DORM has not yet published a
version with the stable library API, Seiva depends on DORM **by git with a
pinned revision** (never by local path), through the `seiva-data-dorm` gateway
only. Once DORM publishes the library API, Seiva depends on the published
crates, and the two products are kept compatible by a documented compatibility
matrix.

The framework core does not depend on DORM. The ORM enters only through the
`seiva-data-dorm` gateway behind the `dorm` feature (on by default). A project
whose every module uses an external data layer links no ORM at all.

### 2. Contract origin — Rust first

A module's public contract originates in Rust. The `#[seiva::facade]` attribute
on a trait is the single source of truth; from it Seiva generates the versioned,
reviewable `.proto`, the gRPC server and client, the OpenAPI document and the
contract tests. The generated `.proto` is committed and reviewable so a contract
change is visible in review.

A module may also start from an existing `.proto` when integrating with a system
that already owns the contract; in that case the generated Rust facade carries
the "generated, do not edit" header and the `.proto` is the source.

### 3. Default message bus — NATS JetStream

The default broker is NATS JetStream: it is operationally light, has first-class
Rust support, and gives durable streams with consumer acknowledgement, which is
what the outbox relay and the inbox need. Kafka is available behind a feature for
deployments that already run it or need its throughput and retention. AMQP
(RabbitMQ) stays available behind a feature as well.

The broker is per module: a module declares its bus, and the relay from that
module's outbox targets it. The messaging clients come from `seiva-messaging`
(the code moving out of DORM's `dorm-messaging`, with history preserved).

## Consequences

- The founding workspace carries three crates: `seiva-ports` (trait-only
  boundary, SemVer-stable by policy), `delonix-seiva` (the framework entrypoint)
  and `seiva-cli` (the `seiva` binary). None of them depends on DORM; the
  `dorm` feature is declared on `delonix-seiva` but pulls in nothing until the
  `seiva-data-dorm` gateway exists.
- The boundary between DORM and Seiva is governed by the "ORM boundary" rule
  (fixed in a DORM ADR under Parte DORM-C): a capability enters DORM only if it
  makes sense for someone using DORM with no framework at all. Everything whose
  guarantee comes from communication between services, from time, from caller
  identity or from policy is Seiva's and lives behind a port.
- Rust-first contracts mean the gRPC/OpenAPI/`.proto` artifacts are generated
  and never hand-edited (Generation Gap); the lint fails if they are.

## Alternatives considered

- **Seiva as a workspace inside DORM.** Rejected: it would couple the two
  release cadences and blur the one-way dependency. DORM must stay usable with
  no framework.
- **Protobuf-first contracts.** Rejected as the default: it pushes DTOs and
  validation out of Rust's type system, losing the "types are the source of
  everything" property. Allowed as an opt-in for `.proto`-owned integrations.
- **Kafka as the default bus.** Rejected as the default: heavier to operate for
  the common case. Kept behind a feature.

## Implementation status (measured 2026-12-15)

Decisions 1 and 3 of this ADR no longer describe what shipped. Measured against
the tree, not inferred.

**The crate is `seiva`, not `delonix-seiva`.** The umbrella crate was renamed by
commit `fbad8d5` ("refactor(seiva)!: rename umbrella crate delonix-seiva ->
seiva"); `crates/seiva/Cargo.toml` reads `name = "seiva"`. The old name is not
merely stale. `delonix-seiva` is still listed on crates.io at 0.1.0, but that
version is now **yanked** (measured 2026-12-16: `yanked = true`, and the crate
reports `max_version 0.0.0`, which is how crates.io marks one whose every version
is withdrawn), so the name in this ADR no longer resolves: `cargo add
delonix-seiva@0.1` fails with "could not be found in registry index". Until the
yank, following the name built a framework four minor versions behind with
nothing announcing the mistake — that is why it was withdrawn. crates.io does not
redirect, so the old name says only that it was yanked, never that `seiva` is the
successor. The repository, the CLI name and the
DORM-direction rule are unchanged and correct.

**The DORM dependency's conditional has resolved.** This ADR says Seiva depends on
DORM by git with a pinned revision *while DORM has not published the library API*,
and by the published crates once it has. DORM has published:
`crates/seiva-data-dorm/Cargo.toml` names `dorm-core = "0.6"` and
`dorm-outbox = "0.1"` by version, from crates.io — no git, no path. The
compatibility matrix this ADR promises exists, at
`docs/internals/evolution-evidence.md`; it was stale and is corrected in the same
change as this section.

**Decision 2 is built except for the part that makes a contract change
reviewable.** `crates/seiva-grpc` generates the proto3 artefacts from a facade
descriptor, `seiva proto` prints the document and the composition root emits it
under `SEIVA_EMIT=proto`. But **no `.proto` is committed anywhere**: `git ls-files
'*.proto'` returns zero in this repository, and `seiva project new` writes none
(and writes no CI workflow either). So the property this Decision claims — "the
generated `.proto` is committed and reviewable so a contract change is visible in
review" — does not hold: the document is *generatable on demand*, not *diffable in
a pull request*.

**Decision 3's default and its per-module scope are not built.**
`crates/seiva-messaging/Cargo.toml` ships `default = []`, with `nats`, `amqp` and
`kafka` as three **equal opt-in features**; a build that names none pulls no
client library. There is no NATS JetStream default, and nothing declares a bus per
module: neither `seiva.toml` nor `module.toml` has a bus or broker key, and the
scaffold writes none. (The "event bus" the scaffold does wire is ADR 0021's
in-process bus, a different thing.) The three backends exist and are tested; what
is absent is the *default* and the *per-module declaration*.

The ADR stays **Accepted**: decision 1's repository rule, the DORM direction and
the Rust-first contract origin all hold. The four corrections above are what a
reader must not be misled about.
