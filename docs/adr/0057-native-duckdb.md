# ADR 0057 — Native DuckDB: an analytical read port, an embedded executor and the bulk data engine, in one excluded crate (`seiva-duckdb`) that never writes to a store it did not create

- Status: Accepted (2026-12-19; nothing built — see "Implementation status")
- Date: 2026-12-19
- Deciders: NgolaCloud
- Follows: ADR 0045 (the egress/SSRF guard), ADR 0055 (the project schema, independent of the ORM), ADR 0056 (Seiva is a cloud-native platform framework)

## Context

Every analytical question a Seiva project asks today is answered by the engine
that is also serving requests: a console aggregate, a report, a tenant's data
export, a "how many of these per day" on an admin page. The data layer is
Postgres-shaped and becoming more so — ADR 0056 makes the ORM native as
`seiva-orm`, and ADR 0055 makes `schema/<project>.schema` the descriptor of the
project's databases. Nothing in that stack is bad at transactions. All of it is
the wrong tool for a columnar scan over a year of rows, and the cost of using it
anyway is paid by the requests queued behind the scan.

[DuckDB](https://duckdb.org/) is an embedded OLAP engine: in-process, columnar,
vectorised, with first-class Parquet and object storage, and the ability to
`ATTACH` another database and read it. It is MIT-licensed, as is its Rust
client. Adopting it means adopting four measured facts, and three of them are
constraints rather than features.

- **Its concurrency model is one process, and that is a design position rather
  than a gap.** Inside one process, several writer threads are supported —
  appends never conflict, and two threads editing the same row conflict, with the
  loser retrying. Across processes it is one read-write process **or** many
  read-only ones; the documentation says writing from multiple processes is not
  supported automatically and is not a primary design goal. The stable answer for
  concurrent read-write across instances is DuckLake with a PostgreSQL catalog —
  which is to say, Postgres again — and the client-server protocol that would
  change this, Quack, was still beta at DuckDB 1.5.2. A replicated service cannot
  share a DuckDB file for writes, and a framework that offers one as a primary
  store will be deployed that way.
- **The Rust client compiles DuckDB.** `duckdb` with the `bundled` feature builds
  the C++ source through the `cc` crate, which is minutes of C++ on every machine
  that builds it. The alternative, a system `libduckdb`, moves the version out of
  our hands and asks every adopter to install development packages before the
  crate will compile at all. This workspace's default build links no C++ today.
- **Its reach extends past the filesystem.** The `httpfs` and `postgres`
  extensions dial out: an `s3://` path, an `ATTACH 'host=… dbname=…'`. ADR 0045
  says there is no supported path to an unguarded outbound client in this
  framework, and an SSRF vector where the attacker writes a *data source* URL is
  the same vector as one where they write a webhook URL. It is also the hardest
  one to see, because the connection is opened by C++ inside the engine and not
  by any Rust the guard can stand in front of.
- **The repository already has a shape for this.** A heavy, runtime-linked
  adapter is a crate *excluded* from the workspace with its own `Cargo.lock` and
  its own CI job — `seiva-auth-webauthn`, `seiva-data-dorm`, `seiva-data-sqlx`,
  `seiva-mail-smtp`, `seiva-mail-dns`. The pattern exists precisely so that a
  dependency nobody asked for is a dependency nobody links.

So the question this ADR answers is not "should Seiva speak DuckDB". It is
**which of DuckDB's abilities the framework adopts, and under what invariant**,
given that one of its abilities — being the database — is the one its own
concurrency model argues against for the deployments Seiva targets.

## Decision

**`seiva-duckdb` is one crate, excluded from the workspace, with three surfaces
behind three features, and one invariant above all of them: DuckDB never writes
to a store it did not create, and never reaches a destination the shared egress
guard has not approved.**

### D1 — One crate, three surfaces, not three crates

The analytical read port, the embedded executor and the bulk data engine all
link the same `libduckdb`. Three crates would compile DuckDB three times, and the
C++ build is the dominant cost of having it at all. They are three cargo
features of one crate instead.

The name is `seiva-duckdb` and not `seiva-orm-duckdb`, because two of the three
surfaces are not the ORM, and a name that claims otherwise invites a reader to
look for `#[derive(Model)]` in a crate whose main job is reading Parquet.

### D2 — The analytical read port (feature `analytics`)

`seiva-ports` gains an analytical query port: a narrow, read-only surface for
the questions a report asks, declared in terms the pure layers can name and
honoured here. The adapter answers them one of two ways:

- `ATTACH` the project's own store with `READ_ONLY`, so the analytical query runs
  in DuckDB over data that still lives in Postgres; or
- read Parquet that an export has already written, locally or from object
  storage.

The OLTP path is untouched. `seiva-orm` keeps the write path and the
transactional reads; this port exists so a scan does not borrow them.

### D3 — The embedded executor (feature `executor`)

An executor beside the `seiva-orm-sqlite` that ADR 0056 names and that nothing
has built yet: single-process deployments, CLI tools, edge and embedded
installations, and the analytical products whose whole dataset is a file. Its
`.duckdb` file is its own store, created and owned by it.

**The one-writer-per-process constraint is documented as a property of this
surface and not hidden behind it.** A project selecting the executor is selecting
a store that one process writes; the framework says so where the selection is
made, in the same voice it uses for the guard's lack of an escape hatch.

### D4 — The bulk data engine (feature `bulk`)

`COPY TO` and `COPY FROM` over Parquet and CSV: tenant data export, bulk import,
the admin console's "download this as a file", the analytical dumps that feed
D2's Parquet path. This is DuckDB used as a data tool rather than as a database,
and it is the surface with the least new risk — it reads and writes files the
caller named.

### D5 — Read-only over anything it did not create

The two halves of this, which together are the invariant:

- **Any store DuckDB did not create is attached `READ_ONLY`.** The project's
  Postgres, another service's database, a Parquet file somebody else writes: read,
  never write. There is no option, no override and no "allow this one"; ADR 0045
  argues the general form of this and the argument transfers without a change.
- **Its own files it may write**, because under D3 and D4 writing them is the
  job. The `.duckdb` file the executor created, the Parquet an export produced,
  a local cache: these are DuckDB's own and it owns them.

This reconciles two decisions that read as contradictory on their face — "an
embedded executor" and "never writes" — and the reconciliation is written here
rather than left for a reader to infer. The line is **ownership, not direction**:
the question is never "is this a write" but "did this store exist before we made
it". A deployment that genuinely must write to its primary store through DuckDB
does it outside the framework, with its own connection, and owns the decision
where a reader can see it.

**It is a tested invariant and not a convention.** A convention is what the
`check_ip` of ADR 0045 had for a whole slice: a rule everyone believed and
nothing asserted, until the measurement showed it read none of the lists it was
documented to read. The gate here is the same shape — a test that an attached
foreign store refuses a write, and a probe that removes `READ_ONLY` and kills it.

### D6 — Every destination goes through the egress guard first

`httpfs` and `postgres` are each behind their own feature, and a default build
enables neither. When they are enabled, **the host or address is checked against
`EgressPolicy` before DuckDB is told about it** — `check_host` for an `ATTACH`
target, `check_url` for an `s3://` or `https://` source, and `check_ip` for a
resolved address, exactly as `seiva-mail-dns` does for an exchanger.

The check happens on our side of the boundary because it cannot happen on the
other: the socket is opened by C++ inside the engine, after the string has been
handed over. Which means the guard here is a *gate on the string*, and the ADR
says so plainly rather than implying a dial-time check it cannot perform. That
is weaker than the resolve-and-pin dial ADR 0045 asks for, and it is the reason
D6 is a rule about what the framework passes in rather than a claim about what
DuckDB does with it.

### D7 — How it ships

Excluded from the workspace `members`, `duckdb` with `bundled`, its own
`Cargo.lock`, its own CI job built through `--manifest-path`. The default
workspace build links no C++, compiles no DuckDB and costs nothing, which is the
same bargain `seiva-mail-smtp` and `seiva-mail-dns` already take.

## Alternatives considered

- **DuckDB as a fourth OLTP adapter for a replicated service.** Rejected on the
  measured concurrency model: one read-write process or many read-only ones, and
  multi-process writing explicitly not a design goal. A framework shipping this
  as a normal adapter would be shipping a file that corrupts or locks the moment
  somebody scales the deployment to two replicas — and scaling to two replicas is
  the thing a cloud-native framework is for. D3 keeps the capability and names
  the constraint instead of hiding it.
- **Three crates, one per surface.** Rejected: three C++ builds of the same
  library, for a boundary that buys nothing. The features already give a caller
  the right to link only what it uses.
- **A system `libduckdb` instead of `bundled`.** Rejected: it compiles in seconds
  and costs the CI nothing, but an adopter cannot build the crate until they have
  installed DuckDB's development packages, and the version in play becomes the
  distribution's rather than the one the lockfile names.
- **A workspace member behind a feature.** Rejected: it would put a C++ build of
  DuckDB on the path of everybody who runs `cargo test --all-features`, which is
  the command this repository's own gates run.
- **Letting DuckDB resolve and dial for itself.** Rejected against ADR 0045's
  "there is no supported path to an unguarded outbound client". The honest note
  is in D6: what remains is a gate on the string, not a guarded dial, and that
  limit is stated rather than papered over.
- **DuckDB as the test backend, in place of the Postgres container.** Rejected by
  the owner, and the reason outlives the decision: the framework's tests exist to
  say what production does, and DuckDB's SQL is not Postgres' SQL. A suite that
  goes green on an engine the service will never run is a suite that lies in the
  one direction nobody checks. The test-time pain is real — this workspace runs
  its own suite at `RUST_TEST_THREADS=4` because of the Postgres pool — and it is
  not worth buying with a false signal.

## Consequences

- **Performance.** The analytical path stops borrowing the OLTP engine's CPU,
  which is the whole point; a columnar scan over Parquet or an attached store
  does not queue behind, or ahead of, a request. Against that, an `ATTACH` of
  Postgres reads through Postgres at query time, so a large repeated scan is
  better served by exporting to Parquet once (D4) than by re-reading the tables
  continuously — DuckDB's own documentation makes that recommendation.
- **Security.** D5 closes the write direction by construction, and D6 puts the
  framework's single egress policy in front of every destination string. What is
  **not** closed, and is written in D6 rather than discovered later: the dial
  itself happens inside C++, so this is prevention at the boundary, not the
  resolve-and-pin guarantee ADR 0045 specifies. A `postgres` `ATTACH` string also
  carries credentials; they belong in a secret, never in a connection string
  assembled from configuration, and never in a log line.
- **Build cost.** One new CI job that compiles DuckDB from C++ source. That is
  the price of `bundled`, it is paid once per job rather than on everyone's
  machine, and the number belongs in the slice that adds the job — **measured on
  the runner, not estimated here**.
- **MSRV is not gated for this crate, and that is a real gap.** The `msrv` job
  runs `cargo check --workspace --locked`, and an excluded crate is not in the
  workspace, so nothing in CI reads this crate's MSRV. `duckdb-rs` keeps a
  deliberately rolling MSRV and is on Rust edition 2024, which needs 1.85 — under
  this workspace's measured 1.88 today, and nothing would announce the day it
  rises above it. The precedent is `seiva-auth-webauthn`, which is excluded
  *because* `webauthn-rs` asks for 1.89; the difference is that one was a known
  number and this one moves. A slice that adds the crate should add the check
  that reads it.
- **Semver is not gated for it either**, for the same reason:
  `cargo semver-checks --workspace` covers members. Any published surface this
  crate grows is outside that net until something is added to cover it.
- **Licensing.** DuckDB and `duckdb-rs` are MIT, and `cargo deny` runs against
  the crate's own manifest in its own job, as it does for every other excluded
  crate.
- **Scope the framework does not take on.** Not a second write path, not a
  replacement for `seiva-orm`, not a query planner the pure layers can see, and
  not a reason for a `domain` crate to name a column type. The analytical port is
  a port; the engine behind it stays on the far side of it.

## Implementation status (2026-12-19)

**Nothing in this Decision is built.** There is no `seiva-duckdb` crate, no
analytical port in `seiva-ports`, no CI job and no dependency on `duckdb`
anywhere in the repository — measured, not assumed: `duckdb` appears in no
manifest and in no lockfile.

Two of the three things this Decision builds on are themselves unbuilt, which
sets the order rather than blocking it. ADR 0056 is built in part, and the
`seiva-orm` family it renames — including the `seiva-orm-sqlite` that D3 sits
beside — does not exist yet; `crates/seiva-ports` does exist, so D2's port has
somewhere to land. ADR 0045's guard exists and is what D6 calls.

The slices this Decision implies, smallest proof first:

- **The crate and the bulk engine (D1, D4, D7).** An excluded crate, `bundled`,
  its own lockfile and CI job, and `COPY TO`/`COPY FROM` over local Parquet and
  CSV. It needs no port, no network feature and no attached store, so it is the
  slice that proves the build and the job without proving anything else — and it
  is where the compile cost gets measured on the runner.
- **The read-only invariant (D5).** The attach helper, refusing a write to a
  foreign store, with the probe that removes `READ_ONLY`.
- **The analytical port (D2).** The port in `seiva-ports`, the adapter behind it,
  and an in-memory double, so a product can prove its own analytical decisions
  without a DuckDB.
- **The guarded destinations (D6).** `httpfs` and `postgres` behind their
  features, every destination string through `EgressPolicy` first.
- **The embedded executor (D3).** Last, because it is the surface that waits on
  ADR 0056's `seiva-orm` family to exist at all.
